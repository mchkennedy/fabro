//! GitHub trigger events: one row per delivery or polled item, so an event
//! is acted on once, and the newest row per project is its last delivery.

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use serde::{Deserialize, Serialize};
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

use crate::{ProjectId, ProjectStoreError};

/// How long an event row is kept.
pub const TRIGGER_EVENT_RETENTION_DAYS: i64 = 7;

/// What a GitHub event led to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display, strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum TriggerOutcome {
    /// Claimed and still being handled.
    Received,
    Started,
    Ignored,
    Refused,
}

/// One stored GitHub event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerEvent {
    pub event_key:   String,
    pub project_id:  ProjectId,
    pub received_at: DateTime<Utc>,
    pub event:       String,
    pub outcome:     TriggerOutcome,
    pub detail:      Option<String>,
}

/// The `github_trigger_events` table.
#[derive(Clone)]
pub struct TriggerEventStore {
    pool: DbPool,
}

impl std::fmt::Debug for TriggerEventStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TriggerEventStore").finish_non_exhaustive()
    }
}

impl TriggerEventStore {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Record `event_key` as received for `project`. `false` when the key was
    /// already recorded: the event was seen before and must not act again.
    pub async fn claim(
        &self,
        event_key: &str,
        project: &ProjectId,
        event: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, ProjectStoreError> {
        let result = sqlx::query(
            "INSERT INTO github_trigger_events
                 (event_key, project_id, received_at_ms, event, outcome, detail)
             VALUES (?, ?, ?, ?, 'received', NULL)
             ON CONFLICT(event_key) DO NOTHING",
        )
        .bind(event_key)
        .bind(project.as_str())
        .bind(now.timestamp_millis())
        .bind(event)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Record what a claimed event led to.
    pub async fn finish(
        &self,
        event_key: &str,
        outcome: TriggerOutcome,
        detail: Option<&str>,
    ) -> Result<(), ProjectStoreError> {
        sqlx::query("UPDATE github_trigger_events SET outcome = ?, detail = ? WHERE event_key = ?")
            .bind(outcome.to_string())
            .bind(detail)
            .bind(event_key)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn get(&self, event_key: &str) -> Result<Option<TriggerEvent>, ProjectStoreError> {
        let row = sqlx::query(
            "SELECT event_key, project_id, received_at_ms, event, outcome, detail
             FROM github_trigger_events WHERE event_key = ?",
        )
        .bind(event_key)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| decode(&row)).transpose()
    }

    /// The newest event recorded for `project`.
    pub async fn latest(
        &self,
        project: &ProjectId,
    ) -> Result<Option<TriggerEvent>, ProjectStoreError> {
        let row = sqlx::query(
            "SELECT event_key, project_id, received_at_ms, event, outcome, detail
             FROM github_trigger_events WHERE project_id = ?
             ORDER BY received_at_ms DESC LIMIT 1",
        )
        .bind(project.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| decode(&row)).transpose()
    }

    /// Delete rows older than the retention window.
    pub async fn prune(&self, now: DateTime<Utc>) -> Result<u64, ProjectStoreError> {
        let cutoff = now - chrono::Duration::days(TRIGGER_EVENT_RETENTION_DAYS);
        let result = sqlx::query("DELETE FROM github_trigger_events WHERE received_at_ms < ?")
            .bind(cutoff.timestamp_millis())
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}

fn decode(row: &SqliteRow) -> Result<TriggerEvent, ProjectStoreError> {
    let project_id: String = row.try_get("project_id")?;
    let received_at_ms: i64 = row.try_get("received_at_ms")?;
    let outcome: String = row.try_get("outcome")?;
    Ok(TriggerEvent {
        event_key:   row.try_get("event_key")?,
        project_id:  ProjectId::new(project_id.clone()).map_err(|source| {
            ProjectStoreError::StoredId {
                value: project_id,
                source,
            }
        })?,
        received_at: DateTime::from_timestamp_millis(received_at_ms).ok_or(
            ProjectStoreError::StoredEventTimestamp {
                value: received_at_ms,
            },
        )?,
        event:       row.try_get("event")?,
        outcome:     outcome
            .parse()
            .map_err(|_| ProjectStoreError::StoredOutcome { value: outcome })?,
        detail:      row.try_get("detail")?,
    })
}
