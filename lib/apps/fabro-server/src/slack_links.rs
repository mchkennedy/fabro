//! Slack users linked to Fabro users (`user_slack_links`), and the one-time
//! links `@fabro link` hands out (`slack_link_requests`)
//! (`docs/plans/acp-user-credentials.md`, section 5).
//!
//! A Slack user is not a Fabro identity. The link goes from Fabro's side: the
//! user asks `@fabro link`, Fabro answers them alone with a one-time link to
//! the web app, and confirming it while signed in writes the link. A run
//! started from Slack by a linked user acts for them.

use chrono::{DateTime, Duration, Utc};
use fabro_db::DbPool;
use fabro_types::{ActingUser, IdpIdentity};
use sha2::{Digest as _, Sha256};
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

/// How long a one-time link is good for.
pub(crate) const LINK_REQUEST_TTL_MINUTES: i64 = 10;

/// A Slack user linked to a Fabro user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlackLink {
    pub(crate) team_id:         String,
    pub(crate) slack_user_id:   String,
    pub(crate) slack_user_name: Option<String>,
    pub(crate) user:            ActingUser,
    pub(crate) linked_at:       DateTime<Utc>,
}

/// The `user_slack_links` and `slack_link_requests` tables.
#[derive(Clone)]
pub(crate) struct SlackLinkStore {
    pool: DbPool,
}

impl std::fmt::Debug for SlackLinkStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackLinkStore").finish_non_exhaustive()
    }
}

fn token_digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

impl SlackLinkStore {
    pub(crate) fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Hand out a one-time link token for the Slack user, good for
    /// [`LINK_REQUEST_TTL_MINUTES`]. Only its digest is stored.
    pub(crate) async fn request(
        &self,
        team_id: &str,
        slack_user_id: &str,
        slack_user_name: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<String, sqlx::Error> {
        let token = hex::encode(rand::random::<[u8; 32]>());
        sqlx::query("DELETE FROM slack_link_requests WHERE expires_at_ms <= ?")
            .bind(now.timestamp_millis())
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO slack_link_requests \
             (token_sha256, team_id, slack_user_id, slack_user_name, expires_at_ms) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(token_digest(&token))
        .bind(team_id)
        .bind(slack_user_id)
        .bind(slack_user_name)
        .bind((now + Duration::minutes(LINK_REQUEST_TTL_MINUTES)).timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(token)
    }

    /// Use `token` to link its Slack user to `user`. `None` when the token is
    /// unknown, used or expired. A Slack user linked before is relinked.
    pub(crate) async fn confirm(
        &self,
        token: &str,
        user: &ActingUser,
        now: DateTime<Utc>,
    ) -> Result<Option<SlackLink>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "DELETE FROM slack_link_requests WHERE token_sha256 = ? AND expires_at_ms > ? \
             RETURNING team_id, slack_user_id, slack_user_name",
        )
        .bind(token_digest(token))
        .bind(now.timestamp_millis())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let link = SlackLink {
            team_id:         row.try_get("team_id")?,
            slack_user_id:   row.try_get("slack_user_id")?,
            slack_user_name: row.try_get("slack_user_name")?,
            user:            user.clone(),
            linked_at:       now,
        };
        sqlx::query(
            "INSERT INTO user_slack_links \
             (team_id, slack_user_id, slack_user_name, identity_issuer, identity_subject, \
              login, linked_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (team_id, slack_user_id) DO UPDATE SET \
              slack_user_name = excluded.slack_user_name, \
              identity_issuer = excluded.identity_issuer, \
              identity_subject = excluded.identity_subject, \
              login = excluded.login, linked_at_ms = excluded.linked_at_ms",
        )
        .bind(&link.team_id)
        .bind(&link.slack_user_id)
        .bind(link.slack_user_name.as_deref())
        .bind(user.identity.issuer())
        .bind(user.identity.subject())
        .bind(&user.login)
        .bind(now.timestamp_millis())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(link))
    }

    /// The Fabro user a Slack user is linked to.
    pub(crate) async fn user_for(
        &self,
        team_id: &str,
        slack_user_id: &str,
    ) -> Result<Option<ActingUser>, sqlx::Error> {
        let row = sqlx::query(
            "SELECT team_id, slack_user_id, slack_user_name, identity_issuer, identity_subject, \
             login, linked_at_ms FROM user_slack_links WHERE team_id = ? AND slack_user_id = ?",
        )
        .bind(team_id)
        .bind(slack_user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.as_ref().and_then(link_from_row).map(|link| link.user))
    }

    /// The Slack users linked to a Fabro user.
    pub(crate) async fn links_of(
        &self,
        identity: &IdpIdentity,
    ) -> Result<Vec<SlackLink>, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT team_id, slack_user_id, slack_user_name, identity_issuer, identity_subject, \
             login, linked_at_ms FROM user_slack_links \
             WHERE identity_issuer = ? AND identity_subject = ? ORDER BY linked_at_ms",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().filter_map(link_from_row).collect())
    }

    /// Remove a Slack user's link, whoever it is to.
    pub(crate) async fn unlink_slack_user(
        &self,
        team_id: &str,
        slack_user_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let result =
            sqlx::query("DELETE FROM user_slack_links WHERE team_id = ? AND slack_user_id = ?")
                .bind(team_id)
                .bind(slack_user_id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Remove every Slack link of a Fabro user.
    pub(crate) async fn unlink_user(&self, identity: &IdpIdentity) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "DELETE FROM user_slack_links WHERE identity_issuer = ? AND identity_subject = ?",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

fn link_from_row(row: &SqliteRow) -> Option<SlackLink> {
    let identity = IdpIdentity::new(
        row.try_get::<String, _>("identity_issuer").ok()?,
        row.try_get::<String, _>("identity_subject").ok()?,
    )
    .ok()?;
    Some(SlackLink {
        team_id:         row.try_get("team_id").ok()?,
        slack_user_id:   row.try_get("slack_user_id").ok()?,
        slack_user_name: row.try_get("slack_user_name").ok()?,
        user:            ActingUser::new(identity, row.try_get::<String, _>("login").ok()?),
        linked_at:       DateTime::from_timestamp_millis(row.try_get("linked_at_ms").ok()?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, SlackLinkStore) {
        let dir = tempfile::tempdir().unwrap();
        let database = fabro_db::Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .unwrap();
        database.migrate().await.unwrap();
        (dir, SlackLinkStore::new(database.clone_pool()))
    }

    fn alice() -> ActingUser {
        ActingUser::new(
            IdpIdentity::new("https://github.com", "1001").unwrap(),
            "alice",
        )
    }

    #[tokio::test]
    async fn a_link_is_confirmed_once_and_only_before_it_expires() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let token = store.request("T1", "U1", Some("ada"), now).await.unwrap();

        let link = store.confirm(&token, &alice(), now).await.unwrap().unwrap();
        assert_eq!(link.slack_user_name.as_deref(), Some("ada"));
        assert_eq!(store.user_for("T1", "U1").await.unwrap(), Some(alice()));
        assert_eq!(
            store.confirm(&token, &alice(), now).await.unwrap(),
            None,
            "used"
        );

        let late = store.request("T1", "U2", None, now).await.unwrap();
        let after = now + Duration::minutes(LINK_REQUEST_TTL_MINUTES + 1);
        assert_eq!(
            store.confirm(&late, &alice(), after).await.unwrap(),
            None,
            "expired"
        );
        assert_eq!(store.user_for("T1", "U2").await.unwrap(), None);
        assert_eq!(
            store.confirm("nonsense", &alice(), now).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn unlinking_removes_the_link() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let token = store.request("T1", "U1", None, now).await.unwrap();
        store.confirm(&token, &alice(), now).await.unwrap();
        assert_eq!(store.links_of(&alice().identity).await.unwrap().len(), 1);

        assert!(store.unlink_slack_user("T1", "U1").await.unwrap());
        assert_eq!(store.user_for("T1", "U1").await.unwrap(), None);
        assert!(!store.unlink_slack_user("T1", "U1").await.unwrap());
    }
}
