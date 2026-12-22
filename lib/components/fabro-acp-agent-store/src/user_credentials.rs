//! Each user's own values for ACP agents' credential slots
//! (`user_acp_credentials`).
//!
//! Every read takes the owner's identity: there is no method that lists
//! values across users. An admin can delete a user's values without reading
//! them ([`UserAcpCredentialStore::delete_all`]).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use fabro_types::{AcpAgentId, IdpIdentity};
use sqlx::Row as _;

use crate::error::AcpAgentStoreError;

/// One stored slot, without its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSlot {
    pub env_name:   String,
    pub updated_at: DateTime<Utc>,
}

/// A user's values for every agent they set, keyed by agent and then by
/// variable name.
pub type UserCredentialValues = BTreeMap<AcpAgentId, BTreeMap<String, String>>;

pub struct UserAcpCredentialStore {
    pool: DbPool,
}

impl std::fmt::Debug for UserAcpCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserAcpCredentialStore")
            .finish_non_exhaustive()
    }
}

impl UserAcpCredentialStore {
    #[must_use]
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Store `values` as `identity`'s for the agent `agent`, replacing any
    /// stored value of the same names and keeping the others.
    pub async fn set(
        &self,
        identity: &IdpIdentity,
        agent: &AcpAgentId,
        values: &BTreeMap<String, String>,
        now: DateTime<Utc>,
    ) -> Result<(), AcpAgentStoreError> {
        let mut tx = self.pool.begin().await?;
        for (name, value) in values {
            sqlx::query(
                r"
INSERT INTO user_acp_credentials
    (identity_issuer, identity_subject, acp_agent_id, env_name, value, updated_at_ms)
VALUES (?, ?, ?, ?, ?, ?)
ON CONFLICT (identity_issuer, identity_subject, acp_agent_id, env_name)
DO UPDATE SET value = excluded.value, updated_at_ms = excluded.updated_at_ms
",
            )
            .bind(identity.issuer())
            .bind(identity.subject())
            .bind(agent.as_str())
            .bind(name)
            .bind(value)
            .bind(now.timestamp_millis())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Store `value` as `identity`'s for the slot `name` of `agent` unless
    /// they already have one. Returns whether it was stored. The upgrade
    /// seeds the `dev` user this way, so a value the user set wins.
    pub async fn seed_if_absent(
        &self,
        identity: &IdpIdentity,
        agent: &AcpAgentId,
        name: &str,
        value: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AcpAgentStoreError> {
        let result = sqlx::query(
            r"
INSERT INTO user_acp_credentials
    (identity_issuer, identity_subject, acp_agent_id, env_name, value, updated_at_ms)
VALUES (?, ?, ?, ?, ?, ?)
ON CONFLICT (identity_issuer, identity_subject, acp_agent_id, env_name) DO NOTHING
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .bind(agent.as_str())
        .bind(name)
        .bind(value)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// The slots `identity` has stored for `agent`, without their values.
    pub async fn slots(
        &self,
        identity: &IdpIdentity,
        agent: &AcpAgentId,
    ) -> Result<Vec<StoredSlot>, AcpAgentStoreError> {
        let rows = sqlx::query(
            r"
SELECT env_name, updated_at_ms FROM user_acp_credentials
WHERE identity_issuer = ? AND identity_subject = ? AND acp_agent_id = ?
ORDER BY env_name
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .bind(agent.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let millis: i64 = row.try_get("updated_at_ms")?;
                Ok(StoredSlot {
                    env_name:   row.try_get("env_name")?,
                    updated_at: DateTime::from_timestamp_millis(millis).unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Every value `identity` has stored, by agent: what a run acting for
    /// them may resolve, read once when its worker starts.
    pub async fn values(
        &self,
        identity: &IdpIdentity,
    ) -> Result<UserCredentialValues, AcpAgentStoreError> {
        let rows = sqlx::query(
            r"
SELECT acp_agent_id, env_name, value FROM user_acp_credentials
WHERE identity_issuer = ? AND identity_subject = ?
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .fetch_all(&self.pool)
        .await?;
        let mut values = UserCredentialValues::new();
        for row in rows {
            let agent = AcpAgentId::new(row.try_get::<String, _>("acp_agent_id")?)?;
            values
                .entry(agent)
                .or_default()
                .insert(row.try_get("env_name")?, row.try_get("value")?);
        }
        Ok(values)
    }

    /// Delete `identity`'s values for `agent`. Returns how many were deleted.
    pub async fn delete_agent(
        &self,
        identity: &IdpIdentity,
        agent: &AcpAgentId,
    ) -> Result<u64, AcpAgentStoreError> {
        let result = sqlx::query(
            r"
DELETE FROM user_acp_credentials
WHERE identity_issuer = ? AND identity_subject = ? AND acp_agent_id = ?
",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .bind(agent.as_str())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Delete every value `identity` stored, without reading any: for an
    /// admin removing the credentials of someone who has left.
    pub async fn delete_all(&self, identity: &IdpIdentity) -> Result<u64, AcpAgentStoreError> {
        let result = sqlx::query(
            "DELETE FROM user_acp_credentials WHERE identity_issuer = ? AND identity_subject = ?",
        )
        .bind(identity.issuer())
        .bind(identity.subject())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Record that the upgrade discarded `agent`'s shared account credential
    /// (a server with GitHub sign-in, where nothing says whose it was). The
    /// first time is kept.
    pub async fn mark_shared_value_discarded(
        &self,
        agent: &AcpAgentId,
        now: DateTime<Utc>,
    ) -> Result<(), AcpAgentStoreError> {
        sqlx::query(
            r"
INSERT INTO acp_shared_credential_discards (acp_agent_id, discarded_at_ms)
SELECT ?, ? WHERE EXISTS (SELECT 1 FROM acp_agents WHERE id = ?)
ON CONFLICT (acp_agent_id) DO NOTHING
",
        )
        .bind(agent.as_str())
        .bind(now.timestamp_millis())
        .bind(agent.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The agents whose shared account credential the upgrade discarded.
    pub async fn shared_value_discarded(&self) -> Result<BTreeSet<AcpAgentId>, AcpAgentStoreError> {
        let rows = sqlx::query("SELECT acp_agent_id FROM acp_shared_credential_discards")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| Ok(AcpAgentId::new(row.try_get::<String, _>("acp_agent_id")?)?))
            .collect()
    }
}
