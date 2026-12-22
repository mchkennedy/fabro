//! The server's default model for runs: the model a run's stages use when the
//! workflow and the run name none.
//!
//! `settings.toml` gives it as `[run.model]`. The web UI may store another
//! ([`RunModelDefaultStore`]); the stored value is laid over the file's
//! `[run]` defaults by [`overlay`], which `AppState::manifest_run_defaults`
//! applies on every read. Node, stylesheet, launch, graph and `workflow.toml`
//! choices still win over the result, as they do over the file.

use std::sync::{RwLock, RwLockReadGuard};

use chrono::{DateTime, Utc};
use fabro_config::{RunLayer, RunModelLayer};
use fabro_db::DbPool;
use fabro_types::RunModelDefaultSetting;
use lithos_llm::catalog::{ModelId, ProviderId};
use sqlx::Row as _;
use tokio::sync::Mutex;

/// Why the stored default model could not be read or written.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RunModelDefaultStoreError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("the stored default model is invalid: {reason}")]
    StoredDefault { reason: &'static str },
}

/// SQLite-backed store for the default model the web UI chose.
///
/// Reads are synchronous, because settings resolution is: the row is loaded
/// at startup and held in memory. Writes are serialized within this process
/// and update the in-memory copy after they commit.
pub(crate) struct RunModelDefaultStore {
    pool:      DbPool,
    mutations: Mutex<()>,
    current:   RwLock<Option<RunModelDefaultSetting>>,
}

impl std::fmt::Debug for RunModelDefaultStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunModelDefaultStore")
            .finish_non_exhaustive()
    }
}

impl RunModelDefaultStore {
    /// Load the stored default, if any.
    pub(crate) async fn load(pool: DbPool) -> Result<Self, RunModelDefaultStoreError> {
        let current = load_row(&pool).await?;
        Ok(Self {
            pool,
            mutations: Mutex::new(()),
            current: RwLock::new(current),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, Option<RunModelDefaultSetting>> {
        self.current
            .read()
            .expect("run model default lock poisoned")
    }

    /// The default model the web UI stored, if any.
    pub(crate) fn get(&self) -> Option<RunModelDefaultSetting> {
        self.read().clone()
    }

    /// Store the default model. The caller has resolved both ids against the
    /// catalog.
    pub(crate) async fn set(
        &self,
        setting: RunModelDefaultSetting,
        now: DateTime<Utc>,
    ) -> Result<(), RunModelDefaultStoreError> {
        let _mutation = self.mutations.lock().await;
        sqlx::query(
            "INSERT INTO run_model_default (singleton, provider, model, updated_at_ms)
             VALUES (1, ?, ?, ?)
             ON CONFLICT(singleton) DO UPDATE SET
                 provider = excluded.provider,
                 model = excluded.model,
                 updated_at_ms = excluded.updated_at_ms",
        )
        .bind(setting.provider.as_str())
        .bind(setting.model.as_str())
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        *self
            .current
            .write()
            .expect("run model default lock poisoned") = Some(setting);
        Ok(())
    }

    /// Remove the stored default, so `settings.toml` applies.
    pub(crate) async fn clear(&self) -> Result<(), RunModelDefaultStoreError> {
        let _mutation = self.mutations.lock().await;
        sqlx::query("DELETE FROM run_model_default")
            .execute(&self.pool)
            .await?;
        *self
            .current
            .write()
            .expect("run model default lock poisoned") = None;
        Ok(())
    }
}

async fn load_row(
    pool: &DbPool,
) -> Result<Option<RunModelDefaultSetting>, RunModelDefaultStoreError> {
    let Some(row) = sqlx::query("SELECT provider, model FROM run_model_default")
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let provider: String = row.try_get("provider")?;
    let model: String = row.try_get("model")?;
    if provider.trim().is_empty() {
        return Err(RunModelDefaultStoreError::StoredDefault {
            reason: "empty provider",
        });
    }
    if model.trim().is_empty() {
        return Err(RunModelDefaultStoreError::StoredDefault {
            reason: "empty model",
        });
    }
    Ok(Some(RunModelDefaultSetting {
        provider: ProviderId::new(provider),
        model:    ModelId::new(model),
    }))
}

/// `file` with the stored default model laid over `[run.model]`.
///
/// - `name` becomes the qualified `provider/model`, which pins the route and
///   reaches only stages that name no model.
/// - `provider` is unset. Petri gives the run settings' provider to every stage
///   that names none, including one that names its own model, so a provider
///   here would move such a stage onto the wrong provider.
/// - `controls` are unset: they were written for the file's model, and an
///   effort or speed the saved model lacks fails at the provider.
/// - `fallbacks` are kept: they are keyed by model across the workflow.
pub(crate) fn overlay(file: &RunLayer, stored: &RunModelDefaultSetting) -> RunLayer {
    let mut run = file.clone();
    let model = run.model.get_or_insert_with(RunModelLayer::default);
    model.name = Some(stored.qualified());
    model.provider = None;
    model.controls = None;
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_layer(source: &str) -> RunLayer {
        format!("_version = 1\n{source}")
            .parse::<fabro_config::SettingsLayer>()
            .expect("settings parse")
            .run
            .unwrap_or_default()
    }

    fn stored(provider: &str, model: &str) -> RunModelDefaultSetting {
        RunModelDefaultSetting {
            provider: ProviderId::new(provider),
            model:    ModelId::new(model),
        }
    }

    #[test]
    fn the_overlay_writes_a_qualified_name_and_drops_provider_and_controls() {
        let file = run_layer(
            "[run.model]\nprovider = \"openai\"\nname = \"gpt-5.4\"\n\
             [run.model.controls]\nreasoning_effort = \"xhigh\"\nspeed = \"fast\"\n\
             [run.model.fallbacks]\n\"gpt-5.4\" = [\"anthropic\"]\n\
             [run.agent]\nfabro_tools = true\n",
        );
        let run = overlay(&file, &stored("anthropic", "claude-sonnet-5.5"));
        let model = run.model.as_ref().expect("model");
        assert_eq!(model.name.as_deref(), Some("anthropic/claude-sonnet-5.5"));
        assert_eq!(model.provider, None);
        assert_eq!(model.controls, None);
        assert_eq!(
            model.fallbacks,
            file.model.as_ref().unwrap().fallbacks,
            "the file's fallbacks are kept"
        );
        assert_eq!(run.agent, file.agent, "the rest of [run] is untouched");
    }

    #[test]
    fn a_file_with_no_model_table_gets_one() {
        let run = overlay(&RunLayer::default(), &stored("openai", "gpt-5.4"));
        let model = run.model.expect("model");
        assert_eq!(model.name.as_deref(), Some("openai/gpt-5.4"));
        assert_eq!(model.provider, None);
    }

    #[test]
    fn a_model_id_with_a_slash_keeps_its_provider_prefix() {
        let run = overlay(
            &RunLayer::default(),
            &stored("openrouter", "openai/gpt-5.6-sol"),
        );
        assert_eq!(
            run.model.and_then(|model| model.name).as_deref(),
            Some("openrouter/openai/gpt-5.6-sol")
        );
    }

    #[tokio::test]
    async fn the_store_keeps_its_value_across_a_reload_and_clears_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = fabro_db::Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .expect("db connect");
        db.migrate().await.expect("db migrate");
        let pool = db.clone_pool();
        let store = RunModelDefaultStore::load(pool.clone()).await.unwrap();
        assert_eq!(store.get(), None);
        store
            .set(stored("anthropic", "claude-sonnet-5.5"), Utc::now())
            .await
            .unwrap();
        store
            .set(stored("openai", "gpt-5.4"), Utc::now())
            .await
            .unwrap();
        assert_eq!(store.get(), Some(stored("openai", "gpt-5.4")));
        let reloaded = RunModelDefaultStore::load(pool.clone()).await.unwrap();
        assert_eq!(reloaded.get(), Some(stored("openai", "gpt-5.4")));
        reloaded.clear().await.unwrap();
        assert_eq!(reloaded.get(), None);
        let again = RunModelDefaultStore::load(pool).await.unwrap();
        assert_eq!(again.get(), None);
    }
}
