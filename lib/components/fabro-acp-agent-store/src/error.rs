use fabro_types::{AcpAgentId, AcpAgentRevision, AcpAgentValidationError};

#[derive(Debug, thiserror::Error)]
pub enum AcpAgentStoreError {
    #[error("acp agent not found: {id}")]
    NotFound { id: AcpAgentId },
    #[error("acp agent already exists: {id}")]
    AlreadyExists { id: AcpAgentId },
    #[error("acp agent revision is stale for {id}: expected {expected}, actual {actual}")]
    StaleRevision {
        id:       AcpAgentId,
        expected: AcpAgentRevision,
        actual:   AcpAgentRevision,
    },
    /// The agent is the stored default run agent, so it cannot be deleted.
    #[error("acp agent {id} is the default run agent")]
    DefaultRunAgent { id: AcpAgentId },
    /// The default run agent on `acp` names no agent.
    #[error("the acp backend requires an acp agent")]
    DefaultAgentRequired,
    /// The default run agent names an agent the catalog does not hold.
    #[error("unknown acp agent: {id}")]
    UnknownDefaultAgent { id: AcpAgentId },
    #[error("acp agent validation failed")]
    Validation {
        #[from]
        source: AcpAgentValidationError,
    },
    #[error("acp agent database error")]
    Db {
        #[from]
        source: sqlx::Error,
    },
    #[error("stored acp agent {id} has invalid revision")]
    StoredRevision {
        id:     AcpAgentId,
        #[source]
        source: fabro_types::AcpAgentRevisionParseError,
    },
    #[error("stored default run agent is invalid: {reason}")]
    StoredDefault { reason: String },
    #[error("encoding acp agent {field} as JSON")]
    JsonEncode {
        field:  &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("decoding stored acp agent {id}.{field} JSON")]
    JsonDecode {
        id:     AcpAgentId,
        field:  &'static str,
        #[source]
        source: serde_json::Error,
    },
}

impl AcpAgentStoreError {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::AlreadyExists { .. } => "already_exists",
            Self::StaleRevision { .. } => "stale_revision",
            Self::DefaultRunAgent { .. } => "default_run_agent",
            Self::DefaultAgentRequired
            | Self::UnknownDefaultAgent { .. }
            | Self::Validation { .. } => "validation",
            Self::Db { .. } => "database",
            Self::StoredRevision { .. } | Self::StoredDefault { .. } | Self::JsonDecode { .. } => {
                "stored_data"
            }
            Self::JsonEncode { .. } => "serialize",
        }
    }
}
