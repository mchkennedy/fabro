//! Detecting what a catalog ACP agent offers: its models, reasoning efforts
//! and session modes.
//!
//! The agent is started where a run would start it: in a sandbox of one of
//! the server's environments. The sandbox is created for the detection and
//! removed when it ends, however it ends. The agent's `env` is given to the
//! agent's process, not to the sandbox; the environment's own `env` is not
//! applied (it may name vault secrets, and a detection reads no secret).
//!
//! The agent starts on the requesting user's credentials for it, as a run
//! acting for them would; a user without them is told so rather than the
//! agent starting on the server account's own sign-in.
//!
//! The session is tool-free, as a run title's is: every permission request
//! is rejected, and no prompt is sent. The agent answers `initialize` and
//! `session/new` and is stopped.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use fabro_acp::{
    AcpCommand, AcpError, AcpSession, AgentInfo, Launch, OptionValue, RejectAll, SandboxTransport,
    SessionConfig,
};
use fabro_environment::EnvironmentId;
use fabro_types::acp_availability::AcpUnavailableReason;
use fabro_types::settings::run::{AcpAgentSettings, DockerfileSource, EnvironmentSettings};
use fabro_types::{
    AcpAgentDefinition, AcpAgentOptionValue, AcpAgentOptions, ActingUser, SandboxProviderKind,
};
use fabro_util::error;
use sandbox_driver::{LifecycleTimers, SandboxProvider, SandboxSource, SandboxSpec, SnapshotId};
use tokio::time;
use tracing::{debug, warn};

use crate::sandbox_access;
use crate::server::{AppState, acp_launch};

/// The environment a detection runs in when the request names none.
pub(crate) const DEFAULT_ENVIRONMENT_ID: &str = "default";

/// The label a detection sandbox carries, so a leaked one can be told from a
/// run's (which carry `petri.run`).
const PURPOSE_LABEL: &str = "fabro.purpose";
const PURPOSE: &str = "acp-agent-detect";

/// How long each part of a detection may take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DetectTimeouts {
    /// Creating the sandbox: an image may have to be pulled or built.
    pub(crate) sandbox:   Duration,
    /// The agent's `initialize` and `session/new`.
    pub(crate) handshake: Duration,
}

impl Default for DetectTimeouts {
    fn default() -> Self {
        Self {
            sandbox:   Duration::from_mins(5),
            handshake: Duration::from_mins(1),
        }
    }
}

/// Why a detection did not yield options. Each names the step that failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DetectError {
    #[error("environment not found: {id}")]
    EnvironmentNotFound { id: String },
    /// The environment exists and cannot host a detection.
    #[error("environment `{id}` cannot run the agent: {reason}")]
    Environment { id: String, reason: String },
    /// The sandbox could not be created.
    #[error("{step} failed: {reason}")]
    Sandbox {
        step:   &'static str,
        reason: String,
    },
    /// The agent did not start or did not answer. `reason` carries the end
    /// of the agent's stderr when it exited.
    #[error("{step} failed: {reason}")]
    Agent { step: String, reason: String },
    /// The agent needs each user's own account, and the requesting user has
    /// no credentials for it (or it names no slot to hold them).
    #[error(
        "detecting what `{agent}` offers needs your credential for it ({reason}): add it on your \
         profile page under ACP credentials, then detect again"
    )]
    NeedsCredential {
        agent:  String,
        reason: AcpUnavailableReason,
    },
}

impl DetectError {
    /// The error detail an API answer carries: the failed step and why.
    pub(crate) fn detail(&self) -> String {
        self.to_string()
    }

    fn agent(error: &AcpError, timeout: Duration) -> Self {
        let step = match error {
            AcpError::InvalidAgent(_) | AcpError::Spawn { .. } => "starting the agent".to_string(),
            AcpError::Exited { during, .. } => format!("the agent's `{during}`"),
            AcpError::Refused { method, .. } => format!("the agent's `{method}`"),
            AcpError::Timeout(_) => {
                return Self::Agent {
                    step:   "the agent's handshake".to_string(),
                    reason: format!("no answer within {}s", timeout.as_secs()),
                };
            }
            AcpError::Io(_) | AcpError::Protocol(_) => "the agent's handshake".to_string(),
        };
        Self::Agent {
            step,
            reason: error::collect_chain(error).join(": "),
        }
    }
}

/// Detect what `agent` offers in a fresh sandbox of the environment
/// `environment_id`, started on `user`'s credentials for it as a run acting
/// for them would start it. The work runs on its own task: a client that
/// goes away mid-detection does not leave the sandbox behind.
pub(crate) async fn detect(
    state: &AppState,
    agent: &AcpAgentDefinition,
    environment_id: &str,
    user: &ActingUser,
) -> Result<AcpAgentOptions, DetectError> {
    let not_found = || DetectError::EnvironmentNotFound {
        id: environment_id.to_string(),
    };
    let id = EnvironmentId::new(environment_id).map_err(|_| not_found())?;
    let environment = state.environment_store().get(&id).ok_or_else(not_found)?;
    let spec = sandbox_spec(environment_id, &environment.settings)?;
    let unusable = |reason: String| DetectError::Environment {
        id: environment_id.to_string(),
        reason,
    };
    let access = state
        .provider_access()
        .await
        .map_err(|err| unusable(error::collect_chain(&err).join(": ")))?;
    let provider = sandbox_access::connect_provider(&environment.settings.provider, &access)
        .await
        .map_err(|err| unusable(error::collect_chain(&err).join(": ")))?;
    let launch = match acp_launch::for_user(state, &agent_settings(agent), Some(user)).await {
        Ok(Launch::Acp(launch)) => launch,
        Ok(Launch::Api { reason }) => {
            return Err(DetectError::NeedsCredential {
                agent: agent.id.to_string(),
                reason,
            });
        }
        Err(err) => {
            return Err(DetectError::Agent {
                step:   "starting the agent".to_string(),
                reason: error::collect_chain(&err).join(": "),
            });
        }
    };
    let mut command = launch.command;
    // On the host, an agent not meant to use the host's own sign-in gets an
    // empty `HOME`, kept for the detection, as a run's does.
    let home = if environment.settings.provider.is_local() && !launch.host_sign_in {
        let home = tempfile::tempdir().map_err(|err| DetectError::Sandbox {
            step:   "creating the agent's empty HOME",
            reason: err.to_string(),
        })?;
        command.env.insert(
            "HOME".to_string(),
            home.path().to_string_lossy().into_owned(),
        );
        Some(home)
    } else {
        None
    };
    let environment_id = environment_id.to_string();
    let task = tokio::spawn(async move {
        let _home = home;
        detect_with_provider(
            provider.as_ref(),
            &spec,
            &command,
            &environment_id,
            DetectTimeouts::default(),
        )
        .await
    });
    task.await.unwrap_or_else(|err| {
        Err(DetectError::Sandbox {
            step:   "the detection",
            reason: err.to_string(),
        })
    })
}

/// How the catalog agent starts, as settings naming it would: its command
/// and `env`, and its catalog id so its credential slots apply. Its model
/// and reasoning effort are not selected: a detection reads what the agent
/// offers as it opens.
fn agent_settings(agent: &AcpAgentDefinition) -> AcpAgentSettings {
    AcpAgentSettings {
        config: Some(Box::new(agent.catalog_entry().config)),
        catalog_id: Some(agent.id.as_str().into()),
        ..AcpAgentSettings::default()
    }
}

/// The sandbox a detection in `environment` runs in: its image and working
/// directory, and nothing of its `env`.
fn sandbox_spec(id: &str, environment: &EnvironmentSettings) -> Result<SandboxSpec, DetectError> {
    let unusable = |reason: &str| DetectError::Environment {
        id:     id.to_string(),
        reason: reason.to_string(),
    };
    let source = if environment.provider.is_local() {
        // A managed temporary directory on the server's host.
        return Ok(SandboxSpec::new(SandboxSource::HostDirectory).label(PURPOSE_LABEL, PURPOSE));
    } else if environment.provider == SandboxProviderKind::BOAT {
        return boat_spec(environment).map_err(|reason| unusable(&reason));
    } else if let Some(dockerfile) = &environment.image.dockerfile {
        match dockerfile {
            DockerfileSource::Inline(content) => SandboxSource::Dockerfile {
                content: content.clone(),
            },
            DockerfileSource::Path { .. } => {
                return Err(unusable(
                    "its Dockerfile is a path, which the server cannot read",
                ));
            }
        }
    } else if let Some(reference) = &environment.image.docker {
        SandboxSource::Image {
            reference: reference.clone(),
        }
    } else {
        return Err(unusable("it names no image"));
    };
    let mut spec = SandboxSpec::new(source).label(PURPOSE_LABEL, PURPOSE);
    if let Some(cwd) = &environment.cwd {
        spec = spec.working_directory(cwd.clone());
    }
    Ok(spec)
}

/// How long a Boat detection machine may live: an abandoned detection bills
/// for minutes, not Boat's default hour.
const BOAT_DETECTION_TTL: Duration = Duration::from_mins(5);

/// A Boat detection machine: the environment's snapshot or Boat's base, the
/// `small` size whatever the environment's, and a 5-minute auto-stop. It has
/// no checkout, so no bootstrap script runs; an adapter the script would
/// install is not there (`npx -y <package>` as the agent's command works).
fn boat_spec(environment: &EnvironmentSettings) -> Result<SandboxSpec, String> {
    let snapshot = environment
        .image
        .snapshot
        .as_deref()
        .unwrap_or(sandbox_driver_boat::BASE_SNAPSHOT);
    let id = SnapshotId::try_new(snapshot.to_owned())
        .map_err(|_| format!("its snapshot `{snapshot}` is not a snapshot id"))?;
    let mut timers = LifecycleTimers::default();
    timers.ttl = Some(BOAT_DETECTION_TTL);
    Ok(SandboxSpec::new(SandboxSource::Snapshot { id })
        .label(PURPOSE_LABEL, PURPOSE)
        .timers(timers)
        .provider_config(serde_json::json!({ "type": "small" })))
}

/// Create a sandbox from `spec`, detect what the agent offers in it, and
/// delete the sandbox: on success, on failure and on a timeout alike.
pub(crate) async fn detect_with_provider(
    provider: &dyn SandboxProvider,
    spec: &SandboxSpec,
    command: &AcpCommand,
    environment_id: &str,
    timeouts: DetectTimeouts,
) -> Result<AcpAgentOptions, DetectError> {
    let step = "creating the sandbox";
    let sandbox = match time::timeout(timeouts.sandbox, provider.create(spec, None)).await {
        Ok(Ok(sandbox)) => sandbox,
        Ok(Err(err)) => {
            return Err(DetectError::Sandbox {
                step,
                reason: error::collect_chain(&err).join(": "),
            });
        }
        // The driver's own create is abandoned; what it made, if anything,
        // carries the purpose label.
        Err(_) => {
            return Err(DetectError::Sandbox {
                step,
                reason: format!("not ready within {}s", timeouts.sandbox.as_secs()),
            });
        }
    };
    let sandbox_id = sandbox.id().clone();
    debug!(sandbox = %sandbox_id, environment = %environment_id, "Created the ACP agent detection sandbox");
    let working_directory = sandbox.working_directory().to_string();
    let transport = SandboxTransport::new(sandbox, working_directory);
    let result = read_options(&transport, command, environment_id, timeouts.handshake).await;
    if let Err(err) = provider.delete(&sandbox_id, None).await {
        let rendered_error = error::collect_chain(&err).join(": ");
        warn!(sandbox = %sandbox_id, error = %rendered_error, "Failed to delete the ACP agent detection sandbox");
    }
    result
}

/// Start the agent, open a session, read what it offers, and stop it.
async fn read_options(
    transport: &SandboxTransport,
    command: &AcpCommand,
    environment_id: &str,
    handshake: Duration,
) -> Result<AcpAgentOptions, DetectError> {
    let mut config = SessionConfig::new(Arc::new(RejectAll));
    config.handshake_timeout = handshake;
    // The session's own timeout bounds each answer; this one bounds both,
    // and dropping the start stops the agent.
    let started = time::timeout(handshake, AcpSession::start(transport, command, config)).await;
    let mut session = match started {
        Ok(Ok(session)) => session,
        Ok(Err(err)) => return Err(DetectError::agent(&err, handshake)),
        Err(_) => return Err(DetectError::agent(&AcpError::Timeout(handshake), handshake)),
    };
    let options = options_of(session.info(), environment_id);
    session.shutdown().await;
    Ok(options)
}

/// What a session offered as it opened, as the catalog stores it.
fn options_of(info: &AgentInfo, environment_id: &str) -> AcpAgentOptions {
    let value = |offered: &OptionValue| AcpAgentOptionValue {
        value:       offered.value.clone(),
        name:        offered.name.clone(),
        description: offered.description.clone(),
        group:       offered.group.clone(),
    };
    AcpAgentOptions {
        detected_at:              Utc::now(),
        environment_id:           environment_id.to_string(),
        protocol_version:         info.protocol_version.unwrap_or_default(),
        models:                   info.models.iter().map(value).collect(),
        current_model:            info.current_model.clone(),
        reasoning_efforts:        info.efforts.iter().map(value).collect(),
        current_reasoning_effort: info.current_effort.clone(),
        modes:                    info
            .modes
            .iter()
            .map(|mode| AcpAgentOptionValue {
                value:       mode.id.clone(),
                name:        mode.name.clone(),
                description: None,
                group:       None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use fabro_acp::test_support::ScriptedAcpAgent;
    use fabro_types::SandboxProviderKind;
    use fabro_types::settings::run::EnvironmentImageSettings;
    use sandbox_driver_host::HostProvider;

    use super::*;

    fn host_spec() -> SandboxSpec {
        sandbox_spec("local", &EnvironmentSettings {
            provider: SandboxProviderKind::LOCAL,
            ..environment(None, None)
        })
        .expect("a host spec")
    }

    fn environment(
        docker: Option<&str>,
        dockerfile: Option<DockerfileSource>,
    ) -> EnvironmentSettings {
        EnvironmentSettings {
            provider: SandboxProviderKind::DOCKER,
            cwd: Some("/work".to_string()),
            image: EnvironmentImageSettings {
                docker: docker.map(str::to_string),
                dockerfile,
                ..EnvironmentImageSettings::default()
            },
            ..EnvironmentSettings::default()
        }
    }

    fn timeouts() -> DetectTimeouts {
        DetectTimeouts {
            sandbox:   Duration::from_secs(20),
            handshake: Duration::from_secs(20),
        }
    }

    /// Whether the directory the agent ran in is still there.
    fn workspace_exists(agent: &ScriptedAcpAgent) -> bool {
        let cwd = agent.cwd().expect("the agent recorded where it ran");
        Path::new(&cwd).exists()
    }

    #[tokio::test]
    async fn options_are_read_from_the_agent_and_the_sandbox_is_removed() {
        let agent = ScriptedAcpAgent::new()
            .modes(&["default", "plan"], "default")
            .grouped_models(
                &[("Anthropic", &[("opus", "Opus 5"), ("sonnet", "Sonnet 5")])],
                "sonnet",
            )
            .efforts(&["low", "high"], "high")
            .env("SCRIPTED_MARKER", "from-the-agent");
        let options = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &agent.command(),
            "local",
            timeouts(),
        )
        .await
        .expect("the agent is detected");

        assert_eq!(options.environment_id, "local");
        assert_eq!(options.protocol_version, 1);
        assert_eq!(options.models.len(), 2);
        assert_eq!(options.models[0].value, "opus");
        assert_eq!(options.models[0].name, "Opus 5");
        assert_eq!(options.models[0].group.as_deref(), Some("Anthropic"));
        assert_eq!(options.current_model.as_deref(), Some("sonnet"));
        let efforts: Vec<&str> = options
            .reasoning_efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect();
        assert_eq!(efforts, ["low", "high"]);
        assert_eq!(options.current_reasoning_effort.as_deref(), Some("high"));
        let modes: Vec<&str> = options
            .modes
            .iter()
            .map(|mode| mode.value.as_str())
            .collect();
        assert_eq!(modes, ["default", "plan"]);

        // The agent's env reached its process; no prompt was sent; nothing
        // was selected; and the sandbox's workspace is gone.
        assert_eq!(agent.environment()["SCRIPTED_MARKER"], "from-the-agent");
        assert!(agent.prompts().is_empty());
        assert!(agent.requests("session/set_config_option").is_empty());
        assert!(!workspace_exists(&agent));
    }

    fn boat_environment(snapshot: Option<&str>) -> EnvironmentSettings {
        EnvironmentSettings {
            provider: SandboxProviderKind::BOAT,
            image: EnvironmentImageSettings {
                snapshot: snapshot.map(str::to_string),
                ..EnvironmentImageSettings::default()
            },
            ..EnvironmentSettings::default()
        }
    }

    #[test]
    fn a_boat_detection_is_a_small_machine_that_stops_within_minutes() {
        let spec = sandbox_spec("boat", &boat_environment(None)).expect("a Boat spec");
        assert!(matches!(
            &spec.source,
            SandboxSource::Snapshot { id } if id.as_str() == sandbox_driver_boat::BASE_SNAPSHOT
        ));
        assert_eq!(spec.provider_config["type"], "small");
        assert_eq!(spec.timers.ttl, Some(Duration::from_mins(5)));
        assert_eq!(
            spec.labels.get(PURPOSE_LABEL).map(String::as_str),
            Some(PURPOSE)
        );

        let spec = sandbox_spec("boat", &boat_environment(Some("team-snapshot"))).unwrap();
        assert!(matches!(
            &spec.source,
            SandboxSource::Snapshot { id } if id.as_str() == "team-snapshot"
        ));
    }

    #[tokio::test]
    async fn a_boat_detection_creates_one_bounded_machine_and_deletes_it() {
        let fake = sandbox_driver_boat::fake_boat::FakeBoat::start().await;
        let spec = sandbox_spec("boat", &boat_environment(None)).unwrap();
        // No agent program on the fake's machine: the detection fails at the
        // agent's start, after the machine was made, and still deletes it.
        let command = AcpCommand {
            program: "fabro-no-such-acp-agent".to_string(),
            ..AcpCommand::default()
        };
        let error = detect_with_provider(&fake.provider(), &spec, &command, "boat", timeouts())
            .await
            .expect_err("there is no agent to start");
        assert!(matches!(error, DetectError::Agent { .. }), "{error}");

        let created = fake.requests_to("POST", "/sandboxes");
        assert_eq!(created.len(), 1, "{created:?}");
        let body = &created[0].body;
        assert_eq!(body["type"], "small");
        assert_eq!(body["ttlSeconds"], 300);
        assert!(fake.sandbox_ids().is_empty(), "the machine was deleted");
    }

    #[tokio::test]
    async fn the_scripted_agent_is_detected_on_a_boat_machine() {
        let fake = sandbox_driver_boat::fake_boat::FakeBoat::start().await;
        let agent = ScriptedAcpAgent::new()
            .grouped_models(&[("Anthropic", &[("sonnet", "Sonnet 5")])], "sonnet")
            .efforts(&["low", "high"], "high");
        let spec = sandbox_spec("boat", &boat_environment(None)).unwrap();
        let options = detect_with_provider(
            &fake.provider(),
            &spec,
            &agent.command(),
            "boat",
            timeouts(),
        )
        .await
        .expect("the agent answers over the machine's SSH");
        assert_eq!(options.environment_id, "boat");
        assert_eq!(options.current_model.as_deref(), Some("sonnet"));
        assert_eq!(options.reasoning_efforts.len(), 2);
        assert!(fake.sandbox_ids().is_empty(), "the machine was deleted");
    }

    #[tokio::test]
    async fn an_agent_without_options_is_detected_with_none() {
        let agent = ScriptedAcpAgent::new();
        let options = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &agent.command(),
            "local",
            timeouts(),
        )
        .await
        .expect("the agent is detected");
        assert!(options.models.is_empty());
        assert!(options.reasoning_efforts.is_empty());
        assert!(options.modes.is_empty());
        assert_eq!(options.current_model, None);
    }

    #[tokio::test]
    async fn a_failure_names_its_step_and_the_sandbox_is_removed() {
        let refusing = ScriptedAcpAgent::new().refuse_session("login required");
        let error = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &refusing.command(),
            "local",
            timeouts(),
        )
        .await
        .expect_err("the agent refuses the session");
        assert_eq!(
            error.detail(),
            "the agent's `session/new` failed: the ACP agent refused `session/new`: login required"
        );
        assert!(!workspace_exists(&refusing));

        let missing = AcpCommand {
            program: "fabro-test-no-such-acp-agent".into(),
            ..AcpCommand::default()
        };
        let error = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &missing,
            "local",
            timeouts(),
        )
        .await
        .expect_err("no such program");
        assert!(
            matches!(&error, DetectError::Agent { step, .. } if step == "starting the agent"),
            "{error}"
        );
        assert!(
            error.detail().contains("fabro-test-no-such-acp-agent"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_agent_that_never_answers_times_out_and_the_sandbox_is_removed() {
        let silent = AcpCommand {
            program: "sleep".into(),
            args: vec!["30".into()],
            ..AcpCommand::default()
        };
        let started = time::Instant::now();
        let error = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &silent,
            "local",
            DetectTimeouts {
                sandbox:   Duration::from_secs(20),
                handshake: Duration::from_millis(400),
            },
        )
        .await
        .expect_err("no answer");
        assert_eq!(
            error.detail(),
            "the agent's handshake failed: no answer within 0s"
        );
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[tokio::test]
    async fn an_agent_that_exits_reports_the_end_of_its_stderr() {
        let broken = AcpCommand {
            program: "python3".into(),
            args: vec![
                "-c".into(),
                "import sys; sys.stderr.write('not logged in\\n'); sys.exit(3)".into(),
            ],
            ..AcpCommand::default()
        };
        let error = detect_with_provider(
            &HostProvider::new(),
            &host_spec(),
            &broken,
            "local",
            timeouts(),
        )
        .await
        .expect_err("the agent exits");
        assert_eq!(
            error.detail(),
            "starting the agent failed: failed to start the ACP agent `python3`: the ACP agent \
             exited before answering `initialize`: exit code 3; stderr: not logged in"
        );
    }

    #[test]
    fn an_environment_gives_its_image_and_working_directory_and_none_of_its_env() {
        let image = sandbox_spec("default", &environment(Some("ghcr.io/acme/agents:1"), None))
            .expect("an image");
        assert!(
            matches!(&image.source, SandboxSource::Image { reference } if reference == "ghcr.io/acme/agents:1")
        );
        assert_eq!(image.working_directory.as_deref(), Some("/work"));
        assert_eq!(image.labels[PURPOSE_LABEL], PURPOSE);
        assert!(image.env.is_empty());

        let dockerfile = sandbox_spec(
            "default",
            &environment(
                Some("ignored:1"),
                Some(DockerfileSource::Inline("FROM alpine".into())),
            ),
        )
        .expect("a Dockerfile");
        assert!(
            matches!(&dockerfile.source, SandboxSource::Dockerfile { content } if content == "FROM alpine")
        );

        let host = host_spec();
        assert!(matches!(host.source, SandboxSource::HostDirectory));
        assert_eq!(host.working_directory, None);

        for (settings, reason) in [
            (environment(None, None), "it names no image"),
            (
                environment(
                    None,
                    Some(DockerfileSource::Path {
                        path: "Dockerfile".into(),
                    }),
                ),
                "its Dockerfile is a path, which the server cannot read",
            ),
        ] {
            let error = sandbox_spec("default", &settings).expect_err("unusable");
            assert_eq!(
                error.detail(),
                format!("environment `default` cannot run the agent: {reason}")
            );
        }
    }
}
