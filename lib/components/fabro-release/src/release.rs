//! The release: its record, and the view of it that is served.

use chrono::{DateTime, NaiveDate, Utc};
use fabro_project::ProjectId;
use fabro_types::{InterviewQuestionRecord, Principal, RunId, RunStatus};
use serde::{Deserialize, Serialize};

use crate::{
    BranchDivergence, LandingPullRequest, PullRequestState, ReleaseChangeList, ReleaseDeployments,
    ReleaseId, ReleaseLanding, ReleasePlan, ReleaseReference, ReleaseRevision, ReleaseRollback,
    ReleaseStatus, ReleaseStoreError, ReleaseTrackId, ReleaseValidationError,
};

const MAX_NAME_CHARS: usize = 200;

/// What people decided about a release, and the run that cuts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRecord {
    pub id:           ReleaseId,
    pub revision:     ReleaseRevision,
    pub project_id:   ProjectId,
    pub track_id:     ReleaseTrackId,
    pub name:         Option<String>,
    pub version:      String,
    pub target_date:  Option<NaiveDate>,
    /// Set when the release was cut.
    pub cut:          Option<ReleaseCut>,
    pub cancelled_at: Option<DateTime<Utc>>,
    /// Why the server did not cut it on its date, the last time it tried.
    pub refusal:      Option<CutRefusal>,
    /// When the server did what follows from its publication.
    pub settled_at:   Option<DateTime<Utc>>,
    /// The pull request that lands a release cut from an integration branch
    /// on the default branch, once it is opened.
    pub landing:      Option<LandingPullRequest>,
    /// When it landed and the integration branch was level again, and how.
    pub landed:       Option<Landed>,
    pub created_by:   Principal,
    pub created_at:   DateTime<Utc>,
    pub updated_at:   DateTime<Utc>,
}

/// What a cut pinned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseCut {
    pub run_id:        RunId,
    pub tag_name:      String,
    pub base_tag:      Option<String>,
    pub head_sha:      String,
    /// The tag of the release of another track it was cut from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promoted_from: Option<String>,
    /// The integration branch it was cut from; `None` for the default
    /// branch. A track's branch can change later, and its releases still
    /// land from where they were cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch:        Option<String>,
}

/// A release that reached the default branch, with its integration branch
/// level again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Landed {
    pub at:     DateTime<Utc>,
    pub method: crate::LevelMethod,
}

/// A cut the server tried on a release's date and was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutRefusal {
    pub code:   String,
    pub detail: String,
    pub at:     DateTime<Utc>,
}

/// The fields hashed into the revision: what a person can change, and the
/// cut, so that an edit made from what the release was before it is refused.
#[derive(Serialize)]
struct RevisionContent<'a> {
    id:           &'a ReleaseId,
    name:         Option<&'a str>,
    version:      &'a str,
    target_date:  Option<NaiveDate>,
    cut:          Option<&'a ReleaseCut>,
    cancelled_at: Option<DateTime<Utc>>,
}

impl ReleaseRecord {
    pub(crate) fn content_revision(&self) -> Result<ReleaseRevision, ReleaseStoreError> {
        let bytes = serde_json::to_vec(&RevisionContent {
            id:           &self.id,
            name:         self.name.as_deref(),
            version:      &self.version,
            target_date:  self.target_date,
            cut:          self.cut.as_ref(),
            cancelled_at: self.cancelled_at,
        })
        .map_err(|source| ReleaseStoreError::Serialize { source })?;
        Ok(ReleaseRevision::from_bytes(&bytes))
    }
}

/// A release's own name, or `None` when it is blank.
pub(crate) fn normalize_name(
    name: Option<String>,
) -> Result<Option<String>, ReleaseValidationError> {
    let name = name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    if name
        .as_ref()
        .is_some_and(|name| name.chars().count() > MAX_NAME_CHARS)
    {
        return Err(ReleaseValidationError::InvalidReleaseName {
            max: MAX_NAME_CHARS,
        });
    }
    Ok(name)
}

/// The body of a release create.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseDraft {
    /// Defaults to the default track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track:       Option<String>,
    /// Defaults to the next version in the track's scheme.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version:     Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name:        Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_date: Option<NaiveDate>,
}

/// The body of a release replace. The track cannot change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseReplace {
    pub version:     String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name:        Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_date: Option<NaiveDate>,
    pub cancelled:   bool,
}

/// A release as it is served: the record, where its run is, and what is on
/// GitHub. One made outside Fabro has no record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    /// The record's id, or the tag of a release without a record.
    pub id:             String,
    pub recorded:       bool,
    pub revision:       Option<ReleaseRevision>,
    pub project_id:     ProjectId,
    pub track_id:       ReleaseTrackId,
    pub name:           Option<String>,
    pub version:        String,
    pub tag:            String,
    pub prerelease:     bool,
    pub target_date:    Option<NaiveDate>,
    pub status:         ReleaseStatus,
    pub run:            Option<ReleaseRun>,
    /// The pull request whose merge publishes it, until it is published.
    pub pull_request:   Option<ReleasePullRequest>,
    pub base_tag:       Option<String>,
    pub head_sha:       Option<String>,
    pub publication:    Option<ReleasePublication>,
    /// The release of another track it was cut from.
    pub promoted_from:  Option<ReleaseReference>,
    /// The releases of other tracks that were cut from it.
    pub promoted_to:    Vec<ReleaseReference>,
    /// The tracks it can be promoted to now.
    pub can_promote_to: Vec<ReleaseTrackId>,
    /// The release it would be cut from, on a track that promotes: the newest
    /// published one with its base version. `None` once it is published.
    pub candidate:      Option<ReleaseReference>,
    /// Where it is or was deployed: the last deployment to each target.
    pub deployments:    ReleaseDeployments,
    /// How it reaches the default branch, when it was cut from an integration
    /// branch and is published.
    pub landing:        Option<ReleaseLanding>,
    /// How far its track's integration branch and the default branch have
    /// moved apart. Only on one release read alone, of a track with an
    /// integration branch.
    pub divergence:     Option<BranchDivergence>,
    /// The runs that rolled it back, newest first.
    pub rollbacks:      Vec<ReleaseRollback>,
    pub change_count:   Option<u32>,
    pub changes:        Option<ReleaseChangeList>,
    /// When it is due; `None` without a date, and once it was cut.
    pub schedule:       Option<ReleaseSchedule>,
    /// The items planned into it. `None` in a list.
    pub plan:           Option<ReleasePlan>,
    pub cancelled_at:   Option<DateTime<Utc>>,
    pub created_by:     Option<Principal>,
    pub created_at:     Option<DateTime<Utc>>,
    pub updated_at:     Option<DateTime<Utc>>,
}

/// When a planned release is cut, and by whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSchedule {
    pub due_at:    DateTime<Utc>,
    pub due:       bool,
    /// Whether the server cuts it when it is due. Otherwise it asks.
    pub automatic: bool,
    pub refusal:   Option<ReleaseCutRefusal>,
}

/// Why the server could not cut a due release, and when it tries again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCutRefusal {
    pub code:     String,
    pub detail:   String,
    pub at:       DateTime<Utc>,
    pub retry_at: DateTime<Utc>,
}

/// The run that cuts a release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRun {
    pub id:           RunId,
    pub title:        String,
    pub status:       RunStatus,
    /// The stage the run is at, while it is active.
    pub stage:        Option<ReleaseRunStage>,
    /// The question the run waits on.
    pub question:     Option<InterviewQuestionRecord>,
    /// Why the run ended without publishing.
    pub failure:      Option<String>,
    pub created_at:   DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRunStage {
    pub id:    String,
    pub label: String,
}

/// The pull request an approved release waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePullRequest {
    pub number:  u64,
    pub url:     String,
    pub state:   PullRequestState,
    /// What keeps its merge from publishing the release.
    pub problem: Option<String>,
}

/// A release as it is on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePublication {
    pub commit:       String,
    /// The GitHub Release's page; `None` when there is only a tag.
    pub url:          Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub notes:        Option<String>,
}
