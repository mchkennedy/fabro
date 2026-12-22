//! Fabro's check before a run's ACP agent starts, installed as Petri's
//! `AcpAdmissionHandle` capability (`docs/plans/acp-user-credentials.md`,
//! section 7).
//!
//! Petri asks it once per stage attempt, and once per ACP hook, with the
//! catalog id of the agent (none for an agent written inline) and whether
//! the workspace is on the host. The answer is
//! [`fabro_types::acp_availability`] for the run's acting user, over the
//! snapshot the run took when it started, so it agrees with the secret
//! references [`crate::secrets::VaultSecrets::for_run`] resolves:
//!
//! - an agent the acting user can use starts with their slot values (as
//!   secrets, so Petri masks them) and names their login as its account (a
//!   `none` agent names no account);
//! - an agent written inline has no slots, so it starts only for `dev` on a
//!   server whose only sign-in is the dev token, on the host's own sign-in;
//! - anything else runs on the API agent, with the reason.
//!
//! On the host, an admitted agent gets an empty per-run `HOME`, so the
//! server account's own `~/.claude`, `~/.codex` or `~/.gemini` is never
//! picked up, except in the one case meant to use them: the host's own
//! sign-in.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;

use fabro_types::acp_availability::{AcpAvailability, AcpUnavailableReason, acp_availability};
use fabro_types::auth::IdpIdentity;
use fabro_types::{AcpAgentFields, AcpAgentId, AcpCredentialMode, ActingUser};
use petri_attractor_steps::acp::admission::{AcpAdmission, AcpDecision, AcpStart};
use tracing::warn;

/// The directory, under the run's scratch directory, a host run's admitted
/// ACP agents get as their empty `HOME`.
pub const HOME_DIR: &str = "acp-home";

/// The check for one run.
#[derive(Debug, Clone)]
pub struct AcpCheck {
    /// The server's agent catalog, as the run's snapshot read it.
    pub agents:         HashMap<AcpAgentId, AcpAgentFields>,
    /// Whom the run acts for, if anyone.
    pub acting_user:    Option<ActingUser>,
    /// The acting user's stored values, by agent.
    pub credentials:    BTreeMap<AcpAgentId, BTreeMap<String, String>>,
    /// Whether the dev token is the server's only sign-in method.
    pub dev_token_only: bool,
    /// The directory a host run's admitted agents get as `HOME`, created
    /// empty on first use.
    pub empty_home:     PathBuf,
}

impl AcpCheck {
    fn identity(&self) -> Option<&IdpIdentity> {
        self.acting_user.as_ref().map(|user| &user.identity)
    }

    /// Whether the host's own sign-in is what the agent should use: the
    /// `dev` user on a dev-token-only server, with an agent that has no
    /// slots of its own.
    fn host_sign_in(&self) -> bool {
        self.dev_token_only && self.identity() == Some(&IdpIdentity::dev())
    }

    fn decide(&self, request: &AcpStart<'_>) -> AcpDecision {
        let catalog = request
            .agent_id
            .and_then(|id| AcpAgentId::new(id).ok())
            .and_then(|id| self.agents.get_key_value(&id));
        let Some((id, agent)) = catalog else {
            // An inline agent, or one gone from the catalog since the run
            // was admitted: it can only be using the host's own sign-in.
            return if self.host_sign_in() {
                AcpDecision::Start {
                    env:        BTreeMap::new(),
                    secret_env: BTreeMap::new(),
                    account:    None,
                }
            } else {
                use_api(AcpUnavailableReason::InlineAgent)
            };
        };
        match acp_availability(
            Some(agent),
            self.identity(),
            self.credentials.get(id),
            self.dev_token_only,
        ) {
            AcpAvailability::Unavailable { reason } => use_api(reason),
            AcpAvailability::Available { values } => {
                let host_sign_in = agent.credentials == AcpCredentialMode::PerUser
                    && agent.credential_env.is_empty();
                let mut env = BTreeMap::new();
                if request.host && !host_sign_in {
                    match fs::create_dir_all(&self.empty_home) {
                        Ok(()) => {
                            env.insert(
                                "HOME".to_owned(),
                                self.empty_home.to_string_lossy().into_owned(),
                            );
                        }
                        Err(err) => {
                            warn!(
                                path = %self.empty_home.display(),
                                error = %err,
                                "the ACP agent's empty HOME could not be created"
                            );
                            return use_api_because("the agent's empty HOME could not be created");
                        }
                    }
                }
                let account = match agent.credentials {
                    AcpCredentialMode::PerUser => {
                        self.acting_user.as_ref().map(|user| user.login.clone())
                    }
                    AcpCredentialMode::None => None,
                };
                AcpDecision::Start {
                    env,
                    secret_env: values,
                    account,
                }
            }
        }
    }
}

fn use_api(reason: AcpUnavailableReason) -> AcpDecision {
    use_api_because(reason.as_str())
}

fn use_api_because(reason: &str) -> AcpDecision {
    AcpDecision::UseApi {
        reason: reason.to_owned(),
    }
}

impl AcpAdmission for AcpCheck {
    fn admit(&self, request: &AcpStart<'_>) -> AcpDecision {
        self.decide(request)
    }
}

#[cfg(test)]
mod tests {
    use petri_attractor_steps::acp::AgentCommand;

    use super::*;

    fn agent(credentials: AcpCredentialMode, slots: &[&str]) -> AcpAgentFields {
        AcpAgentFields {
            command: vec!["claude-agent-acp".into()],
            credentials,
            credential_env: slots.iter().map(|slot| (*slot).to_owned()).collect(),
            ..AcpAgentFields::default()
        }
    }

    fn id(value: &str) -> AcpAgentId {
        AcpAgentId::new(value).expect("an agent id")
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

    fn check(acting_user: Option<ActingUser>, dev_token_only: bool) -> AcpCheck {
        let token = BTreeMap::from([(
            "CLAUDE_CODE_OAUTH_TOKEN".to_owned(),
            "alice-token".to_owned(),
        )]);
        AcpCheck {
            agents: HashMap::from([
                (
                    id("claude"),
                    agent(AcpCredentialMode::PerUser, &["CLAUDE_CODE_OAUTH_TOKEN"]),
                ),
                (id("slotless"), agent(AcpCredentialMode::PerUser, &[])),
                (id("local"), agent(AcpCredentialMode::None, &[])),
            ]),
            credentials: acting_user
                .as_ref()
                .filter(|user| user.login == "alice")
                .map(|_| BTreeMap::from([(id("claude"), token)]))
                .unwrap_or_default(),
            acting_user,
            dev_token_only,
            empty_home: tempfile::tempdir().expect("a temp dir").keep().join("home"),
        }
    }

    fn ask(check: &AcpCheck, agent_id: Option<&str>, host: bool) -> AcpDecision {
        let command = AgentCommand::from_command_line("claude-agent-acp").expect("splits");
        check.admit(&AcpStart {
            node: "a",
            agent_id,
            command: &command,
            host,
        })
    }

    fn reason(decision: &AcpDecision) -> Option<&str> {
        match decision {
            AcpDecision::UseApi { reason } => Some(reason),
            AcpDecision::Start { .. } => None,
        }
    }

    #[test]
    fn a_user_with_credentials_starts_with_them_as_secrets_and_their_account() {
        let check = check(Some(alice()), false);
        let AcpDecision::Start {
            env,
            secret_env,
            account,
        } = ask(&check, Some("claude"), false)
        else {
            panic!("alice can start claude");
        };
        assert!(env.is_empty(), "a sandbox run gets no HOME override");
        assert_eq!(secret_env["CLAUDE_CODE_OAUTH_TOKEN"], "alice-token");
        assert_eq!(account.as_deref(), Some("alice"));
    }

    #[test]
    fn a_host_run_gets_an_empty_home_except_on_the_hosts_own_sign_in() {
        let AcpDecision::Start { env, .. } =
            ask(&check(Some(alice()), false), Some("claude"), true)
        else {
            panic!("alice can start claude");
        };
        let home = PathBuf::from(&env["HOME"]);
        assert!(home.is_dir(), "created empty");
        assert_eq!(home.read_dir().expect("readable").count(), 0);

        let AcpDecision::Start { env, account, .. } =
            ask(&check(Some(dev()), true), Some("slotless"), true)
        else {
            panic!("dev uses the host's own sign-in");
        };
        assert!(env.is_empty(), "the host's own sign-in keeps the real HOME");
        assert_eq!(account.as_deref(), Some("dev"));
    }

    #[test]
    fn a_none_agent_starts_for_anyone_and_claims_no_account() {
        let AcpDecision::Start {
            account,
            secret_env,
            ..
        } = ask(&check(None, false), Some("local"), false)
        else {
            panic!("a none agent needs no one");
        };
        assert_eq!(account, None);
        assert!(secret_env.is_empty());
    }

    #[test]
    fn refusals_name_their_reason() {
        let bob = ActingUser {
            identity: IdpIdentity::new("https://github.com", "1002").expect("an identity"),
            login:    "bob".into(),
        };
        assert_eq!(
            reason(&ask(
                &check(Some(bob.clone()), false),
                Some("claude"),
                false
            )),
            Some("no_credentials")
        );
        assert_eq!(
            reason(&ask(&check(None, false), Some("claude"), false)),
            Some("no_acting_user")
        );
        assert_eq!(
            reason(&ask(&check(Some(bob), false), Some("slotless"), false)),
            Some("agent_has_no_slots")
        );
        assert_eq!(
            reason(&ask(&check(Some(alice()), false), None, false)),
            Some("inline_agent")
        );
        assert_eq!(
            reason(&ask(&check(Some(alice()), false), Some("deleted"), false)),
            Some("inline_agent"),
            "an agent gone from the catalog is treated as inline"
        );
    }

    #[test]
    fn an_inline_agent_starts_for_dev_on_a_dev_token_only_server() {
        let AcpDecision::Start { env, .. } = ask(&check(Some(dev()), true), None, true) else {
            panic!("dev on a dev-token-only server");
        };
        assert!(env.is_empty(), "on the host's own sign-in");
        assert_eq!(
            reason(&ask(&check(Some(dev()), false), None, true)),
            Some("inline_agent"),
            "not once another sign-in method is on"
        );
    }
}
