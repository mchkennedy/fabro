//! A scripted ACP agent for tests of this crate and its callers: a small
//! Python program (`python3` must be on `PATH`) that speaks the protocol over
//! stdio, follows a script of turns, and records what it saw in files under
//! its own temporary directory. No real agent binary is used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fabro_types::settings::run::{AcpAgentSettings, AcpStdioConfig};
use serde_json::{Value, json};

use crate::command::AcpCommand;
use crate::launch::AcpLaunch;

const SCRIPTED_ACP_AGENT: &str = include_str!("scripted_agent.py");

/// One step of a scripted turn.
#[derive(Clone, Debug)]
pub enum Step {
    /// Stream a piece of the answer.
    Chunk(String),
    /// Stream a piece of reasoning.
    Thought(String),
    /// Send a plan.
    Plan(Value),
    /// Run a tool call of `kind` to `status` (`completed` or `failed`).
    Tool {
        id:     String,
        title:  String,
        kind:   String,
        input:  Value,
        output: String,
        status: String,
    },
    /// Ask permission for a tool call of `kind` and record the answer.
    Ask {
        id:    String,
        title: String,
        kind:  String,
    },
    /// Send the client a request for `method` and record its answer.
    Call(String),
    /// Replace the session's config options with this list and tell the
    /// client so (`config_option_update`).
    ConfigUpdate(Value),
    /// Write a file, relative to the agent's working directory, without
    /// asking.
    Write(String),
    /// Wait this many seconds.
    Sleep(f64),
    /// Wait for `session/cancel`, then end the turn `cancelled`.
    WaitCancel,
    /// Leak the MCP servers `session/new` offered, their tokens included:
    /// as answer chunks five characters at a time, as a `read` tool call's
    /// title, input and output, and on stderr.
    EchoServers,
    /// Exit with this code mid-turn, writing a line to stderr first.
    Crash(i32),
    /// Never answer.
    Hang,
    /// End the turn with this stop reason.
    Stop(String),
    /// Report this usage on the prompt response.
    Usage(Value),
    /// Act as an MCP client of the server named `server` that `session/new`
    /// offered: send `method` with `params` to it (over HTTP, or by starting
    /// a stdio one and initializing it first) and record the answer
    /// ([`ScriptedAcpAgent::mcp_results`]). With `ask`, first ask
    /// permission for the call as `mcp__<server>__<tool>` with that kind, and
    /// record `rejected` instead when the client says no.
    Mcp {
        server: String,
        method: String,
        params: Value,
        ask:    Option<String>,
    },
}

impl Step {
    #[must_use]
    pub fn chunk(text: &str) -> Self {
        Self::Chunk(text.to_string())
    }

    /// A completed tool call of `kind`.
    #[must_use]
    pub fn tool(id: &str, kind: &str, output: &str) -> Self {
        Self::Tool {
            id:     id.to_string(),
            title:  format!("{kind} tool"),
            kind:   kind.to_string(),
            input:  json!({ "id": id }),
            output: output.to_string(),
            status: "completed".to_string(),
        }
    }

    /// A permission request for a tool call of `kind`.
    #[must_use]
    pub fn ask(id: &str, kind: &str) -> Self {
        Self::Ask {
            id:    id.to_string(),
            title: format!("{kind} something"),
            kind:  kind.to_string(),
        }
    }

    /// List the tools of the offered MCP server `server`.
    #[must_use]
    pub fn mcp_list(server: &str) -> Self {
        Self::Mcp {
            server: server.to_string(),
            method: "tools/list".to_string(),
            params: json!({}),
            ask:    None,
        }
    }

    /// Call `tool` on the offered MCP server `server`, asking permission
    /// first with the kind `other`, as an agent asks about an MCP tool.
    #[must_use]
    pub fn mcp_call(server: &str, tool: &str, arguments: &Value) -> Self {
        Self::Mcp {
            server: server.to_string(),
            method: "tools/call".to_string(),
            params: json!({ "name": tool, "arguments": arguments }),
            ask:    Some("other".to_string()),
        }
    }

    fn to_wire(&self) -> Value {
        match self {
            Self::Chunk(text) => json!({ "chunk": text }),
            Self::Thought(text) => json!({ "thought": text }),
            Self::Plan(entries) => json!({ "plan": entries }),
            Self::Tool {
                id,
                title,
                kind,
                input,
                output,
                status,
            } => json!({ "tool": {
                "id": id, "title": title, "kind": kind, "input": input,
                "output": output, "status": status,
            } }),
            Self::Ask { id, title, kind } => {
                json!({ "ask": { "id": id, "title": title, "kind": kind } })
            }
            Self::Call(method) => json!({ "call": method }),
            Self::ConfigUpdate(options) => json!({ "config_update": options }),
            Self::Write(path) => json!({ "write": path }),
            Self::Sleep(seconds) => json!({ "sleep": seconds }),
            Self::WaitCancel => json!({ "wait_cancel": true }),
            Self::EchoServers => json!({ "echo_servers": true }),
            Self::Crash(code) => json!({ "crash": code }),
            Self::Hang => json!({ "hang": true }),
            Self::Stop(reason) => json!({ "stop": reason }),
            Self::Usage(usage) => json!({ "usage": usage }),
            Self::Mcp {
                server,
                method,
                params,
                ask,
            } => json!({ "mcp": {
                "server": server, "method": method, "params": params, "ask": ask,
            } }),
        }
    }
}

/// A scripted ACP agent. Build it, then start it through
/// [`ScriptedAcpAgent::command`] or [`ScriptedAcpAgent::settings`]; the
/// script is written when either is called.
pub struct ScriptedAcpAgent {
    dir:           tempfile::TempDir,
    turns:         Vec<Vec<Step>>,
    reply:         Option<String>,
    ask:           bool,
    refuse:        Option<String>,
    load_session:  bool,
    auth_required: Option<String>,
    modes:         Option<Value>,
    config:        Vec<Value>,
    efforts_by:    BTreeMap<String, Vec<String>>,
    legacy_models: Option<Value>,
    fail_set:      Vec<String>,
    mcp:           (bool, bool),
    env:           BTreeMap<String, String>,
}

/// A select option's values as the protocol spells them: `(value, name)`.
fn option_values(values: &[(&str, &str)]) -> Vec<Value> {
    values
        .iter()
        .map(|(value, name)| json!({ "value": value, "name": name }))
        .collect()
}

impl Default for ScriptedAcpAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptedAcpAgent {
    /// An agent that answers every prompt with `ok`.
    #[must_use]
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temp dir for the scripted agent");
        Self {
            dir,
            turns: Vec::new(),
            reply: None,
            ask: false,
            refuse: None,
            load_session: false,
            auth_required: None,
            modes: None,
            config: Vec::new(),
            efforts_by: BTreeMap::new(),
            legacy_models: None,
            fail_set: Vec::new(),
            mcp: (false, false),
            env: BTreeMap::new(),
        }
    }

    /// Answer every prompt with `text`, streamed in two chunks.
    #[must_use]
    pub fn reply(mut self, text: &str) -> Self {
        self.reply = Some(text.to_string());
        self
    }

    /// Ask permission for an edit before answering, and record the answer.
    #[must_use]
    pub fn ask_permission(mut self) -> Self {
        self.ask = true;
        self
    }

    /// Never answer a prompt.
    #[must_use]
    pub fn hang(mut self) -> Self {
        self.turns = vec![vec![Step::Hang]];
        self
    }

    /// Refuse `session/new` and `session/load` with `message`.
    #[must_use]
    pub fn refuse_session(mut self, message: &str) -> Self {
        self.refuse = Some(message.to_string());
        self
    }

    /// Add a scripted turn. The N-th prompt the agent ever receives plays
    /// turn N; prompts past the last turn replay the last.
    #[must_use]
    pub fn turn(mut self, steps: Vec<Step>) -> Self {
        self.turns.push(steps);
        self
    }

    /// Advertise `loadSession` and serve `session/load` of sessions any
    /// earlier process of this agent opened.
    #[must_use]
    pub fn load_session(mut self) -> Self {
        self.load_session = true;
        self
    }

    /// Answer `session/new` with `auth_required` until the client
    /// authenticates with `method`, which `initialize` advertises as an API
    /// key method.
    #[must_use]
    pub fn auth_required(mut self, method: &str) -> Self {
        self.auth_required = Some(method.to_string());
        self
    }

    /// Offer these session modes, `current` selected.
    #[must_use]
    pub fn modes(mut self, ids: &[&str], current: &str) -> Self {
        self.modes = Some(json!({
            "currentModeId": current,
            "availableModes": ids.iter().map(|id| json!({ "id": id, "name": id })).collect::<Vec<_>>(),
        }));
        self
    }

    /// Offer these models, each `(value, name)`, as the config option
    /// `model` (category `model`), `current` selected.
    #[must_use]
    pub fn models(self, models: &[(&str, &str)], current: &str) -> Self {
        self.config_option(json!({
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": current, "options": option_values(models),
        }))
    }

    /// Offer models in groups, each `(group label, [(value, name)])`, as the
    /// config option `model`, `current` selected.
    #[must_use]
    pub fn grouped_models(self, groups: &[(&str, &[(&str, &str)])], current: &str) -> Self {
        let groups: Vec<Value> = groups
            .iter()
            .map(|(label, models)| {
                json!({
                    "group": label.to_lowercase(), "name": label,
                    "options": option_values(models),
                })
            })
            .collect();
        self.config_option(json!({
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": current, "options": groups,
        }))
    }

    /// Offer these reasoning efforts as the config option `effort`
    /// (category `thought_level`), `current` selected.
    #[must_use]
    pub fn efforts(self, efforts: &[&str], current: &str) -> Self {
        let efforts: Vec<(&str, &str)> = efforts.iter().map(|effort| (*effort, *effort)).collect();
        self.config_option(json!({
            "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
            "currentValue": current, "options": option_values(&efforts),
        }))
    }

    /// Once `model` is selected, offer these reasoning efforts instead.
    #[must_use]
    pub fn efforts_for_model(mut self, model: &str, efforts: &[&str]) -> Self {
        self.efforts_by.insert(
            model.to_string(),
            efforts.iter().map(ToString::to_string).collect(),
        );
        self
    }

    /// Offer this config option, as the protocol spells it.
    #[must_use]
    pub fn config_option(mut self, option: Value) -> Self {
        self.config.push(option);
        self
    }

    /// Offer these models, each `(id, name)`, the way agents did before
    /// config options: `models` on the session, set with
    /// `session/set_model`.
    #[must_use]
    pub fn legacy_models(mut self, models: &[(&str, &str)], current: &str) -> Self {
        self.legacy_models = Some(json!({
            "currentModelId": current,
            "availableModels": models
                .iter()
                .map(|(id, name)| json!({ "modelId": id, "name": name, "description": format!("The {name} model") }))
                .collect::<Vec<_>>(),
        }));
        self
    }

    /// Refuse to set the config option `id`, or, for `session/set_model`,
    /// the older model call.
    #[must_use]
    pub fn fail_setting(mut self, id: &str) -> Self {
        self.fail_set.push(id.to_string());
        self
    }

    /// Advertise MCP over HTTP and SSE.
    #[must_use]
    pub fn mcp_capabilities(mut self, http: bool, sse: bool) -> Self {
        self.mcp = (http, sse);
        self
    }

    /// Start the agent with this variable in its config's `env`.
    #[must_use]
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.insert(key.to_string(), value.to_string());
        self
    }

    fn script(&self) -> Value {
        let mut turns = self.turns.clone();
        if turns.is_empty() {
            let reply = self.reply.clone().unwrap_or_else(|| "ok".to_string());
            let (first, second) = reply.split_at(reply.len() / 2);
            let mut steps = Vec::new();
            if self.ask {
                steps.push(Step::ask("call-1", "edit"));
            }
            steps.push(Step::chunk(first));
            steps.push(Step::chunk(second));
            turns.push(steps);
        }
        let turns: Vec<Vec<Value>> = turns
            .iter()
            .map(|steps| steps.iter().map(Step::to_wire).collect())
            .collect();
        let auth_methods = self.auth_required.as_ref().map_or_else(Vec::new, |method| {
            vec![json!({ "id": method, "name": "API key", "_meta": { "api-key": {} } })]
        });
        json!({
            "turns": turns,
            "refuse_session": self.refuse,
            "load_session": self.load_session,
            "auth_required": self.auth_required.is_some(),
            "auth_methods": auth_methods,
            "modes": self.modes,
            "config_options": (!self.config.is_empty()).then_some(&self.config),
            "efforts_by_model": self.efforts_by,
            "legacy_models": self.legacy_models,
            "fail_set": self.fail_set,
            "mcp": { "http": self.mcp.0, "sse": self.mcp.1 },
        })
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test setup writes the scripted agent before any runtime runs it"
    )]
    fn write_files(&self) {
        std::fs::write(self.dir.path().join("agent.py"), SCRIPTED_ACP_AGENT)
            .expect("the scripted agent is writable");
        std::fs::write(
            self.dir.path().join("script.json"),
            serde_json::to_vec(&self.script()).expect("a script"),
        )
        .expect("the script is writable");
    }

    /// The directory the agent records into.
    #[must_use]
    pub fn record_dir(&self) -> &Path {
        self.dir.path()
    }

    /// The settings that start this agent: its script in a `config`.
    #[must_use]
    pub fn settings(&self) -> AcpAgentSettings {
        self.write_files();
        AcpAgentSettings {
            config: Some(Box::new(AcpStdioConfig {
                command: "python3".into(),
                args:    vec![
                    self.dir.path().join("agent.py").display().to_string(),
                    self.dir.path().display().to_string(),
                ],
                env:     self.env.clone(),
            })),
            ..AcpAgentSettings::default()
        }
    }

    /// [`Self::command`] as a launch with no user credentials, on the host's
    /// own sign-in.
    #[must_use]
    pub fn launch(&self) -> AcpLaunch {
        launch_of(self.command())
    }

    /// [`Self::settings`] as the command the client starts.
    #[must_use]
    pub fn command(&self) -> AcpCommand {
        AcpCommand::from_settings(&self.settings()).expect("a valid scripted agent")
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test assertions read the scripted agent's small log files"
    )]
    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        self.read(name)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("a recorded line"))
            .collect()
    }

    /// Every prompt the agent received, in order, across its processes.
    #[must_use]
    pub fn prompts(&self) -> Vec<String> {
        self.lines("prompts.jsonl")
            .into_iter()
            .map(|value| value.as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// The client's answers to the agent's permission requests, in order.
    #[must_use]
    pub fn permission_answers(&self) -> Vec<Value> {
        self.lines("permissions.jsonl")
    }

    /// The client's answer to the agent's last permission request.
    #[must_use]
    pub fn permission_answer(&self) -> Option<Value> {
        self.permission_answers().pop()
    }

    /// The client's answers to the agent's own requests ([`Step::Call`]).
    #[must_use]
    pub fn call_answers(&self) -> Vec<Value> {
        self.lines("calls.jsonl")
    }

    /// What each [`Step::Mcp`] got back, in order: `{ server, transport,
    /// response }` with the server's JSON-RPC answer (or `status` for an HTTP
    /// failure), `{ server, rejected: true }`, or `{ server, error }` when
    /// the server was not offered.
    #[must_use]
    pub fn mcp_results(&self) -> Vec<Value> {
        self.lines("mcp.jsonl")
    }

    /// The params of every client message with `method`, in order.
    #[must_use]
    pub fn requests(&self, method: &str) -> Vec<Value> {
        self.lines("messages.jsonl")
            .into_iter()
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    }

    /// The environment the agent's last process started with.
    #[must_use]
    pub fn environment(&self) -> BTreeMap<String, String> {
        self.read("env.json")
            .map(|text| serde_json::from_str(&text).expect("a recorded environment"))
            .unwrap_or_default()
    }

    /// The working directory the agent's last process started in.
    #[must_use]
    pub fn cwd(&self) -> Option<PathBuf> {
        let text = self.read("cwd.json")?;
        let cwd: Value = serde_json::from_str(&text).expect("a recorded directory");
        cwd["cwd"].as_str().map(PathBuf::from)
    }

    /// The pid of the agent's last process.
    #[must_use]
    pub fn pid(&self) -> Option<i32> {
        self.read("pid")?.trim().parse().ok()
    }

    /// Whether the agent's working directory was empty when it started, and
    /// not the agent's own directory.
    #[must_use]
    pub fn ran_in_an_empty_directory(&self) -> bool {
        let Some(text) = self.read("cwd.json") else {
            return false;
        };
        let cwd: Value = serde_json::from_str(&text).expect("a recorded directory");
        cwd["entries"].as_array().is_some_and(Vec::is_empty)
            && cwd["cwd"].as_str() != self.dir.path().to_str()
    }
}

/// `command` as a launch with no user credentials, on the host's own
/// sign-in: what a test that builds its own command starts.
#[must_use]
pub fn launch_of(command: AcpCommand) -> AcpLaunch {
    AcpLaunch {
        command,
        sensitive: Vec::new(),
        account: None,
        host_sign_in: true,
    }
}
