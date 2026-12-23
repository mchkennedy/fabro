//! One-shot text from an ACP agent: the run title and pull request text
//! when a run's settings say `[run.agent] backend = "acp"`.
//!
//! The agent starts on the host in an empty temporary directory from a
//! cleared environment ([`HostEnvironment::Allowlist`]) plus the `env` its
//! config names and the user's credentials, so it sees no Fabro secret it
//! was not given. Unless it is meant to use the host's own sign-in, its
//! `HOME` is another empty directory
//! ([`HostEnvironment::AllowlistEmptyHome`]). The session is
//! tool-free by construction: no file system or terminal capability is
//! advertised and every permission request is rejected ([`RejectAll`]). An
//! agent may still run tools it never asks about; it runs them in the empty
//! directory. The whole exchange is bounded by a timeout, and the process is
//! stopped on every path.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time;

use crate::error::AcpError;
use crate::launch::AcpLaunch;
use crate::session::{AcpEvent, AcpSession, RejectAll, SessionConfig};
use crate::transport::{HostEnvironment, HostTransport};

/// What one turn of an agent came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The text the agent answered with.
    pub text:  String,
    /// The model the session was on, when the agent says.
    pub model: Option<String>,
}

/// Send `prompt` to the agent `launch` starts as one turn of a fresh session
/// and return the text it answered with, within `timeout`. The session is
/// first put on the model and reasoning effort its command names; one the
/// agent does not offer or will not take is a warning, and the turn runs on
/// the agent's own. The launch's sensitive values (the user's credentials)
/// are masked in the answer.
pub async fn complete_text(
    launch: &AcpLaunch,
    prompt: &str,
    timeout: Duration,
) -> Result<Completion, AcpError> {
    let command = &launch.command;
    let workspace = tempfile::tempdir()?;
    // An agent meant to use the host's own sign-in keeps the real `HOME`;
    // any other gets an empty one, so it runs on the user's credentials in
    // its `env` and never on the server account's.
    let home = tempfile::tempdir()?;
    let environment = if launch.host_sign_in {
        HostEnvironment::Allowlist
    } else {
        HostEnvironment::AllowlistEmptyHome(home.path().to_path_buf())
    };
    let transport = HostTransport::new(workspace.path(), environment);
    let mut config = SessionConfig::new(Arc::new(RejectAll));
    config.handshake_timeout = timeout;
    config.sensitive.clone_from(&launch.sensitive);
    let exchange = async {
        let mut session = AcpSession::start(&transport, command, config).await?;
        for note in session
            .apply_defaults(
                command.model.as_deref(),
                command.reasoning_effort.as_deref(),
            )
            .await
        {
            tracing::warn!(agent = %command.program, note = %note, "ACP agent default not applied");
        }
        let model = session.info().current_model.clone();
        let result = async {
            let mut turn = session.prompt(prompt).await?;
            let mut text = String::new();
            while let Some(event) = turn.next().await? {
                if let AcpEvent::TextDelta { text: delta } = event {
                    text.push_str(&delta);
                }
            }
            Ok(Completion { text, model })
        }
        .await;
        // Stopped on every path: a finished turn and a failure alike.
        session.shutdown().await;
        result
    };
    // A timeout drops the exchange, and the session's drop stops the agent.
    time::timeout(timeout, exchange)
        .await
        .map_err(|_| AcpError::Timeout(timeout))?
}

/// The last JSON object in `text`: an agent may wrap its answer in prose or
/// a code fence, so the object is found rather than parsed whole.
#[must_use]
pub fn last_json_object(text: &str) -> Option<serde_json::Map<String, Value>> {
    let bytes = text.as_bytes();
    let mut end = text.len();
    while let Some(close) = text[..end].rfind('}') {
        let mut start = close;
        while let Some(open) = text[..start].rfind('{') {
            if let Ok(Value::Object(object)) = serde_json::from_slice(&bytes[open..=close]) {
                return Some(object);
            }
            start = open;
        }
        end = close;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::*;
    use crate::command::AcpCommand;
    use crate::test_support::{self, ScriptedAcpAgent};
    use crate::transport::ENV_ALLOWLIST;

    #[test]
    fn the_last_json_object_is_found_inside_prose_and_fences() {
        let text = "Here you go:\n```json\n{\"title\": \"A {braced} title\"}\n```\nDone.";
        assert_eq!(
            last_json_object(text).map(Value::Object),
            Some(json!({ "title": "A {braced} title" }))
        );
        let nested = "{\"outer\": {\"inner\": 1}} trailing";
        assert_eq!(
            last_json_object(nested).map(Value::Object),
            Some(json!({ "outer": { "inner": 1 } }))
        );
        assert_eq!(last_json_object("no object here"), None);
    }

    #[tokio::test]
    async fn one_turn_returns_the_agents_text_and_rejects_its_permission_request() {
        let agent = ScriptedAcpAgent::new()
            .reply("A short title")
            .ask_permission()
            .env("SCRIPTED_MARKER", "from-config");
        let completion = complete_text(&agent.launch(), "Name this run.", Duration::from_secs(20))
            .await
            .expect("the agent answers");
        assert_eq!(completion.text, "A short title");
        assert_eq!(completion.model, None);
        assert_eq!(agent.prompts(), ["Name this run."]);
        let answer = agent
            .permission_answers()
            .pop()
            .expect("the agent recorded the answer");
        assert_eq!(answer["outcome"]["optionId"], "reject", "{answer}");
        // The agent starts from a cleared environment: the test runner's own
        // variables do not reach it, the config's `env` does.
        let environment = agent.environment();
        assert_eq!(
            environment.get("SCRIPTED_MARKER").map(String::as_str),
            Some("from-config")
        );
        for key in environment.keys() {
            assert!(
                ENV_ALLOWLIST.contains(&key.as_str())
                    || key.starts_with("SCRIPTED_")
                    || ["LC_CTYPE", "__CF_USER_TEXT_ENCODING"].contains(&key.as_str()),
                "`{key}` leaked into the agent's environment"
            );
        }
        assert!(agent.ran_in_an_empty_directory());
    }

    #[tokio::test]
    async fn the_commands_model_and_effort_are_selected_and_one_not_offered_is_skipped() {
        let agent = ScriptedAcpAgent::new()
            .models(&[("sonnet", "Sonnet"), ("opus", "Opus")], "sonnet")
            .efforts(&["low", "high"], "low")
            .reply("A short title");
        let mut command = agent.command();
        command.model = Some("opus".into());
        command.reasoning_effort = Some("extreme".into());
        let completion = complete_text(
            &test_support::launch_of(command),
            "Name this run.",
            Duration::from_secs(20),
        )
        .await
        .expect("an effort the agent does not offer does not fail the turn");
        assert_eq!(completion.text, "A short title");
        assert_eq!(completion.model.as_deref(), Some("opus"));
        assert_eq!(agent.requests("session/set_config_option"), [json!({
            "sessionId": "sess-1", "configId": "model", "value": "opus",
        })]);
    }

    #[tokio::test]
    async fn an_agent_that_never_answers_times_out() {
        let agent = ScriptedAcpAgent::new().hang();
        let started = Instant::now();
        let error = complete_text(
            &agent.launch(),
            "Name this run.",
            Duration::from_millis(500),
        )
        .await
        .expect_err("no answer");
        assert!(matches!(error, AcpError::Timeout(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn an_agent_that_refuses_the_session_is_an_error() {
        let agent = ScriptedAcpAgent::new().refuse_session("login required");
        let error = complete_text(&agent.launch(), "Name this run.", Duration::from_secs(20))
            .await
            .expect_err("refused");
        assert!(
            matches!(&error, AcpError::Refused { method, message, .. } if method == "session/new" && message == "login required"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_missing_program_is_a_spawn_error_with_its_cause() {
        let command = AcpCommand {
            program: "fabro-no-such-acp-agent".into(),
            ..AcpCommand::default()
        };
        let error = complete_text(
            &test_support::launch_of(command),
            "x",
            Duration::from_secs(5),
        )
        .await
        .expect_err("no such program");
        assert!(matches!(error, AcpError::Spawn { .. }), "{error}");
        assert!(
            std::error::Error::source(&error).is_some(),
            "the io cause is kept"
        );
    }

    #[tokio::test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test compares the agent's HOME with this process's own"
    )]
    async fn a_launch_on_a_users_credentials_gets_an_empty_home() {
        let agent = ScriptedAcpAgent::new().reply("A short title");
        let mut launch = agent.launch();
        launch.host_sign_in = false;
        launch
            .command
            .env
            .insert("SCRIPTED_TOKEN".into(), "user-token".into());
        launch.sensitive = vec!["user-token".into()];
        complete_text(&launch, "Name this run.", Duration::from_secs(20))
            .await
            .expect("the agent answers");
        let environment = agent.environment();
        let home = std::path::PathBuf::from(&environment["HOME"]);
        assert_ne!(
            Some(home.as_os_str()),
            std::env::var_os("HOME").as_deref(),
            "not the server account's HOME"
        );
        assert_eq!(environment["SCRIPTED_TOKEN"], "user-token");

        complete_text(&agent.launch(), "Name this run.", Duration::from_secs(20))
            .await
            .expect("the agent answers");
        assert_eq!(
            agent
                .environment()
                .get("HOME")
                .map(std::ffi::OsString::from),
            std::env::var_os("HOME"),
            "the host's own sign-in keeps the real HOME"
        );
    }
}
