//! Releases of a project: the tracks its releases are on, the record of what
//! people decided about each one, what a release contains, and the SQLite
//! store behind them.
//!
//! GitHub is the fact and the record is the intent. A release's status is
//! derived ([`derive_status`]) from its run and its tag, and what it contains
//! is read from Git; neither is typed in by anyone.

mod access;
mod change;
mod deployment;
mod error;
mod id;
mod landing;
mod metrics;
mod planning;
mod release;
mod status;
mod store;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod track;
mod version;

pub use access::{ReleaseAction, held_flags, permits};
pub use change::{
    CommitMessage, RecordedChange, ReleaseChange, ReleaseChangeAuthor, ReleaseChangeList,
    ReleaseChangePullRequest, ReleaseChangeRun, UnreleasedChanges, describe_commit,
    is_release_commit,
};
pub use deployment::{
    DeployedRevision, DeploymentMatch, DeploymentState, DeploymentsUnavailable,
    DeploymentsUnavailableCode, ObservedDeployment, ObservedState, ObservedStatus,
    PlacedDeployment, ReleaseDeployment, ReleaseDeployments, ReleaseReference, ReleaseRollback,
    RollbackPullRequest, RollbackStatus, is_same_target, place_deployments,
};
pub use error::{ReleaseStoreError, ReleaseValidationError};
pub use id::{ReleaseId, ReleaseRevision, ReleaseRevisionParseError, ReleaseTrackId};
pub use landing::{
    BranchDivergence, LANDING_BRANCH_PREFIX, LandingPullRequest, LevelFacts, LevelMethod,
    ReleaseLanding, ReleaseLandingState, ReleaseLevel, WrongBranchItem, landing_branch,
    level_method,
};
pub use metrics::{
    CostMeasure, LeadTimeMeasure, MAX_METRICS_DAYS, MeasuredChange, MeasuredChanges, MeasuredPlan,
    MeasuredRelease, MeasuredRun, MetricGap, MetricGapCount, MetricsScope, ReleaseMetrics,
    ReleaseMetricsPoint, ShareMeasure, TallyMeasure, release_metrics,
};
pub use planning::{
    FabroPlanningProvider, ItemRunFacts, PlannedItem, PlannedItemChange, PlannedItemDetail,
    PlannedItemDraft, PlannedItemKey, PlannedItemProgress, PlannedItemPullRequest,
    PlannedItemQuery, PlannedItemRun, PlannedItemRunLink, PlannedItemShipment, PlannedItemState,
    PlanningCapabilities, PlanningError, PlanningOperation, PlanningProvider, PullRequestState,
    ReconciledItem, ReleaseCarryOver, ReleasePlan, ReleaseReconciliation, derive_item_state,
    is_shaping_workflow,
};
pub use release::{
    CutRefusal, Landed, Release, ReleaseCut, ReleaseCutRefusal, ReleaseDraft, ReleasePublication,
    ReleasePullRequest, ReleaseRecord, ReleaseReplace, ReleaseRun, ReleaseRunStage,
    ReleaseSchedule,
};
use serde::{Deserialize, Deserializer};
pub use status::{ReleaseFacts, ReleaseStatus, derive_status};
pub use store::{
    NewRelease, ReleaseStore, RunLink, StoredCarryOver, StoredChanges, StoredRollback,
    StoredRunLink,
};
pub use track::{
    DEFAULT_RELEASE_WORKFLOW, DEFAULT_TRACK_ID, ROLLBACK_WORKFLOW, ReleaseTrack, ReleaseTrackDraft,
    ReleaseTrackReplace, TagOwner, TrackCut, UntrackedTag, classify_tag,
};
pub use version::{ReleaseVersion, ReleaseVersionScheme};

/// Read a field that is there, null included. With `#[serde(default)]` it
/// tells a null field from one that was left out.
#[expect(
    clippy::option_option,
    reason = "null, a value and no field at all are three answers"
)]
pub(crate) fn present<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::deserialize(deserializer).map(Some)
}
