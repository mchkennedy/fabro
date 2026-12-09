mod bridge;
mod config;
mod executable_monitor;
mod http;
mod server;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
pub use bridge::{BridgeSettings, bridge, bridge_io};
pub use config::{config_json, init_agent};
use fabro_client::Client;
use fabro_tool::{FabroToolBackend, ToolError};
pub use http::http_service;
pub use server::{FabroToolServer, start};

/// The name this MCP server reports over the wire. It is also the default
/// `mcpServers` key that `fabro mcp config` and `fabro mcp init` register.
pub const SERVER_NAME: &str = fabro_tool::MCP_SERVER_NAME;

pub type FabroClientFuture = Pin<Box<dyn Future<Output = Result<Client>> + Send>>;

pub type FabroClientFactory = Arc<dyn Fn() -> FabroClientFuture + Send + Sync>;

/// A backend for one call, as a future: the stdio server connects once and
/// reuses it, the HTTP endpoint builds one per request.
pub type BackendFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Arc<dyn FabroToolBackend>, ToolError>> + Send>>;

/// What supplies a [`FabroToolServer`]'s backend when a call needs one.
pub type BackendSource = Arc<dyn Fn() -> BackendFuture + Send + Sync>;

#[derive(Clone)]
pub struct FabroMcpServerSettings {
    pub client_factory: FabroClientFactory,
}

impl std::fmt::Debug for FabroMcpServerSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FabroMcpServerSettings")
            .field("client_factory", &"<factory>")
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct McpConfigSettings {
    /// The `mcpServers` key the generated client entry is registered under.
    pub name:        String,
    pub server:      Option<String>,
    pub storage_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct McpInitSettings {
    pub agent:    McpAgent,
    pub config:   McpConfigSettings,
    pub home_dir: PathBuf,
}

#[derive(Debug, Clone, Copy)]
pub enum McpAgent {
    Claude,
    Cursor,
    Windsurf,
}
