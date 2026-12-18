//! Durable storage for server-managed ACP agent definitions and the
//! server's default run agent.
//!
//! Concrete SQLite-backed [`AcpAgentStore`] with a synchronous catalog cache
//! and SHA-256 revisions for optimistic concurrency, as `fabro-mcp-store` is
//! for MCP servers. The domain model lives in `fabro-types`; this crate owns
//! persistence.

mod error;
mod store;

pub use error::AcpAgentStoreError;
pub use store::AcpAgentStore;
