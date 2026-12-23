//! Fabro's Agent Client Protocol (ACP) client.
//!
//! When a run's settings say `[run.agent] backend = "acp"`, Fabro's own
//! uses of a model go to an ACP agent (a stdio program such as
//! `claude-code-acp` or `gemini --acp`) that owns its tools, model and
//! login. This crate is that client, written against the wire protocol
//! (JSON-RPC 2.0, one message per line) as Petri's ACP step is, without
//! depending on Petri:
//!
//! - [`AcpCommand`]: which agent to start, from `[run.agent.acp]`.
//! - [`Transport`]: where it runs. [`HostTransport`] starts a child of this
//!   process; [`SandboxTransport`] starts it in a run's sandbox through the
//!   sandbox driver's long-lived stdio process.
//! - [`AcpSession`]: a multi-turn session (Ask Fabro, `fabro exec`), whose
//!   turns stream [`AcpEvent`]s and whose permission requests a caller's
//!   [`PermissionPolicy`] answers.
//! - [`acp_launch`]: whether one of Fabro's own uses starts the agent for a
//!   user, with their credentials, or uses the API.
//! - [`complete_text`]: one tool-free turn for the run title and pull request
//!   text.
//!
//! `test_support` (the `test-support` feature) holds a scripted agent for
//! tests.

mod command;
mod error;
mod launch;
mod mask;
mod one_shot;
mod session;
mod transport;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use command::AcpCommand;
pub use error::{AcpError, BoxError};
pub use launch::{AcpLaunch, Launch, LaunchFor, acp_launch, run_agent_settings};
pub use mask::MASK;
pub use one_shot::{Completion, complete_text, last_json_object};
pub use session::{
    AcpCanceller, AcpEvent, AcpSession, AcpUsage, AgentInfo, AllowKinds, McpOffer, McpProvider,
    McpServer, OptionOutcome, OptionValue, PROTOCOL_VERSION, PermissionDecision, PermissionOption,
    PermissionPolicy, PermissionRequest, RejectAll, SessionConfig, SessionMode, SessionOrigin,
    StopReason, ToolCallStatus, ToolKind, Turn,
};
pub use transport::{
    AgentProcess, ENV_ALLOWLIST, HostEnvironment, HostTransport, ProcessControl, ProcessExit,
    SandboxTransport, Transport,
};
