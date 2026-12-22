//! Whether an ACP agent can start for a user: the one place the rule lives
//! (`docs/plans/acp-user-credentials.md`, section 3).
//!
//! The server reads it for the profile page and the run's notices, and the
//! worker reads it at every ACP start. Both pass the same inputs: the
//! agent's catalog fields, the acting user, that user's stored values for
//! the agent, and whether the dev token is the server's only sign-in method.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use strum::{Display, EnumString, IntoStaticStr};

use crate::acp_agent_store::{AcpAgentFields, AcpCredentialMode};
use crate::auth::IdpIdentity;

/// The prefix of the secret names a run's catalog gives an agent's credential
/// slots: `acp-user:<agent>:<ENV>`. Vault names are environment-style, so a
/// name with colons cannot collide with one.
pub const USER_CREDENTIAL_SECRET_PREFIX: &str = "acp-user:";

/// The secret name that resolves to the acting user's value for `agent`'s
/// slot `env`.
#[must_use]
pub fn user_credential_secret_name(agent: &str, env: &str) -> String {
    format!("{USER_CREDENTIAL_SECRET_PREFIX}{agent}:{env}")
}

/// The agent and slot a [`user_credential_secret_name`] names.
#[must_use]
pub fn parse_user_credential_secret_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix(USER_CREDENTIAL_SECRET_PREFIX)?;
    let (agent, env) = rest.split_once(':')?;
    (!agent.is_empty() && !env.is_empty()).then_some((agent, env))
}

/// Why an ACP agent cannot start for a user, so the stage runs on the API
/// agent instead.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    Display,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AcpUnavailableReason {
    /// Nobody is acting for the run (an automation with no owner).
    NoActingUser,
    /// The acting user has not stored a value for every slot.
    NoCredentials,
    /// The agent needs each user's account but names no slot to put it in.
    AgentHasNoSlots,
    /// The agent is an inline command, not a catalog agent, so it has no
    /// slots and no user can store credentials for it.
    InlineAgent,
}

impl AcpUnavailableReason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// Whether an ACP agent can start for a user, and with which values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpAvailability {
    /// The agent can start. `values` are the slot values to set in its
    /// process environment (empty for a `none` agent and for the host's own
    /// sign-in).
    Available {
        values: BTreeMap<String, String>,
    },
    Unavailable {
        reason: AcpUnavailableReason,
    },
}

impl AcpAvailability {
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
}

/// Whether `agent` can start for `identity`.
///
/// - `agent` is `None` for an inline command, which is never available.
/// - `user_values` are the acting user's stored values for this agent.
/// - `dev_token_only` is whether `dev-token` is the server's only sign-in
///   method: then the `dev` user of an agent with no slots runs on the host's
///   own sign-in, since one person holds the server and its account.
#[must_use]
pub fn acp_availability(
    agent: Option<&AcpAgentFields>,
    identity: Option<&IdpIdentity>,
    user_values: Option<&BTreeMap<String, String>>,
    dev_token_only: bool,
) -> AcpAvailability {
    let unavailable = |reason| AcpAvailability::Unavailable { reason };
    let Some(agent) = agent else {
        return unavailable(AcpUnavailableReason::InlineAgent);
    };
    if agent.credentials == AcpCredentialMode::None {
        return AcpAvailability::Available {
            values: BTreeMap::new(),
        };
    }
    let Some(identity) = identity else {
        return unavailable(AcpUnavailableReason::NoActingUser);
    };
    if agent.credential_env.is_empty() {
        return if dev_token_only && *identity == IdpIdentity::dev() {
            AcpAvailability::Available {
                values: BTreeMap::new(),
            }
        } else {
            unavailable(AcpUnavailableReason::AgentHasNoSlots)
        };
    }
    let mut values = BTreeMap::new();
    for name in &agent.credential_env {
        match user_values.and_then(|stored| stored.get(name)) {
            Some(value) => {
                values.insert(name.clone(), value.clone());
            }
            None => return unavailable(AcpUnavailableReason::NoCredentials),
        }
    }
    AcpAvailability::Available { values }
}

/// What the profile page shows for an agent: available, or why not. The
/// wire type behind the OpenAPI `AcpCredentialStatus` schema.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    Display,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AcpCredentialStatus {
    Available,
    NoActingUser,
    NoCredentials,
    AgentHasNoSlots,
    InlineAgent,
}

impl From<&AcpAvailability> for AcpCredentialStatus {
    fn from(value: &AcpAvailability) -> Self {
        match value {
            AcpAvailability::Available { .. } => Self::Available,
            AcpAvailability::Unavailable { reason } => match reason {
                AcpUnavailableReason::NoActingUser => Self::NoActingUser,
                AcpUnavailableReason::NoCredentials => Self::NoCredentials,
                AcpUnavailableReason::AgentHasNoSlots => Self::AgentHasNoSlots,
                AcpUnavailableReason::InlineAgent => Self::InlineAgent,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(slots: &[&str], credentials: AcpCredentialMode) -> AcpAgentFields {
        AcpAgentFields {
            display_name: "Claude".to_string(),
            command: vec!["claude-agent-acp".to_string()],
            credential_env: slots.iter().map(ToString::to_string).collect(),
            credentials,
            ..AcpAgentFields::default()
        }
    }

    fn alice() -> IdpIdentity {
        IdpIdentity::new("https://github.com", "1001").unwrap()
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "tests pass the availability straight from the call"
    )]
    fn reason(availability: AcpAvailability) -> AcpUnavailableReason {
        match availability {
            AcpAvailability::Unavailable { reason } => reason,
            AcpAvailability::Available { .. } => panic!("expected unavailable"),
        }
    }

    #[test]
    fn a_per_user_agent_needs_a_value_for_every_slot() {
        let claude = agent(&["TOKEN", "OTHER"], AcpCredentialMode::PerUser);
        let both = values(&[("TOKEN", "t"), ("OTHER", "o"), ("STALE", "s")]);
        assert_eq!(
            acp_availability(Some(&claude), Some(&alice()), Some(&both), false),
            AcpAvailability::Available {
                values: values(&[("TOKEN", "t"), ("OTHER", "o")]),
            },
            "only the agent's slots are set; a removed slot's value is not"
        );
        let one = values(&[("TOKEN", "t")]);
        assert_eq!(
            reason(acp_availability(
                Some(&claude),
                Some(&alice()),
                Some(&one),
                false
            )),
            AcpUnavailableReason::NoCredentials
        );
        assert_eq!(
            reason(acp_availability(Some(&claude), Some(&alice()), None, false)),
            AcpUnavailableReason::NoCredentials
        );
        assert_eq!(
            reason(acp_availability(Some(&claude), None, Some(&both), false)),
            AcpUnavailableReason::NoActingUser
        );
    }

    #[test]
    fn a_none_agent_is_always_available_and_an_inline_one_never() {
        let local = agent(&[], AcpCredentialMode::None);
        assert!(acp_availability(Some(&local), None, None, false).is_available());
        assert_eq!(
            reason(acp_availability(
                None,
                Some(&IdpIdentity::dev()),
                None,
                true
            )),
            AcpUnavailableReason::InlineAgent
        );
    }

    #[test]
    fn a_slotless_agent_runs_on_the_hosts_sign_in_only_for_dev_on_a_dev_token_only_server() {
        let slotless = agent(&[], AcpCredentialMode::PerUser);
        let dev = IdpIdentity::dev();
        assert_eq!(
            acp_availability(Some(&slotless), Some(&dev), None, true),
            AcpAvailability::Available {
                values: BTreeMap::new(),
            }
        );
        assert_eq!(
            reason(acp_availability(Some(&slotless), Some(&dev), None, false)),
            AcpUnavailableReason::AgentHasNoSlots
        );
        assert_eq!(
            reason(acp_availability(
                Some(&slotless),
                Some(&alice()),
                None,
                true
            )),
            AcpUnavailableReason::AgentHasNoSlots
        );
    }

    #[test]
    fn the_status_names_the_reason() {
        let status = AcpCredentialStatus::from(&AcpAvailability::Unavailable {
            reason: AcpUnavailableReason::NoCredentials,
        });
        assert_eq!(status, AcpCredentialStatus::NoCredentials);
        assert_eq!(status.to_string(), "no_credentials");
        assert_eq!(
            AcpUnavailableReason::AgentHasNoSlots.as_str(),
            "agent_has_no_slots"
        );
    }
}
