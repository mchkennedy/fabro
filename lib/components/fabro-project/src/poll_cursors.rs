//! Polling cursors: where a server that polls GitHub left off per project
//! and stream, so a restart neither replays nor skips events.

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use sqlx::Row as _;

use crate::{ProjectId, ProjectStoreError};

/// What a poll reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum PollStream {
    /// Issue and pull request comments.
    Comments,
    /// Issue events (labels).
    Events,
}

/// One stream's cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PollCursor {
    /// The `ETag` of the last answer, sent back as `If-None-Match`.
    pub etag:  Option<String>,
    /// The time the next poll reads from.
    pub since: Option<DateTime<Utc>>,
}

/// The `github_poll_cursors` table.
#[derive(Clone)]
pub struct PollCursorStore {
    pool: DbPool,
}

impl std::fmt::Debug for PollCursorStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollCursorStore").finish_non_exhaustive()
    }
}

impl PollCursorStore {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// The cursor of `project`'s `stream`, if it was ever polled.
    pub async fn get(
        &self,
        project: &ProjectId,
        stream: PollStream,
    ) -> Result<Option<PollCursor>, ProjectStoreError> {
        let row = sqlx::query(
            "SELECT etag, since FROM github_poll_cursors WHERE project_id = ? AND stream = ?",
        )
        .bind(project.as_str())
        .bind(stream.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let since: Option<String> = row.try_get("since")?;
        let since = since
            .map(|value| {
                DateTime::parse_from_rfc3339(&value)
                    .map(|since| since.with_timezone(&Utc))
                    .map_err(|_| ProjectStoreError::StoredCursor { value })
            })
            .transpose()?;
        Ok(Some(PollCursor {
            etag: row.try_get("etag")?,
            since,
        }))
    }

    /// Store `cursor` as where `project`'s `stream` left off.
    pub async fn put(
        &self,
        project: &ProjectId,
        stream: PollStream,
        cursor: &PollCursor,
    ) -> Result<(), ProjectStoreError> {
        sqlx::query(
            "INSERT INTO github_poll_cursors (project_id, stream, etag, since)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(project_id, stream) DO UPDATE SET etag = excluded.etag, since = excluded.since",
        )
        .bind(project.as_str())
        .bind(stream.to_string())
        .bind(cursor.etag.as_deref())
        .bind(cursor.since.map(|since| since.to_rfc3339()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
