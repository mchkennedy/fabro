use std::error::Error;

use fabro_project::ProjectId;

use crate::{ReleaseId, ReleaseRevision, ReleaseRevisionParseError, ReleaseTrackId};

#[derive(Debug, thiserror::Error)]
pub enum ReleaseValidationError {
    #[error("release track id {value:?} must match [a-z0-9][a-z0-9-]{{0,62}}")]
    InvalidTrackId { value: String },
    #[error("release id {value:?} is not a release id")]
    InvalidReleaseId { value: String },
    #[error("release track name must be 1 to {max} characters")]
    InvalidTrackName { max: usize },
    #[error("release name must be at most {max} characters")]
    InvalidReleaseName { max: usize },
    #[error(
        "tag prefix {value:?} must make a valid tag name when a version follows it, and must not end in a digit"
    )]
    InvalidTagPrefix { value: String },
    #[error("branch {value:?} is not a valid branch name")]
    InvalidBranch { value: String },
    #[error("workflow {value:?} is not a workflow name")]
    InvalidWorkflow { value: String },
    #[error("suffix {value:?} must be 1 to {max} lowercase letters")]
    InvalidSuffix { value: String, max: usize },
    #[error("a track without a suffix needs an id")]
    MissingTrackId,
    #[error("cadence {value:?} is not a schedule of five fields, such as \"0 9 * * 4\"")]
    InvalidCadence {
        value:  String,
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    #[error("a track cannot be promoted from {track}: it must be another track of the project")]
    InvalidPromotesFrom { track: ReleaseTrackId },
    #[error("a deploy target must be one line of at most {max} characters")]
    InvalidDeployTarget { max: usize },
    #[error("a project has one default track; make another track the default instead")]
    DefaultRequired,
    #[error(
        "version {value:?} does not fit the {track} track; expected a version such as {example}"
    )]
    InvalidVersion {
        value:   String,
        track:   ReleaseTrackId,
        example: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ReleaseStoreError {
    #[error("project not found: {id}")]
    ProjectNotFound { id: ProjectId },
    #[error("release track not found: {id}")]
    TrackNotFound { id: ReleaseTrackId },
    #[error("the project already has a release track {id}")]
    TrackTaken { id: ReleaseTrackId },
    #[error("the project already has a release track with this suffix ({})", .suffix.as_deref().unwrap_or("none"))]
    SuffixTaken { suffix: Option<String> },
    #[error("{id} is the default release track")]
    TrackIsDefault { id: ReleaseTrackId },
    #[error("release track {id} is in use: {reason}")]
    TrackInUse {
        id:     ReleaseTrackId,
        reason: &'static str,
    },
    #[error("release not found: {id}")]
    NotFound { id: ReleaseId },
    #[error("the {track} track already has a release {version}")]
    VersionTaken {
        track:   ReleaseTrackId,
        version: String,
    },
    #[error("release track revision is stale for {id}: expected {expected}, actual {actual}")]
    StaleTrackRevision {
        id:       ReleaseTrackId,
        expected: ReleaseRevision,
        actual:   ReleaseRevision,
    },
    #[error("release revision is stale for {id}: expected {expected}, actual {actual}")]
    StaleRevision {
        id:       ReleaseId,
        expected: ReleaseRevision,
        actual:   ReleaseRevision,
    },
    #[error("release validation failed")]
    Validation {
        #[from]
        source: ReleaseValidationError,
    },
    #[error("stored {resource} {id} has an invalid revision")]
    StoredRevision {
        resource: &'static str,
        id:       String,
        #[source]
        source:   ReleaseRevisionParseError,
    },
    #[error("stored {resource} {id} has an unreadable {field}")]
    StoredField {
        resource: &'static str,
        id:       String,
        field:    &'static str,
    },
    #[error("stored {resource} {id} has an unreadable {field}")]
    StoredJson {
        resource: &'static str,
        id:       String,
        field:    &'static str,
        #[source]
        source:   serde_json::Error,
    },
    #[error("failed to serialize a release")]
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
