//! Durable storage for server-managed ACP agent definitions and the
//! server's default run agent.
//!
//! Concrete SQLite-backed [`AcpAgentStore`] with a synchronous catalog cache
//! and SHA-256 revisions for optimistic concurrency, as `fabro-mcp-store` is
//! for MCP servers. The domain model lives in `fabro-types`; this crate owns
//! persistence.

mod error;
pub mod migrations;
mod store;
mod user_credentials;

pub use error::AcpAgentStoreError;
pub use store::AcpAgentStore;
pub use user_credentials::{StoredSlot, UserAcpCredentialStore, UserCredentialValues};
