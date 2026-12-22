//! Move the account credentials stored in ACP agents' shared `env` to
//! credential slots.
//!
//! Before per-user credentials, an agent's `env` could hold a vendor token
//! (`CLAUDE_CODE_OAUTH_TOKEN`, an API key) that every run used, whoever
//! started it. The API now refuses those names in `env`, so an agent stored
//! by an older release is rewritten here: each known credential name moves to
//! `credential_env`. Its value becomes the `dev` user's credential on a server
//! whose only sign-in is the dev token (one person holds it), and is
//! discarded otherwise, because nothing says whose account it was.
//!
//! State-driven: an agent with no known credential in `env` is left alone,
//! so a second run changes nothing, and a value the user already stored for
//! the slot is never overwritten. Delete this once no supported release can
//! have written such an agent.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use fabro_types::{AcpAgentId, IdpIdentity};

use crate::error::AcpAgentStoreError;
use crate::store::AcpAgentStore;
use crate::user_credentials::UserAcpCredentialStore;

pub const REMOVAL_DEADLINE: &str = "2027-06-30";

/// What the migration did, by agent and variable name. Never a value.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SharedCredentialsReport {
    /// The slots each changed agent gained.
    pub moved:     BTreeMap<AcpAgentId, Vec<String>>,
    /// Slots whose value became the seeded user's.
    pub seeded:    usize,
    /// Agents whose values were discarded, because the server has more than
    /// the dev token to sign in with.
    pub discarded: Vec<AcpAgentId>,
}

impl SharedCredentialsReport {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.moved.is_empty()
    }
}

/// Move every stored agent's shared credentials to slots. `seed_for` is the
/// user whose credentials the values become (the `dev` user on a
/// dev-token-only server); `None` discards them.
pub async fn move_shared_credentials_to_slots(
    agents: &AcpAgentStore,
    credentials: &UserAcpCredentialStore,
    seed_for: Option<&IdpIdentity>,
    now: DateTime<Utc>,
) -> Result<SharedCredentialsReport, AcpAgentStoreError> {
    let mut report = SharedCredentialsReport::default();
    for definition in agents.list() {
        let has_shared = definition
            .fields
            .env
            .keys()
            .any(|name| fabro_static::is_acp_credential_env_name(name));
        if !has_shared {
            continue;
        }
        let taken = agents.take_shared_credentials(&definition.id).await?;
        if taken.is_empty() {
            continue;
        }
        match seed_for {
            Some(identity) => {
                for (name, value) in &taken {
                    if credentials
                        .seed_if_absent(identity, &definition.id, name, value, now)
                        .await?
                    {
                        report.seeded += 1;
                    }
                }
            }
            None => report.discarded.push(definition.id.clone()),
        }
        report
            .moved
            .insert(definition.id.clone(), taken.into_keys().collect());
    }
    Ok(report)
}
