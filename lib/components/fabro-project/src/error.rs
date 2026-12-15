use crate::{ProjectId, ProjectRevision, ProjectRevisionParseError};

#[derive(Debug, thiserror::Error)]
pub enum ProjectValidationError {
    #[error("project id {value:?} must match [a-z0-9][a-z0-9-]{{0,62}}")]
    InvalidProjectId { value: String },
    #[error("project name must not be empty")]
    EmptyName,
    #[error("repository {value:?} is not a GitHub owner/name slug")]
    InvalidRepository { value: String },
    #[error("default branch {value:?} is not a valid branch name")]
    InvalidDefaultBranch { value: String },
    #[error("project environment is required")]
    MissingEnvironment,
    #[error("project settings version {version} is not supported; expected 1")]
    UnsupportedSettingsVersion { version: u32 },
    #[error("workflow {value:?} in trigger_workflows is not a workflow name")]
    InvalidTriggerWorkflow { value: String },
    #[error("max_active_triggered_runs must be between 1 and {max}")]
    InvalidActiveRunCap { max: u32 },
    #[error("Slack channel id {value:?} is not a Slack channel id")]
    InvalidSlackChannel { value: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectStoreError {
    #[error("project not found: {id}")]
    NotFound { id: ProjectId },
    #[error("project already exists: {id}")]
    AlreadyExists { id: ProjectId },
    #[error("repository {repository} is already a project")]
    RepositoryTaken { repository: String },
    #[error("project revision is stale for {id}: expected {expected}, actual {actual}")]
    StaleRevision {
        id:       ProjectId,
        expected: ProjectRevision,
        actual:   ProjectRevision,
    },
    #[error("project validation failed")]
    Validation {
        #[from]
        source: ProjectValidationError,
    },
    #[error("stored project has an invalid id {value:?}")]
    StoredId {
        value:  String,
        #[source]
        source: ProjectValidationError,
    },
    #[error("stored project {id} has an invalid revision")]
    StoredRevision {
        id:     ProjectId,
        #[source]
        source: ProjectRevisionParseError,
    },
    #[error("stored project {id} has an unreadable {field}")]
    StoredJson {
        id:     ProjectId,
        field:  &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("stored project {id} has an invalid timestamp")]
    StoredTimestamp { id: ProjectId },
    #[error("stored trigger event has an invalid timestamp {value}")]
    StoredEventTimestamp { value: i64 },
    #[error("stored trigger event has an invalid outcome {value:?}")]
    StoredOutcome { value: String },
    #[error("stored poll cursor has an invalid time {value:?}")]
    StoredCursor { value: String },
    #[error("failed to serialize project")]
    Serialize {
        #[source]
        source: serde_json::Error,
    },
    #[error("database error")]
    Db {
        #[from]
        source: sqlx::Error,
    },
}
