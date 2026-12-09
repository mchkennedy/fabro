//! The run tools over MCP's streamable HTTP transport.
//!
//! The Fabro server mounts this under a run (`/api/v1/runs/{id}/mcp`) after
//! its own authentication decided which tools the caller's token reaches:
//! the server builds a [`FabroToolServer`] for the request and hands the
//! request here. The service is stateless and answers JSON: every POST is
//! one JSON-RPC exchange (an `initialize`, a `tools/list`, a `tools/call`),
//! no session is kept between requests, and GET and DELETE are refused, as
//! the 2025-06-18 transport allows. Nothing here authenticates; a caller
//! that mounts it must.

use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::FabroToolServer;

/// A one-request HTTP service over `server`. Host-header checks are off:
/// the endpoint sits behind the Fabro server's bearer authentication, which
/// a rebinding page cannot supply, and the address a sandbox uses to reach
/// the server (`host.docker.internal`, a remote host's name) is not a
/// loopback name.
#[must_use]
pub fn http_service(
    server: FabroToolServer,
) -> StreamableHttpService<FabroToolServer, NeverSessionManager> {
    let config = StreamableHttpServerConfig::default()
        .with_stateful_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .disable_allowed_hosts();
    StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    )
}
