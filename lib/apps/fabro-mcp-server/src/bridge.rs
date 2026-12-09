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
//! error carrying the status, never the token.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use fabro_client::ServerTarget;
use fabro_http::{HttpClient, HttpClientBuilder};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader, stdin, stdout,
};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// The longest one forwarded message may take: above the longest wait a
/// run tool allows (`fabro_run_gather`, 600 s).
const REQUEST_TIMEOUT: Duration = Duration::from_mins(15);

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
            (
                HttpClientBuilder::new().timeout(REQUEST_TIMEOUT).build()?,
                origin.trim_end_matches('/').to_owned(),
            )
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
        let failure = |reason: String| {
            is_request.then(|| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32603, "message": reason },
                })
            })
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                return failure(format!(
                    "the Fabro MCP endpoint is unreachable: {}",
                    error.without_url()
                ));
            }
        };
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let detail = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|value| value.pointer("/errors/0/detail").cloned())
                .and_then(|detail| detail.as_str().map(str::to_owned))
                .unwrap_or_default();
            return failure(format!(
                "the Fabro MCP endpoint answered {status}{}",
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            ));
        }
        if body.trim().is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(&body) {
            Ok(value) => Some(value),
            Err(_) => {
                failure("the Fabro MCP endpoint answered with something that is not JSON".into())
            }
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

/// Run the bridge over `input` and `output` until `input` closes: one
/// JSON-RPC message per line each way.
pub async fn bridge_io<R, W>(settings: BridgeSettings, input: R, output: W) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let endpoint = Endpoint::new(&settings).context("building the MCP bridge's HTTP client")?;
    let (answers, mut outbox) = mpsc::channel::<Value>(64);
    let writer = tokio::spawn(async move {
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
    while let Some(line) = lines.next_line().await.context("reading stdin")? {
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
    }
    while tasks.join_next().await.is_some() {}
    drop(answers);
    let _ = writer.await;
    Ok(())
}
