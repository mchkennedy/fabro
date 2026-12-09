//! A one-shot text client for an Agent Client Protocol (ACP) agent.
//!
//! When a run's settings say `[run.agent] backend = "acp"`, Fabro's own
//! one-shot model calls (the run title, the pull request's title and body)
//! go to the run's ACP agent instead of a provider API. This client starts
//! the agent's stdio command on the host in an empty temporary directory,
//! speaks the protocol as Petri's ACP step does (`initialize`, `session/new`,
//! one `session/prompt`), and returns the text the agent streamed back.
//!
//! The session is tool-free by construction: the client advertises no file
//! system or terminal capabilities, rejects every `session/request_permission`
//! with the agent's rejecting option, and answers any other agent request
//! with "method not found". An agent may still run tools it never asks
//! about; it runs them in the empty directory. The process starts from a
//! cleared environment with only `PATH`, `HOME`, `TMPDIR`, `USER` and
//! `LANG` carried over, plus the `env` its config names, so it sees no Fabro
//! secret it was not given. The whole exchange is bounded by a timeout, and
//! the process is killed when the client is done with it, on every path.
//!
//! The wire protocol is JSON-RPC 2.0, one message per line.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use fabro_types::AgentBackend;
use fabro_types::settings::run::{AcpAgentSettings, RunAgentSettings};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time;

/// The protocol version this client speaks.
const PROTOCOL_VERSION: u64 = 1;

/// The ambient variables an agent keeps: what a command needs to start and
/// to find its own login state under `HOME`.
const ENV_ALLOWLIST: &[&str] = &["PATH", "HOME", "TMPDIR", "USER", "LANG"];

/// What failed in a one-shot ACP exchange.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// The settings name no runnable agent.
    #[error("invalid ACP agent: {0}")]
    InvalidAgent(String),
    /// The agent process could not be started.
    #[error("failed to start the ACP agent `{program}`")]
    Spawn {
        program: String,
        #[source]
        source:  std::io::Error,
    },
    /// Reading from or writing to the agent failed.
    #[error("ACP agent I/O failed")]
    Io(#[from] std::io::Error),
    /// The agent wrote a line that is not a JSON-RPC message.
    #[error("the ACP agent wrote a message that is not JSON")]
    Protocol(#[from] serde_json::Error),
    /// The agent closed its output before answering.
    #[error("the ACP agent exited before answering `{0}`")]
    Exited(&'static str),
    /// The agent answered a request with an error.
    #[error("the ACP agent refused `{method}`: {message}")]
    Refused {
        method:  &'static str,
        message: String,
    },
    /// The exchange did not finish in time.
    #[error("the ACP agent did not answer within {0:?}")]
    Timeout(Duration),
}

/// How an ACP agent is started: its program, arguments and the environment
/// its config adds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpCommand {
    pub program: String,
    pub args:    Vec<String>,
    pub env:     BTreeMap<String, String>,
}

impl AcpCommand {
    /// The run's own ACP agent: its `[run.agent.acp]`, when its settings say
    /// `backend = "acp"` and name one. `None` keeps the caller on the API: a
    /// run on ACP that names no agent here leaves each node to name its own.
    pub fn for_run(agent: &RunAgentSettings) -> Result<Option<Self>, AcpError> {
        if agent.backend != Some(AgentBackend::Acp) {
            return Ok(None);
        }
        agent.acp.as_ref().map(Self::from_settings).transpose()
    }

    /// The command an `[run.agent.acp]` table names: a shell-quoted
    /// `command` line, or a `config` with `command`, `args` and `env`.
    pub fn from_settings(settings: &AcpAgentSettings) -> Result<Self, AcpError> {
        match (&settings.command, &settings.config) {
            (Some(line), None) => {
                let words = shlex::split(line.trim()).ok_or_else(|| {
                    AcpError::InvalidAgent("`command` has unbalanced quotes".into())
                })?;
                let mut words = words.into_iter();
                let program = words
                    .next()
                    .ok_or_else(|| AcpError::InvalidAgent("`command` is empty".into()))?;
                Ok(Self {
                    program,
                    args: words.collect(),
                    env: BTreeMap::new(),
                })
            }
            (None, Some(config)) if !config.command.trim().is_empty() => Ok(Self {
                program: config.command.clone(),
                args:    config.args.clone(),
                env:     config.env.clone(),
            }),
            (None, Some(_)) => Err(AcpError::InvalidAgent("`config.command` is empty".into())),
            (Some(_), Some(_)) => Err(AcpError::InvalidAgent(
                "set either `command` or `config`, not both".into(),
            )),
            (None, None) => Err(AcpError::InvalidAgent(
                "set `command` or a `config` table".into(),
            )),
        }
    }
}

/// Send `prompt` to the agent as one turn of a fresh session and return the
/// text it answered with, within `timeout`.
pub async fn complete_text(
    command: &AcpCommand,
    prompt: &str,
    timeout: Duration,
) -> Result<String, AcpError> {
    let workspace = tempfile::tempdir()?;
    let mut agent = Agent::spawn(command, workspace.path())?;
    let result = time::timeout(timeout, agent.exchange(workspace.path(), prompt)).await;
    // Kill on every path: a finished turn, a failure and a timeout alike.
    agent.kill().await;
    result.map_err(|_| AcpError::Timeout(timeout))?
}

/// One running agent process.
struct Agent {
    child:   Child,
    stdin:   ChildStdin,
    stdout:  Lines<BufReader<ChildStdout>>,
    next_id: u64,
    text:    String,
}

impl Agent {
    fn spawn(command: &AcpCommand, workspace: &Path) -> Result<Self, AcpError> {
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .current_dir(workspace)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ENV_ALLOWLIST {
            if let Some(value) = ambient(key) {
                process.env(key, value);
            }
        }
        process.envs(&command.env);
        let mut child = process.spawn().map_err(|source| AcpError::Spawn {
            program: command.program.clone(),
            source,
        })?;
        let stdin = child.stdin.take().ok_or(AcpError::Exited("initialize"))?;
        let stdout = child.stdout.take().ok_or(AcpError::Exited("initialize"))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            next_id: 0,
            text: String::new(),
        })
    }

    async fn exchange(&mut self, workspace: &Path, prompt: &str) -> Result<String, AcpError> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
            }),
        )
        .await?;
        let session = self
            .request(
                "session/new",
                json!({
                    "cwd": workspace,
                    "mcpServers": [],
                }),
            )
            .await?;
        let session_id = session
            .get("sessionId")
            .cloned()
            .ok_or_else(|| AcpError::Refused {
                method:  "session/new",
                message: "the answer names no sessionId".into(),
            })?;
        self.text.clear();
        self.request(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt }],
            }),
        )
        .await?;
        Ok(std::mem::take(&mut self.text))
    }

    /// Send one request and serve the agent until it answers it.
    async fn request(&mut self, method: &'static str, params: Value) -> Result<Value, AcpError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let line = self
                .stdout
                .next_line()
                .await?
                .ok_or(AcpError::Exited(method))?;
            if line.trim().is_empty() {
                continue;
            }
            let message: Value = serde_json::from_str(&line)?;
            match message.get("method").and_then(Value::as_str) {
                Some(incoming) => self.serve(incoming, &message).await?,
                None if message.get("id").and_then(Value::as_u64) == Some(id) => {
                    if let Some(error) = message.get("error") {
                        return Err(AcpError::Refused {
                            method,
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("no message")
                                .to_string(),
                        });
                    }
                    return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                }
                // An answer to no request of ours: ignored.
                None => {}
            }
        }
    }

    /// Serve one message the agent sent: collect its message text, reject
    /// its permission requests, refuse any other request.
    async fn serve(&mut self, method: &str, message: &Value) -> Result<(), AcpError> {
        let id = message.get("id").cloned();
        match (method, id) {
            ("session/update", _) => {
                let update = &message["params"]["update"];
                if update["sessionUpdate"] == "agent_message_chunk" {
                    if let Some(text) = update["content"]["text"].as_str() {
                        self.text.push_str(text);
                    }
                }
                Ok(())
            }
            ("session/request_permission", Some(id)) => {
                let reject = message["params"]["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|option| {
                        option["kind"]
                            .as_str()
                            .is_some_and(|kind| kind.starts_with("reject"))
                    })
                    .and_then(|option| option.get("optionId").cloned());
                let outcome = match reject {
                    Some(option) => json!({ "outcome": "selected", "optionId": option }),
                    None => json!({ "outcome": "cancelled" }),
                };
                self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }))
                    .await
            }
            (_, Some(id)) => {
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "method not found" },
                }))
                .await
            }
            (_, None) => Ok(()),
        }
    }

    async fn send(&mut self, message: &Value) -> Result<(), AcpError> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn kill(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the agent's environment is an explicit allowlist copied from the process env"
)]
fn ambient(key: &str) -> Option<OsString> {
    std::env::var_os(key)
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
    use std::time::{Duration, Instant};

    use fabro_types::settings::run::{AcpAgentSettings, AcpStdioConfig};
    use serde_json::json;

    use super::*;
    use crate::test_support::ScriptedAcpAgent;

    #[test]
    fn a_command_line_and_a_config_name_the_same_agent() {
        let line = AcpCommand::from_settings(&AcpAgentSettings {
            command: Some("agent --acp 'two words'".into()),
            config:  None,
        })
        .expect("a command line");
        assert_eq!(line.program, "agent");
        assert_eq!(line.args, ["--acp", "two words"]);
        let config = AcpCommand::from_settings(&AcpAgentSettings {
            command: None,
            config:  Some(AcpStdioConfig {
                command: "agent".into(),
                args:    vec!["--acp".into()],
                env:     BTreeMap::from([("MODE".into(), "ci".into())]),
            }),
        })
        .expect("a config");
        assert_eq!(config.args, ["--acp"]);
        assert_eq!(config.env["MODE"], "ci");
        for bad in [
            AcpAgentSettings::default(),
            AcpAgentSettings {
                command: Some("'unbalanced".into()),
                config:  None,
            },
            AcpAgentSettings {
                command: Some("a".into()),
                config:  Some(AcpStdioConfig::default()),
            },
        ] {
            assert!(matches!(
                AcpCommand::from_settings(&bad),
                Err(AcpError::InvalidAgent(_))
            ));
        }
    }

    #[test]
    fn only_a_run_on_acp_with_an_agent_has_its_own_acp_command() {
        let agent = AcpAgentSettings {
            command: Some("agent --acp".into()),
            config:  None,
        };
        let on_acp = RunAgentSettings {
            backend: Some(AgentBackend::Acp),
            acp: Some(agent.clone()),
            ..RunAgentSettings::default()
        };
        assert_eq!(
            AcpCommand::for_run(&on_acp).unwrap().unwrap().program,
            "agent"
        );

        let on_api = RunAgentSettings {
            backend: Some(AgentBackend::Api),
            acp: Some(agent),
            ..RunAgentSettings::default()
        };
        assert_eq!(AcpCommand::for_run(&on_api).unwrap(), None);
        let unset = RunAgentSettings::default();
        assert_eq!(AcpCommand::for_run(&unset).unwrap(), None);
        let nameless = RunAgentSettings {
            backend: Some(AgentBackend::Acp),
            ..RunAgentSettings::default()
        };
        assert_eq!(AcpCommand::for_run(&nameless).unwrap(), None);
    }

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
            .ask_permission();
        let text = complete_text(&agent.command(), "Name this run.", Duration::from_secs(20))
            .await
            .expect("the agent answers");
        assert_eq!(text, "A short title");
        assert_eq!(agent.prompts(), ["Name this run."]);
        let answer = agent
            .permission_answer()
            .expect("the agent recorded the answer");
        assert_eq!(answer["outcome"]["optionId"], "reject", "{answer}");
        // The agent starts from a cleared environment: the test runner's own
        // variables do not reach it, the config's `env` does.
        let environment = agent.environment();
        assert_eq!(
            environment.get("SCRIPTED_REPLY").map(String::as_str),
            Some("A short title")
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
    async fn an_agent_that_never_answers_times_out() {
        let agent = ScriptedAcpAgent::new().hang();
        let started = Instant::now();
        let error = complete_text(
            &agent.command(),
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
        let error = complete_text(&agent.command(), "Name this run.", Duration::from_secs(20))
            .await
            .expect_err("refused");
        assert!(
            matches!(&error, AcpError::Refused { method: "session/new", message } if message == "login required"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_missing_program_is_a_spawn_error_with_its_cause() {
        let command = AcpCommand {
            program: "fabro-no-such-acp-agent".into(),
            args:    Vec::new(),
            env:     BTreeMap::new(),
        };
        let error = complete_text(&command, "x", Duration::from_secs(5))
            .await
            .expect_err("no such program");
        assert!(matches!(error, AcpError::Spawn { .. }), "{error}");
        assert!(
            std::error::Error::source(&error).is_some(),
            "the io cause is kept"
        );
    }
}
