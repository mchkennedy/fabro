//! Whether one of Fabro's own uses of an ACP agent (Ask Fabro, the run title,
//! pull request text, detection) starts the agent for a user, and with what:
//! the one decision every ACP caller outside Petri makes
//! (`docs/plans/acp-user-credentials.md`, section 8).
//!
//! It is the rule Petri's check applies to a run's stages
//! (`fabro_petri::acp_admission`), over [`acp_availability`]:
//!
//! - a catalog agent the user can use starts with their slot values in its
//!   environment, and those values are the session's sensitive values;
//! - an agent written inline has no slots, so it starts only for `dev` on a
//!   server whose only sign-in is the dev token, on the host's own sign-in;
//! - anything else uses the API, with the reason.

use std::collections::BTreeMap;

use fabro_types::acp_availability::{AcpAvailability, AcpUnavailableReason, acp_availability};
use fabro_types::settings::run::{AcpAgentSettings, RunAgentSettings};
use fabro_types::{AcpAgentFields, AcpCredentialMode, ActingUser, AgentBackend, IdpIdentity};

use crate::command::AcpCommand;
use crate::error::AcpError;

/// What to start for a user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Start the agent.
    Acp(AcpLaunch),
    /// Use the API instead.
    Api { reason: AcpUnavailableReason },
}

/// An agent to start: its command, with the user's slot values in its `env`.
#[derive(Clone, PartialEq, Eq)]
pub struct AcpLaunch {
    pub command:      AcpCommand,
    /// The slot values in [`AcpCommand::env`]: a session masks them in
    /// everything it reports ([`crate::SessionConfig::sensitive`]).
    pub sensitive:    Vec<String>,
    /// The login whose account the agent runs on, for a `per_user` agent.
    pub account:      Option<String>,
    /// Whether the agent is meant to use the host's own sign-in, so a host
    /// launch keeps the real `HOME` rather than an empty one.
    pub host_sign_in: bool,
}

impl std::fmt::Debug for AcpLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpLaunch")
            .field("program", &self.command.program)
            .field("sensitive", &self.sensitive.len())
            .field("account", &self.account)
            .field("host_sign_in", &self.host_sign_in)
            .finish_non_exhaustive()
    }
}

/// What the decision reads besides the agent's settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct LaunchFor<'a> {
    /// The catalog agent the settings' `catalog_id` names, when it names one
    /// that is still in the catalog. `None` is an inline agent.
    pub agent:          Option<&'a AcpAgentFields>,
    /// Whom the agent would act for.
    pub user:           Option<&'a ActingUser>,
    /// That user's stored values for the agent.
    pub values:         Option<&'a BTreeMap<String, String>>,
    /// Whether the dev token is the server's only sign-in method.
    pub dev_token_only: bool,
}

/// The ACP agent a run's settings name for Fabro's own uses: its
/// `[run.agent.acp]`, when `backend = "acp"` and the table names an agent.
#[must_use]
pub fn run_agent_settings(agent: &RunAgentSettings) -> Option<&AcpAgentSettings> {
    if agent.backend != Some(AgentBackend::Acp) {
        return None;
    }
    agent.acp.as_ref().filter(|acp| acp.names_agent())
}

/// Whether `settings`' agent starts for `inputs.user`, and with what. An
/// error is a command the settings cannot start at all, whoever asks.
pub fn acp_launch(settings: &AcpAgentSettings, inputs: LaunchFor<'_>) -> Result<Launch, AcpError> {
    let mut command = AcpCommand::from_settings(settings)?;
    let identity = inputs.user.map(|user| &user.identity);
    let Some(agent) = inputs.agent.filter(|_| settings.catalog_id.is_some()) else {
        let host_sign_in = inputs.dev_token_only && identity == Some(&IdpIdentity::dev());
        return Ok(if host_sign_in {
            Launch::Acp(AcpLaunch {
                command,
                sensitive: Vec::new(),
                account: None,
                host_sign_in: true,
            })
        } else {
            Launch::Api {
                reason: AcpUnavailableReason::InlineAgent,
            }
        });
    };
    match acp_availability(Some(agent), identity, inputs.values, inputs.dev_token_only) {
        AcpAvailability::Unavailable { reason } => Ok(Launch::Api { reason }),
        AcpAvailability::Available { values } => {
            let sensitive = values.values().cloned().collect();
            command.env.extend(values);
            Ok(Launch::Acp(AcpLaunch {
                command,
                sensitive,
                account: match agent.credentials {
                    AcpCredentialMode::PerUser => inputs.user.map(|user| user.login.clone()),
                    AcpCredentialMode::None => None,
                },
                host_sign_in: agent.credentials == AcpCredentialMode::PerUser
                    && agent.credential_env.is_empty(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(catalog_id: Option<&str>) -> AcpAgentSettings {
        AcpAgentSettings {
            command: Some("claude-agent-acp --flag".into()),
            catalog_id: catalog_id.map(Into::into),
            ..AcpAgentSettings::default()
        }
    }

    fn agent(credentials: AcpCredentialMode, slots: &[&str]) -> AcpAgentFields {
        AcpAgentFields {
            command: vec!["claude-agent-acp".into()],
            credentials,
            credential_env: slots.iter().map(|slot| (*slot).to_owned()).collect(),
            ..AcpAgentFields::default()
        }
    }

    fn alice() -> ActingUser {
        ActingUser {
            identity: IdpIdentity::new("https://github.com", "1001").expect("an identity"),
            login:    "alice".into(),
        }
    }

    fn dev() -> ActingUser {
        ActingUser {
            identity: IdpIdentity::dev(),
            login:    "dev".into(),
        }
    }

    fn token() -> BTreeMap<String, String> {
        BTreeMap::from([("CLAUDE_CODE_OAUTH_TOKEN".into(), "alice-token".into())])
    }

    #[test]
    fn a_user_with_credentials_gets_them_in_the_env_and_as_sensitive_values() {
        let claude = agent(AcpCredentialMode::PerUser, &["CLAUDE_CODE_OAUTH_TOKEN"]);
        let user = alice();
        let values = token();
        let Launch::Acp(launch) = acp_launch(&settings(Some("claude")), LaunchFor {
            agent:          Some(&claude),
            user:           Some(&user),
            values:         Some(&values),
            dev_token_only: false,
        })
        .expect("a command") else {
            panic!("alice can start claude");
        };
        assert_eq!(launch.command.program, "claude-agent-acp");
        assert_eq!(launch.command.env["CLAUDE_CODE_OAUTH_TOKEN"], "alice-token");
        assert_eq!(launch.sensitive, vec!["alice-token".to_owned()]);
        assert_eq!(launch.account.as_deref(), Some("alice"));
        assert!(!launch.host_sign_in);
        assert!(
            !format!("{launch:?}").contains("alice-token"),
            "Debug hides the values"
        );
    }

    #[test]
    fn a_user_without_credentials_or_nobody_uses_the_api() {
        let claude = agent(AcpCredentialMode::PerUser, &["CLAUDE_CODE_OAUTH_TOKEN"]);
        let user = alice();
        assert_eq!(
            acp_launch(&settings(Some("claude")), LaunchFor {
                agent: Some(&claude),
                user: Some(&user),
                ..LaunchFor::default()
            })
            .expect("a command"),
            Launch::Api {
                reason: AcpUnavailableReason::NoCredentials,
            }
        );
        assert_eq!(
            acp_launch(&settings(Some("claude")), LaunchFor {
                agent: Some(&claude),
                ..LaunchFor::default()
            })
            .expect("a command"),
            Launch::Api {
                reason: AcpUnavailableReason::NoActingUser,
            }
        );
    }

    #[test]
    fn an_inline_agent_starts_only_on_the_hosts_own_sign_in() {
        let user = alice();
        assert_eq!(
            acp_launch(&settings(None), LaunchFor {
                user: Some(&user),
                ..LaunchFor::default()
            })
            .expect("a command"),
            Launch::Api {
                reason: AcpUnavailableReason::InlineAgent,
            }
        );
        let dev = dev();
        let Launch::Acp(launch) = acp_launch(&settings(None), LaunchFor {
            user: Some(&dev),
            dev_token_only: true,
            ..LaunchFor::default()
        })
        .expect("a command") else {
            panic!("dev on a dev-token-only server uses the host's own sign-in");
        };
        assert!(launch.host_sign_in);
        assert!(launch.sensitive.is_empty());
    }

    #[test]
    fn a_none_agent_starts_for_anyone_with_no_account() {
        let local = agent(AcpCredentialMode::None, &[]);
        let Launch::Acp(launch) = acp_launch(&settings(Some("local")), LaunchFor {
            agent: Some(&local),
            ..LaunchFor::default()
        })
        .expect("a command") else {
            panic!("a none agent needs nobody");
        };
        assert_eq!(launch.account, None);
        assert!(!launch.host_sign_in);
    }

    #[test]
    fn a_run_names_its_agent_only_on_the_acp_backend() {
        let mut agent = RunAgentSettings {
            acp: Some(settings(Some("claude"))),
            ..RunAgentSettings::default()
        };
        assert!(run_agent_settings(&agent).is_none());
        agent.backend = Some(AgentBackend::Acp);
        assert!(run_agent_settings(&agent).is_some());
    }
}
