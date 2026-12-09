//! What can go wrong talking to an ACP agent.

use std::time::Duration;

/// A boxed cause, for failures whose source is a provider's own error type.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// What failed in an exchange with an ACP agent.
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
        source:  BoxError,
    },
    /// Writing to the agent failed.
    #[error("ACP agent I/O failed")]
    Io(#[from] std::io::Error),
    /// A message could not be encoded, or the agent's answer had the wrong
    /// shape.
    #[error("ACP protocol error: {0}")]
    Protocol(String),
    /// The agent's output ended before it answered `during`.
    #[error("the ACP agent exited before answering `{during}`{detail}")]
    Exited {
        during: String,
        /// How the process ended and the tail of its stderr, as a suffix
        /// starting with `: `, or empty.
        detail: String,
    },
    /// The agent answered a request with an error.
    #[error("the ACP agent refused `{method}`: {message}")]
    Refused {
        method:  String,
        message: String,
        code:    Option<i64>,
    },
    /// The exchange did not finish in time.
    #[error("the ACP agent did not answer within {0:?}")]
    Timeout(Duration),
}

impl From<serde_json::Error> for AcpError {
    fn from(error: serde_json::Error) -> Self {
        Self::Protocol(error.to_string())
    }
}
