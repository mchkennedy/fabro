//! SQLite-backed storage for the users of a server: one row per identity
//! that has signed in, and whether the row makes it an admin.
//!
//! A row is only one of the ways to be an admin; the dev token and
//! `[server.auth] admins` are the others, and the server decides those
//! without this store (`fabro-server`'s `auth::permissions`).

use chrono::{DateTime, Utc};
use fabro_types::IdpIdentity;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqlitePool};

use crate::{Result, sqlite_row};

const RECORD_NAME: &str = "user";

/// A user of the server, as the `users` table holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub identity:      IdpIdentity,
    pub login:         String,
    /// The row makes the user an admin.
    pub is_admin:      bool,
    pub first_seen_at: DateTime<Utc>,
}

/// What a request to grant or revoke admin did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetAdminOutcome {
    Updated,
    /// No user has that identity.
    NotFound,
    /// The user is the last admin by row and nothing else names an admin.
    LastAdmin,
}

pub struct UserStore {
    pool: SqlitePool,
}

impl std::fmt::Debug for UserStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserStore").finish_non_exhaustive()
    }
}

impl UserStore {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Record that `identity` signed in as `login`, writing its row the
    /// first time and keeping the login current after that. When
    /// `may_become_first_admin` holds (a GitHub user, on a server whose
    /// `admins` names nobody) and no row is an admin, this user's row
    /// becomes one. The check and the grant are one statement, so two
    /// sign-ins at once cannot both win.
    pub async fn record_sign_in(
        &self,
        identity: &IdpIdentity,
        login: &str,
        now: DateTime<Utc>,
        may_become_first_admin: bool,
    ) -> Result<UserRecord> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r"
INSERT INTO users (identity_issuer, identity_subject, login, is_admin, first_seen_at_ms)
VALUES (?, ?, ?, 0, ?)
ON CONFLICT (identity_issuer, identity_subject) DO UPDATE SET login = excluded.login
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .bind(login)
        .bind(now.timestamp_millis())
        .execute(&mut *tx)
        .await?;
        if may_become_first_admin {
            sqlx::query(
                r"
UPDATE users SET is_admin = 1
WHERE identity_issuer = ? AND identity_subject = ?
  AND NOT EXISTS (SELECT 1 FROM users WHERE is_admin = 1)
",
            )
            .bind(identity.issuer())
            .bind(identity.subject())
            .execute(&mut *tx)
            .await?;
        }
        let row = sqlx::query(
            r"
SELECT identity_issuer, identity_subject, login, is_admin, first_seen_at_ms
FROM users WHERE identity_issuer = ? AND identity_subject = ?
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        user_from_row(&row)
    }

    /// The user with `identity`, if it ever signed in.
    pub async fn get(&self, identity: &IdpIdentity) -> Result<Option<UserRecord>> {
        let row = sqlx::query(
            r"
SELECT identity_issuer, identity_subject, login, is_admin, first_seen_at_ms
FROM users WHERE identity_issuer = ? AND identity_subject = ?
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(user_from_row).transpose()
    }

    /// Every user, oldest first.
    pub async fn list(&self) -> Result<Vec<UserRecord>> {
        let rows = sqlx::query(
            r"
SELECT identity_issuer, identity_subject, login, is_admin, first_seen_at_ms
FROM users ORDER BY first_seen_at_ms, login
",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(user_from_row).collect()
    }

    /// Grant or revoke admin by row. A revoke of the last admin by row is
    /// refused unless `others_named` (`[server.auth] admins` names someone);
    /// the check and the change are one statement.
    pub async fn set_admin(
        &self,
        identity: &IdpIdentity,
        admin: bool,
        others_named: bool,
    ) -> Result<SetAdminOutcome> {
        if self.get(identity).await?.is_none() {
            return Ok(SetAdminOutcome::NotFound);
        }
        let result = if admin {
            sqlx::query(
                "UPDATE users SET is_admin = 1 WHERE identity_issuer = ? AND identity_subject = ?",
            )
            .bind(identity.issuer())
            .bind(identity.subject())
            .execute(&self.pool)
            .await?
        } else {
            sqlx::query(
                r"
UPDATE users SET is_admin = 0
WHERE identity_issuer = ? AND identity_subject = ?
  AND (
    is_admin = 0
    OR ?
    OR (SELECT COUNT(*) FROM users WHERE is_admin = 1) > 1
  )
",
            )
            .bind(identity.issuer())
            .bind(identity.subject())
            .bind(others_named)
            .execute(&self.pool)
            .await?
        };
        Ok(if result.rows_affected() == 0 {
            SetAdminOutcome::LastAdmin
        } else {
            SetAdminOutcome::Updated
        })
    }
}

fn user_from_row(row: &SqliteRow) -> Result<UserRecord> {
    Ok(UserRecord {
        identity:      sqlite_row::identity_from_row(row, RECORD_NAME)?,
        login:         row.try_get("login")?,
        is_admin:      row.try_get::<i64, _>("is_admin")? != 0,
        first_seen_at: sqlite_row::timestamp_from_row(row, RECORD_NAME, "first_seen_at_ms")?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::Utc;
    use fabro_types::IdpIdentity;
    use tokio::task::JoinSet;

    use super::{SetAdminOutcome, UserStore};
    use crate::test_support::sqlite_user_store;

    fn github(subject: &str) -> IdpIdentity {
        IdpIdentity::new("https://github.com", subject).unwrap()
    }

    #[tokio::test]
    async fn the_first_eligible_sign_in_becomes_admin_and_the_next_does_not() {
        let (_dir, store) = sqlite_user_store().await;
        let dev = IdpIdentity::new("fabro:dev", "dev").unwrap();
        let dev_row = store
            .record_sign_in(&dev, "dev", Utc::now(), false)
            .await
            .unwrap();
        assert!(!dev_row.is_admin, "the dev row is never an admin by row");

        let first = store
            .record_sign_in(&github("1"), "alice", Utc::now(), true)
            .await
            .unwrap();
        assert!(first.is_admin);
        let second = store
            .record_sign_in(&github("2"), "bob", Utc::now(), true)
            .await
            .unwrap();
        assert!(!second.is_admin);
        // Signing in again keeps the row and refreshes the login.
        let again = store
            .record_sign_in(&github("1"), "alice-renamed", Utc::now(), true)
            .await
            .unwrap();
        assert!(again.is_admin);
        assert_eq!(again.login, "alice-renamed");
        assert_eq!(again.first_seen_at, first.first_seen_at);
        assert_eq!(store.list().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn simultaneous_first_sign_ins_make_one_admin() {
        let (_dir, store) = sqlite_user_store().await;
        let store = Arc::new(store);
        let mut tasks = JoinSet::new();
        for subject in 0..8 {
            let store = Arc::clone(&store);
            tasks.spawn(async move {
                store
                    .record_sign_in(
                        &github(&subject.to_string()),
                        &format!("user{subject}"),
                        Utc::now(),
                        true,
                    )
                    .await
                    .unwrap()
            });
        }
        let mut admins = 0;
        while let Some(user) = tasks.join_next().await {
            admins += usize::from(user.unwrap().is_admin);
        }
        assert_eq!(admins, 1);
    }

    #[tokio::test]
    async fn the_last_admin_by_row_cannot_be_revoked_unless_settings_name_one() {
        let (_dir, store) = sqlite_user_store().await;
        let alice = github("1");
        let bob = github("2");
        store
            .record_sign_in(&alice, "alice", Utc::now(), true)
            .await
            .unwrap();
        store
            .record_sign_in(&bob, "bob", Utc::now(), true)
            .await
            .unwrap();
        assert_eq!(
            store.set_admin(&alice, false, false).await.unwrap(),
            SetAdminOutcome::LastAdmin
        );
        assert_eq!(
            store.set_admin(&bob, true, false).await.unwrap(),
            SetAdminOutcome::Updated
        );
        assert_eq!(
            store.set_admin(&alice, false, false).await.unwrap(),
            SetAdminOutcome::Updated
        );
        assert_eq!(
            store.set_admin(&bob, false, false).await.unwrap(),
            SetAdminOutcome::LastAdmin
        );
        assert_eq!(
            store.set_admin(&bob, false, true).await.unwrap(),
            SetAdminOutcome::Updated
        );
        assert_eq!(
            store.set_admin(&github("3"), true, false).await.unwrap(),
            SetAdminOutcome::NotFound
        );
    }
}
