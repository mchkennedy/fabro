//! `fabro mcp start --run <id>`: a stdio MCP server that forwards every
//! JSON-RPC message to the run's HTTP MCP endpoint.
//!
//! An ACP agent that takes MCP only over stdio is offered this command in
//! place of the endpoint itself. The bridge holds no tools and checks no
//! token: each message read from stdin is posted to
//! `/api/v1/runs/{id}/mcp` with the run's MCP token as its bearer, and the
//! endpoint's answer is written to stdout, so which tools exist and who may
//! call them is decided in one place. The endpoint is stateless, so no
//! session is kept. Messages are forwarded concurrently (a long
//! `fabro_run_gather` does not hold up the next call); answers are written
//! whole, one per line, as they arrive. A request the endpoint refuses
//! (a non-2xx status, an unreachable server) is answered with a JSON-RPC
//! error carrying the status and the API's error code, never the token; an
//! expired token is named as such. The bridge exits as soon as stdin closes
//! or stdout breaks: calls still in flight are abandoned, since no one is
//! left to read their answers.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use fabro_client::ServerTarget;
use fabro_http::{HttpClient, HttpClientBuilder};
use fabro_tool::mcp_route;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader, stdin, stdout,
};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time;

/// The longest one forwarded message may take: above the longest wait a
/// run tool allows (`fabro_run_gather`, 600 s).
const REQUEST_TIMEOUT: Duration = Duration::from_mins(15);

/// How long the answers already queued may take to write once the bridge
/// stops.
const WRITER_DRAIN: Duration = Duration::from_secs(1);

/// The API's error code for an expired access token.
const TOKEN_EXPIRED_CODE: &str = "access_token_expired";

/// Where the bridge forwards to, and with what.
pub struct BridgeSettings {
    /// The Fabro server the run lives on.
    pub server: ServerTarget,
    pub run_id: String,
    /// The run's MCP token.
    pub token:  String,
}

impl std::fmt::Debug for BridgeSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeSettings")
            .field("server", &self.server)
            .field("run_id", &self.run_id)
            .finish_non_exhaustive()
    }
}

/// The endpoint one bridge posts to.
#[derive(Clone)]
struct Endpoint {
    client: HttpClient,
    url:    String,
    bearer: String,
}

impl Endpoint {
    fn new(settings: &BridgeSettings) -> Result<Self> {
        let path = fabro_tool::run_mcp_path(&settings.run_id);
        let (client, origin) = if let Some(origin) = settings.server.as_http_url() {
            let mut builder = HttpClientBuilder::new().timeout(REQUEST_TIMEOUT);
            if mcp_route::is_local_origin(origin) {
                builder = builder.no_proxy();
            }
            (builder.build()?, origin.trim_end_matches('/').to_owned())
        } else if let Some(socket) = settings.server.as_unix_socket_path() {
            unix_client(socket)?
        } else {
            bail!("the server target must be an http(s) URL or a Unix socket path");
        };
        Ok(Self {
            client,
            url: format!("{origin}{path}"),
            bearer: format!("Bearer {}", settings.token),
        })
    }

    /// Forward one message; the answer to write, if any.
    async fn forward(&self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let is_request = id.is_some() && message.get("method").is_some();
        let response = self
            .client
            .post(&self.url)
            .header("authorization", &self.bearer)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(message.to_string())
            .send()
            .await;
        let failure = |reason: String, data: Option<Value>| {
            is_request.then(|| {
                let mut error = json!({ "code": -32603, "message": reason });
                if let Some(data) = data {
                    error["data"] = data;
                }
                json!({ "jsonrpc": "2.0", "id": id, "error": error })
            })
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                return failure(
                    format!(
                        "the Fabro MCP endpoint is unreachable: {}",
                        error.without_url()
                    ),
                    None,
                );
            }
        };
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let error = serde_json::from_str::<Value>(&body).unwrap_or_default();
            let field = |pointer: &str| {
                error
                    .pointer(pointer)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            let detail = field("/errors/0/detail");
            let code = field("/errors/0/code");
            let reason = if code.as_deref() == Some(TOKEN_EXPIRED_CODE) {
                format!(
                    "the Fabro MCP endpoint answered {status}: the run's MCP token has expired;                      the agent needs a new session for a new one"
                )
            } else {
                format!(
                    "the Fabro MCP endpoint answered {status}{}",
                    detail
                        .map(|detail| format!(": {detail}"))
                        .unwrap_or_default()
                )
            };
            let mut data = json!({ "status": status.as_u16() });
            if let Some(code) = code {
                data["code"] = Value::String(code);
            }
            return failure(reason, Some(data));
        }
        if body.trim().is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(&body) {
            Ok(value) => Some(value),
            Err(_) => failure(
                "the Fabro MCP endpoint answered with something that is not JSON".into(),
                None,
            ),
        }
    }
}

#[cfg(unix)]
fn unix_client(socket: &std::path::Path) -> Result<(HttpClient, String)> {
    let client = HttpClientBuilder::new()
        .unix_socket(socket)
        .no_proxy()
        .timeout(REQUEST_TIMEOUT)
        .build()?;
    Ok((client, "http://fabro".to_owned()))
}

#[cfg(not(unix))]
fn unix_client(_socket: &std::path::Path) -> Result<(HttpClient, String)> {
    bail!("a Unix socket server target is not supported on this platform")
}

/// Run the bridge on this process's stdio until stdin closes.
pub async fn bridge(settings: BridgeSettings) -> Result<()> {
    bridge_io(settings, stdin(), stdout()).await
}

/// Run the bridge over `input` and `output` until `input` closes or
/// `output` breaks: one JSON-RPC message per line each way. Calls still in
/// flight then are abandoned.
pub async fn bridge_io<R, W>(settings: BridgeSettings, input: R, output: W) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let endpoint = Endpoint::new(&settings).context("building the MCP bridge's HTTP client")?;
    let (answers, mut outbox) = mpsc::channel::<Value>(64);
    let mut writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(answer) = outbox.recv().await {
            let mut line = answer.to_string();
            line.push('\n');
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let mut tasks = JoinSet::new();
    let mut lines = BufReader::new(input).lines();
    let mut writer_done = false;
    let read = loop {
        // Finished calls are reaped as they go, not kept until the end.
        while tasks.try_join_next().is_some() {}
        let line = tokio::select! {
            line = lines.next_line() => line,
            // Stdout broke: no answer can be written any more.
            _ = &mut writer => {
                writer_done = true;
                break Ok(());
            }
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) => break Ok(()),
            Err(error) => break Err(anyhow::Error::new(error).context("reading stdin")),
        };
        if line.trim().is_empty() {
            continue;
        }
        let message = match serde_json::from_str::<Value>(&line) {
            Ok(message) => message,
            Err(error) => {
                let _ = answers
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("parse error: {error}") },
                    }))
                    .await;
                continue;
            }
        };
        let endpoint = endpoint.clone();
        let answers = answers.clone();
        tasks.spawn(async move {
            if let Some(answer) = endpoint.forward(message).await {
                let _ = answers.send(answer).await;
            }
        });
    };
    tasks.shutdown().await;
    drop(answers);
    // Answers already queued are written, unless stdout stays blocked.
    if !writer_done && time::timeout(WRITER_DRAIN, &mut writer).await.is_err() {
        writer.abort();
    }
    read
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tokio::io;

    use super::*;

    const RUN: &str = "01JTESTRUN0000000000000000";

    fn settings(mock: &httpmock::MockServer) -> BridgeSettings {
        BridgeSettings {
            server: mock.base_url().parse().expect("a server target"),
            run_id: RUN.to_owned(),
            token:  "secret-token".to_owned(),
        }
    }

    fn list(id: i64) -> String {
        format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" })
        )
    }

    /// The agent closes its end while a call is still waiting on the
    /// endpoint: the bridge exits at once instead of waiting the call out.
    #[tokio::test]
    async fn the_bridge_exits_when_stdin_closes_mid_call() {
        let mock = httpmock::MockServer::start_async().await;
        mock.mock_async(|when, then| {
            when.method(httpmock::Method::POST);
            then.status(200)
                .delay(Duration::from_mins(1))
                .json_body(json!({}));
        })
        .await;
        let (mut client, input) = io::duplex(4096);
        let (output, _from_bridge) = io::duplex(4096);
        let bridge = tokio::spawn(bridge_io(settings(&mock), input, output));
        client.write_all(list(1).as_bytes()).await.unwrap();
        time::sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        drop(client);
        time::timeout(Duration::from_secs(10), bridge)
            .await
            .expect("the bridge exits promptly")
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Stdout breaks while stdin stays open and a call waits: the bridge
    /// exits on the next answer it cannot write, or the next line it reads.
    #[tokio::test]
    async fn the_bridge_exits_when_stdout_breaks() {
        let mock = httpmock::MockServer::start_async().await;
        mock.mock_async(|when, then| {
            when.method(httpmock::Method::POST);
            then.status(200)
                .json_body(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
        })
        .await;
        let (mut client, input) = io::duplex(4096);
        let (output, from_bridge) = io::duplex(4096);
        drop(from_bridge);
        let bridge = tokio::spawn(bridge_io(settings(&mock), input, output));
        client.write_all(list(1).as_bytes()).await.unwrap();
        time::timeout(Duration::from_secs(10), bridge)
            .await
            .expect("the bridge exits with stdin still open")
            .unwrap()
            .unwrap();
        drop(client);
    }

    /// An expired token is named as such, with the API's code and status in
    /// the error's data; another refusal keeps the API's detail and code.
    #[tokio::test]
    async fn a_refusal_keeps_the_apis_code_and_an_expiry_is_named() {
        let mock = httpmock::MockServer::start_async().await;
        mock.mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .body_includes("\"id\":1");
            then.status(401).json_body(json!({ "errors": [{
                "status": "401", "detail": "Access token expired.", "code": "access_token_expired",
            }] }));
        })
        .await;
        mock.mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .body_includes("\"id\":2");
            then.status(403).json_body(json!({ "errors": [{
                "status": "403", "detail": "Access denied.", "code": "forbidden",
            }] }));
        })
        .await;
        let (mut client, input) = io::duplex(4096);
        let (output, from_bridge) = io::duplex(4096);
        let bridge = tokio::spawn(bridge_io(settings(&mock), input, output));
        client.write_all(list(1).as_bytes()).await.unwrap();
        client.write_all(list(2).as_bytes()).await.unwrap();
        let mut lines = BufReader::new(from_bridge).lines();
        let mut answers = Vec::new();
        for _ in 0..2 {
            let line = lines.next_line().await.unwrap().expect("an answer");
            answers.push(serde_json::from_str::<Value>(&line).unwrap());
        }
        answers.sort_by_key(|answer| answer["id"].as_i64());
        drop(client);
        bridge.await.unwrap().unwrap();

        let expired = &answers[0]["error"];
        assert!(
            expired["message"]
                .as_str()
                .unwrap()
                .contains("token has expired"),
            "{expired}"
        );
        assert_eq!(expired["data"]["code"], "access_token_expired");
        assert_eq!(expired["data"]["status"], 401);
        let denied = &answers[1]["error"];
        assert!(
            denied["message"]
                .as_str()
                .unwrap()
                .contains("Access denied."),
            "{denied}"
        );
        assert_eq!(denied["data"]["code"], "forbidden");
        assert!(
            !answers
                .iter()
                .any(|a| a.to_string().contains("secret-token"))
        );
    }
}
