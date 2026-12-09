//! Test doubles for crates that drive the LLM client.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use fabro_auth::test_support::env_credential_source;
use fabro_config::LlmLayer;
use fabro_types::settings::run::{AcpAgentSettings, AcpStdioConfig};
use futures::stream;
use lithos_llm::adapter::{ProviderAdapter, ResolvedCall};
use lithos_llm::catalog::{AdapterId, Catalog, ModelId, ProviderId};
use lithos_llm::client::Client;
use lithos_llm::middleware::RetryPolicy;
use lithos_llm::types::{
    ContentBlockId, ContentBlockKind, ContentPart, Error, FinishReason, Response, ResponseStream,
    StreamEvent, TokenCounts, ToolCallKind, ToolInput,
};

use crate::acp::AcpCommand;
use crate::client::{ClientOptions, build_client, build_offline_client};

/// The lithos built-in catalog, as Fabro ships it.
#[must_use]
pub fn test_catalog() -> Catalog {
    crate::build_catalog(&LlmLayer::default(), &|_| None).expect("test catalog should build")
}

/// The test catalog with an operator overlay applied.
#[must_use]
pub fn test_catalog_with_overlay(overlay: &str) -> Catalog {
    let overlay = LlmLayer(toml::from_str(overlay).expect("overlay should parse"));
    crate::build_catalog(&overlay, &|_| None).expect("test catalog with overlay should build")
}

/// The test catalog with one provider's base URL pointed elsewhere.
#[must_use]
pub fn test_catalog_with_provider_base_url(provider: &str, base_url: &str) -> Catalog {
    let overlay = LlmLayer::from_providers([(
        provider.to_string(),
        toml::Table::from_iter([("base_url".into(), toml::Value::String(base_url.to_string()))]),
    )]);
    crate::build_catalog(&overlay, &|_| None).expect("test catalog should build")
}

/// Builds a text response attributed to `provider/model`.
#[must_use]
pub fn text_response(provider: &str, model: &str, text: &str) -> Response {
    let mut response = Response::new(ProviderId::new(provider), ModelId::new(model), vec![
        ContentPart::Text {
            text: text.to_string(),
        },
    ]);
    response.usage = TokenCounts {
        input: 10,
        output: 5,
        ..TokenCounts::default()
    };
    response
}

/// Replays a response as the event stream a codec would produce.
#[must_use]
pub fn response_to_stream(response: Response) -> ResponseStream {
    let mut events: Vec<Result<StreamEvent, Error>> = vec![Ok(StreamEvent::Started {
        id: response.id.clone(),
    })];
    for (index, part) in response.content.iter().enumerate() {
        let id = ContentBlockId::new(format!("block_{index}"));
        match part {
            ContentPart::Text { text } => {
                events.push(Ok(StreamEvent::ContentBlockStart {
                    id:   id.clone(),
                    kind: ContentBlockKind::Text,
                }));
                events.push(Ok(StreamEvent::TextDelta {
                    id:   id.clone(),
                    text: text.clone(),
                }));
            }
            ContentPart::Reasoning(reasoning) => {
                events.push(Ok(StreamEvent::ContentBlockStart {
                    id:   id.clone(),
                    kind: ContentBlockKind::Reasoning,
                }));
                events.push(Ok(StreamEvent::ReasoningDelta {
                    id:   id.clone(),
                    text: reasoning.text.clone(),
                }));
            }
            ContentPart::ToolCall(call) => {
                events.push(Ok(StreamEvent::ContentBlockStart {
                    id:   id.clone(),
                    kind: ContentBlockKind::ToolCall {
                        id:   call.id.clone(),
                        name: Some(call.name.clone()),
                        kind: match call.input {
                            ToolInput::Custom(_) => ToolCallKind::Custom,
                            _ => ToolCallKind::Function,
                        },
                    },
                }));
                events.push(Ok(StreamEvent::ToolCallDelta {
                    id:        id.clone(),
                    arguments: call.input.raw().to_string(),
                }));
            }
            _ => {}
        }
        events.push(Ok(StreamEvent::ContentBlockEnd {
            id,
            part: part.clone(),
        }));
    }
    events.push(Ok(StreamEvent::Usage {
        usage: response.usage,
    }));
    events.push(Ok(StreamEvent::Ended {
        response: Box::new(response),
    }));
    ResponseStream::new(stream::iter(events))
}

/// An adapter that answers from a script of responses, repeating the last.
pub struct ScriptedAdapter {
    id:         AdapterId,
    responses:  Vec<Response>,
    call_index: AtomicUsize,
}

impl ScriptedAdapter {
    #[must_use]
    pub fn new(responses: Vec<Response>) -> Self {
        Self {
            id: AdapterId::new("scripted"),
            responses,
            call_index: AtomicUsize::new(0),
        }
    }

    fn next_response(&self) -> Response {
        let index = self.call_index.fetch_add(1, Ordering::SeqCst);
        self.responses[index.min(self.responses.len() - 1)].clone()
    }

    #[must_use]
    pub fn calls(&self) -> usize {
        self.call_index.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ProviderAdapter for ScriptedAdapter {
    fn id(&self) -> &AdapterId {
        &self.id
    }

    async fn complete(&self, _call: &ResolvedCall) -> Result<Response, Error> {
        Ok(self.next_response())
    }

    async fn stream(&self, _call: &ResolvedCall) -> Result<ResponseStream, Error> {
        Ok(response_to_stream(self.next_response()))
    }
}

/// A retry policy for tests: three attempts with no delay between them, so a
/// test counts provider calls without waiting.
pub fn test_retry_policy() -> RetryPolicy {
    RetryPolicy::exponential()
        .max_attempts(3)
        .initial_delay(Duration::ZERO)
        .max_delay(Duration::ZERO)
        .jitter(false)
}

/// An adapter that fails every call with a fresh error from `factory`.
pub struct FailingAdapter {
    id:      AdapterId,
    factory: Box<dyn Fn() -> Error + Send + Sync>,
    calls:   AtomicUsize,
}

impl FailingAdapter {
    pub fn new(factory: impl Fn() -> Error + Send + Sync + 'static) -> Self {
        Self {
            id:      AdapterId::new("failing"),
            factory: Box::new(factory),
            calls:   AtomicUsize::new(0),
        }
    }

    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ProviderAdapter for FailingAdapter {
    fn id(&self) -> &AdapterId {
        &self.id
    }

    async fn complete(&self, _call: &ResolvedCall) -> Result<Response, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err((self.factory)())
    }

    async fn stream(&self, _call: &ResolvedCall) -> Result<ResponseStream, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err((self.factory)())
    }
}

/// A client over the test catalog that routes `provider` to `adapter`, with
/// no retries.
#[must_use]
pub fn client_with_adapter(provider: &str, adapter: Arc<dyn ProviderAdapter>) -> Client {
    client_with_adapters(vec![(provider, adapter)], ClientOptions::default())
}

/// A client over the test catalog whose providers are all served by the given
/// adapters, built with `options`.
#[must_use]
pub fn client_with_adapters(
    adapters: Vec<(&str, Arc<dyn ProviderAdapter>)>,
    mut options: ClientOptions,
) -> Client {
    for (provider, adapter) in adapters {
        options.adapters.push((ProviderId::new(provider), adapter));
    }
    build_offline_client(test_catalog(), options)
        .expect("test client should build")
        .client
}

/// A client whose ready providers come only from `env_lookup`.
pub async fn client_from_env<F>(catalog: Catalog, env_lookup: F, options: ClientOptions) -> Client
where
    F: Fn(&str) -> Option<String> + Send + Sync + 'static,
{
    build_client(catalog, env_credential_source(env_lookup), options)
        .await
        .expect("test client should build")
        .client
}

/// A finished response marker for tests that need a finish reason.
#[must_use]
pub fn with_finish_reason(mut response: Response, finish_reason: FinishReason) -> Response {
    response.finish_reason = finish_reason;
    response
}

/// A scripted ACP agent for tests of [`crate::acp`] and its callers: a small
/// Python program (`python3` must be on `PATH`) that speaks the protocol over
/// stdio, answers each prompt with a fixed reply, and records what it saw in
/// files under its own temporary directory. No real agent binary is used.
pub struct ScriptedAcpAgent {
    dir:    tempfile::TempDir,
    reply:  String,
    mode:   &'static str,
    refuse: Option<String>,
    ask:    bool,
}

const SCRIPTED_ACP_AGENT: &str = r#"
import json, os, sys

record_dir = sys.argv[1]
mode = os.environ.get("SCRIPTED_MODE", "reply")

def send(message):
    print(json.dumps(message), flush=True)

def respond(message, result):
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})

def write(name, value):
    with open(os.path.join(record_dir, name), "a", encoding="utf-8") as file:
        file.write(value)

write("env.json", json.dumps(dict(os.environ)))
write("cwd.json", json.dumps({"cwd": os.getcwd(), "entries": os.listdir(".")}))

for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        respond(message, {"protocolVersion": 1, "agentCapabilities": {}})
    elif method == "session/new":
        if os.environ.get("SCRIPTED_REFUSE"):
            send({"jsonrpc": "2.0", "id": message["id"],
                  "error": {"code": -32000, "message": os.environ["SCRIPTED_REFUSE"]}})
            continue
        respond(message, {"sessionId": "sess-1"})
    elif method == "session/prompt":
        blocks = message.get("params", {}).get("prompt", [])
        write("prompts.jsonl", json.dumps("".join(b.get("text", "") for b in blocks)) + "\n")
        if mode == "hang":
            continue
        if os.environ.get("SCRIPTED_ASK"):
            send({"jsonrpc": "2.0", "id": "permission-1", "method": "session/request_permission",
                  "params": {"sessionId": "sess-1",
                             "toolCall": {"toolCallId": "call-1", "title": "Write a file", "kind": "edit"},
                             "options": [
                                 {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                                 {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}})
            answer = json.loads(sys.stdin.readline())
            write("permission.json", json.dumps(answer.get("result", {})))
        reply = os.environ.get("SCRIPTED_REPLY", "ok")
        for chunk in [reply[: len(reply) // 2], reply[len(reply) // 2 :]]:
            send({"jsonrpc": "2.0", "method": "session/update",
                  "params": {"sessionId": "sess-1",
                             "update": {"sessionUpdate": "agent_message_chunk",
                                        "content": {"type": "text", "text": chunk}}}})
        respond(message, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        continue
    elif "id" in message:
        send({"jsonrpc": "2.0", "id": message["id"],
              "error": {"code": -32601, "message": "method not found"}})
"#;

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
        #[expect(
            clippy::disallowed_methods,
            reason = "test setup writes the scripted agent before any runtime runs it"
        )]
        std::fs::write(dir.path().join("agent.py"), SCRIPTED_ACP_AGENT)
            .expect("the scripted agent is writable");
        Self {
            dir,
            reply: "ok".into(),
            mode: "reply",
            refuse: None,
            ask: false,
        }
    }

    /// Answer every prompt with `text`.
    #[must_use]
    pub fn reply(mut self, text: &str) -> Self {
        self.reply = text.to_string();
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
        self.mode = "hang";
        self
    }

    /// Refuse `session/new` with `message`.
    #[must_use]
    pub fn refuse_session(mut self, message: &str) -> Self {
        self.refuse = Some(message.to_string());
        self
    }

    /// The command that starts this agent, its script in a `config`.
    #[must_use]
    pub fn settings(&self) -> AcpAgentSettings {
        let mut env = std::collections::BTreeMap::from([
            ("SCRIPTED_MODE".to_string(), self.mode.to_string()),
            ("SCRIPTED_REPLY".to_string(), self.reply.clone()),
        ]);
        if let Some(message) = &self.refuse {
            env.insert("SCRIPTED_REFUSE".into(), message.clone());
        }
        if self.ask {
            env.insert("SCRIPTED_ASK".into(), "1".into());
        }
        AcpAgentSettings {
            command: None,
            config:  Some(AcpStdioConfig {
                command: "python3".into(),
                args: vec![
                    self.dir.path().join("agent.py").display().to_string(),
                    self.dir.path().display().to_string(),
                ],
                env,
            }),
        }
    }

    /// [`Self::settings`] as the command the client starts.
    #[must_use]
    pub fn command(&self) -> AcpCommand {
        AcpCommand::from_settings(&self.settings()).expect("a valid scripted agent")
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test assertions read the scripted agent's small log files after it exits"
    )]
    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    /// Every prompt the agent received, in order.
    #[must_use]
    pub fn prompts(&self) -> Vec<String> {
        self.read("prompts.jsonl")
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("a recorded prompt"))
            .collect()
    }

    /// The client's answer to the agent's permission request.
    #[must_use]
    pub fn permission_answer(&self) -> Option<serde_json::Value> {
        self.read("permission.json")
            .map(|text| serde_json::from_str(&text).expect("a recorded answer"))
    }

    /// The environment the agent started with.
    #[must_use]
    pub fn environment(&self) -> std::collections::BTreeMap<String, String> {
        self.read("env.json")
            .map(|text| serde_json::from_str(&text).expect("a recorded environment"))
            .unwrap_or_default()
    }

    /// Whether the agent's working directory was empty when it started, and
    /// not the agent's own directory.
    #[must_use]
    pub fn ran_in_an_empty_directory(&self) -> bool {
        let Some(text) = self.read("cwd.json") else {
            return false;
        };
        let cwd: serde_json::Value = serde_json::from_str(&text).expect("a recorded directory");
        cwd["entries"].as_array().is_some_and(Vec::is_empty)
            && cwd["cwd"].as_str() != self.dir.path().to_str()
    }
}
