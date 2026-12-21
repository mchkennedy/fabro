//! Non-secret integration settings changed at runtime from the web UI, one
//! row per integration in `integration_settings`. When an integration has no
//! row, `settings.toml` applies as before.

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use serde::{Deserialize, Serialize};
use sqlx::Row as _;

/// Slack's runtime settings. Its tokens live in the vault.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SlackRuntimeSettings {
    pub(crate) enabled:            bool,
    /// The channel for questions and notifications that name no other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) default_channel_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum IntegrationSettingsError {
    #[error("database error")]
    Db(#[from] sqlx::Error),
    #[error("stored {integration} settings are unreadable")]
    Json {
        integration: &'static str,
        #[source]
        source:      serde_json::Error,
    },
}

const SLACK: &str = "slack";

/// The `integration_settings` table.
#[derive(Clone)]
pub(crate) struct IntegrationSettingsStore {
    pool: DbPool,
}

impl std::fmt::Debug for IntegrationSettingsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IntegrationSettingsStore")
            .finish_non_exhaustive()
    }
}

impl IntegrationSettingsStore {
    pub(crate) fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Slack's stored settings, if they were ever saved.
    pub(crate) async fn slack(
        &self,
    ) -> Result<Option<SlackRuntimeSettings>, IntegrationSettingsError> {
        let row =
            sqlx::query("SELECT settings_json FROM integration_settings WHERE integration = ?")
                .bind(SLACK)
                .fetch_optional(&self.pool)
                .await?;
        row.map(|row| {
            let json: String = row.try_get("settings_json")?;
            serde_json::from_str(&json).map_err(|source| IntegrationSettingsError::Json {
                integration: SLACK,
                source,
            })
        })
        .transpose()
    }

    pub(crate) async fn put_slack(
        &self,
        settings: &SlackRuntimeSettings,
        now: DateTime<Utc>,
    ) -> Result<(), IntegrationSettingsError> {
        let json =
            serde_json::to_string(settings).map_err(|source| IntegrationSettingsError::Json {
                integration: SLACK,
                source,
            })?;
        sqlx::query(
            "INSERT INTO integration_settings (integration, settings_json, updated_at_ms)
             VALUES (?, ?, ?)
             ON CONFLICT(integration) DO UPDATE SET
                 settings_json = excluded.settings_json,
                 updated_at_ms = excluded.updated_at_ms",
        )
        .bind(SLACK)
        .bind(json)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn clear_slack(&self) -> Result<(), IntegrationSettingsError> {
        sqlx::query("DELETE FROM integration_settings WHERE integration = ?")
            .bind(SLACK)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use fabro_db::Database;

    use super::*;

    #[tokio::test]
    async fn slack_settings_are_absent_until_saved_then_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .unwrap();
        database.migrate().await.unwrap();
        let store = IntegrationSettingsStore::new(database.clone_pool());
        assert_eq!(store.slack().await.unwrap(), None);

        let first = SlackRuntimeSettings {
            enabled:            true,
            default_channel_id: Some("C123".to_string()),
        };
        store.put_slack(&first, Utc::now()).await.unwrap();
        assert_eq!(store.slack().await.unwrap(), Some(first));

        let off = SlackRuntimeSettings::default();
        store.put_slack(&off, Utc::now()).await.unwrap();
        assert_eq!(store.slack().await.unwrap(), Some(off));
    }
}
