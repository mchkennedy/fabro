//! Team projects: a GitHub repository a team registers with the server, its
//! settings for the integrations that can start its workflows, and the
//! SQLite store behind them.

mod error;
mod id;
mod model;
mod poll_cursors;
mod store;
mod trigger_events;

pub use error::{ProjectStoreError, ProjectValidationError};
pub use id::{ProjectId, ProjectRevision, ProjectRevisionParseError};
pub use model::{
    GithubProjectSettings, MAX_ACTIVE_TRIGGERED_RUNS_LIMIT, PROJECT_SETTINGS_VERSION,
    PlanningProjectSettings, PlanningProviderKind, Project, ProjectDraft, ProjectNotifyEvent,
    ProjectReplace, ProjectSettings, ReleaseProjectSettings, SlackProjectSettings,
    canonical_repository, default_project_id, is_slack_channel_id, is_valid_workflow_slug,
};
pub use poll_cursors::{PollCursor, PollCursorStore, PollStream};
pub use store::ProjectStore;
pub use trigger_events::{
    TRIGGER_EVENT_RETENTION_DAYS, TriggerEvent, TriggerEventStore, TriggerOutcome,
};
