//! Slack threads that belong to runs (`slack_threads`): the thread a run
//! started from Slack owns, and the question messages freeform answers reply
//! to, so both survive a restart.

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

/// A thread a run owns, or a question message in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlackThread {
    pub(crate) channel_id:  String,
    pub(crate) thread_ts:   String,
    pub(crate) run_id:      String,
    pub(crate) question_id: Option<String>,
}

/// The `slack_threads` table.
#[derive(Clone)]
pub(crate) struct SlackThreadStore {
    pool: DbPool,
}

impl std::fmt::Debug for SlackThreadStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackThreadStore").finish_non_exhaustive()
    }
}

impl SlackThreadStore {
    pub(crate) fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Record that `run_id` owns the thread under `thread_ts`.
    pub(crate) async fn put_run_thread(
        &self,
        channel_id: &str,
        thread_ts: &str,
        run_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO slack_threads (channel_id, thread_ts, run_id, question_id, created_at_ms)
             VALUES (?, ?, ?, NULL, ?)",
        )
        .bind(channel_id)
        .bind(thread_ts)
        .bind(run_id)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The thread `run_id` owns, if it was started from Slack.
    pub(crate) async fn run_thread(
        &self,
        run_id: &str,
    ) -> Result<Option<SlackThread>, sqlx::Error> {
        let row = sqlx::query(
            "SELECT channel_id, thread_ts, run_id, question_id FROM slack_threads
             WHERE run_id = ? AND question_id IS NULL
             ORDER BY created_at_ms LIMIT 1",
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| decode(&row)).transpose()
    }

    /// Record that replies under `thread_ts` answer question `question_id`.
    pub(crate) async fn put_question(
        &self,
        channel_id: &str,
        thread_ts: &str,
        run_id: &str,
        question_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO slack_threads (channel_id, thread_ts, run_id, question_id, created_at_ms)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(channel_id, thread_ts, question_id) DO UPDATE SET
                 run_id = excluded.run_id,
                 created_at_ms = excluded.created_at_ms",
        )
        .bind(channel_id)
        .bind(thread_ts)
        .bind(run_id)
        .bind(question_id)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The question messages still open, oldest first.
    pub(crate) async fn open_questions(&self) -> Result<Vec<SlackThread>, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT channel_id, thread_ts, run_id, question_id FROM slack_threads
             WHERE question_id IS NOT NULL ORDER BY created_at_ms",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Forget question `question_id` of `run_id` once it is answered.
    pub(crate) async fn remove_question(
        &self,
        run_id: &str,
        question_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM slack_threads WHERE run_id = ? AND question_id = ?")
            .bind(run_id)
            .bind(question_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn decode(row: &SqliteRow) -> Result<SlackThread, sqlx::Error> {
    Ok(SlackThread {
        channel_id:  row.try_get("channel_id")?,
        thread_ts:   row.try_get("thread_ts")?,
        run_id:      row.try_get("run_id")?,
        question_id: row.try_get("question_id")?,
    })
}

#[cfg(test)]
mod tests {
    use fabro_db::Database;

    use super::*;

    #[tokio::test]
    async fn run_threads_and_open_questions_are_kept_until_answered() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .unwrap();
        database.migrate().await.unwrap();
        let store = SlackThreadStore::new(database.clone_pool());
        let now = Utc::now();

        store
            .put_run_thread("C1", "10.1", "run-1", now)
            .await
            .unwrap();
        store
            .put_question("C1", "10.1", "run-1", "q-1", now)
            .await
            .unwrap();
        store
            .put_question("C2", "20.2", "run-2", "q-2", now)
            .await
            .unwrap();

        let thread = store.run_thread("run-1").await.unwrap().unwrap();
        assert_eq!(
            (thread.channel_id.as_str(), thread.thread_ts.as_str()),
            ("C1", "10.1")
        );
        assert!(store.run_thread("run-2").await.unwrap().is_none());
        assert_eq!(store.open_questions().await.unwrap().len(), 2);

        store.remove_question("run-1", "q-1").await.unwrap();
        let open = store.open_questions().await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].question_id.as_deref(), Some("q-2"));
        // The run still owns its thread.
        assert!(store.run_thread("run-1").await.unwrap().is_some());
    }
}
