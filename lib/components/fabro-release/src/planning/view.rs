//! Planned items as they are served: with their runs and how far they have
//! got, and beside what a release contains.

use chrono::{DateTime, Utc};
use fabro_types::{RunId, RunStatus};
use serde::{Deserialize, Serialize};

use super::{PlannedItemKey, PlanningCapabilities};
use crate::{ReleaseId, ReleaseTrackId};

/// How far a planned item has got. Derived from its runs and their pull
/// requests on each request, and never typed in or asked of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PlannedItemState {
    /// No run was started for it.
    Planned,
    /// It is being worked out: only runs that write about the work.
    Shaping,
    /// A run is building it, or built it and opened no pull request.
    Building,
    /// A pull request of its runs is open.
    InReview,
    /// All of its pull requests are merged.
    Merged,
    /// All of its pull requests are in a published release of its track.
    Released,
}

/// The workflows of the sdlc pack that write about the work and do not do it.
/// Their pull requests bring a spec or a plan, so one that merged does not
/// make the item merged.
const SHAPING_WORKFLOWS: [&str; 4] = ["brief", "explore", "spec", "architecture"];

#[must_use]
pub fn is_shaping_workflow(slug: Option<&str>) -> bool {
    slug.is_some_and(|slug| SHAPING_WORKFLOWS.contains(&slug))
}

/// Where a pull request is, as far as Fabro can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PullRequestState {
    Open,
    /// On the branch releases are cut from, or in a release.
    Merged,
    /// Neither open nor merged there.
    Closed,
    /// GitHub could not be asked.
    Unknown,
}

/// The facts of one run that an item's state is derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemRunFacts {
    /// Whether its workflow is one of [`is_shaping_workflow`].
    pub shaping:      bool,
    pub active:       bool,
    pub pull_request: Option<PullRequestState>,
    /// Whether its pull request is in a published release of the item's
    /// track.
    pub shipped:      bool,
}

/// The state the runs of an item add up to: that of the one that is furthest
/// behind, so an item with a second pull request open is not called merged.
/// A pull request that was closed is work that was dropped, and a run that
/// ended without one says nothing once another run has.
#[must_use]
pub fn derive_item_state(runs: &[ItemRunFacts]) -> PlannedItemState {
    if runs.is_empty() {
        return PlannedItemState::Planned;
    }
    let mut building = runs.iter().filter(|run| !run.shaping).peekable();
    if building.peek().is_none() {
        return PlannedItemState::Shaping;
    }
    let mut merged = false;
    let mut in_review = false;
    let mut shipped = true;
    for run in building {
        match run.pull_request {
            Some(PullRequestState::Open | PullRequestState::Unknown) => in_review = true,
            Some(PullRequestState::Merged) => {
                merged = true;
                shipped &= run.shipped;
            }
            Some(PullRequestState::Closed) | None => {
                if run.active {
                    return PlannedItemState::Building;
                }
            }
        }
    }
    match (in_review, merged) {
        (true, _) => PlannedItemState::InReview,
        (false, true) if shipped => PlannedItemState::Released,
        (false, true) => PlannedItemState::Merged,
        (false, false) => PlannedItemState::Building,
    }
}

/// Why a run belongs to an item.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PlannedItemRunLink {
    /// It was started from the item.
    Started,
    /// A person attached it.
    Attached,
    /// It was started elsewhere with the item's slug as its `slug` input.
    Matched,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemPullRequest {
    pub number: u64,
    pub url:    String,
    pub state:  PullRequestState,
}

/// A run of a planned item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemRun {
    pub id:           RunId,
    pub title:        String,
    /// The workflow's slug.
    pub workflow:     Option<String>,
    pub status:       RunStatus,
    pub link:         PlannedItemRunLink,
    pub pull_request: Option<PlannedItemPullRequest>,
    pub created_at:   DateTime<Utc>,
}

/// A published release that has all of an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemShipment {
    pub track_id: ReleaseTrackId,
    pub version:  String,
    pub tag:      String,
}

/// A planned item with what Fabro knows of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemDetail {
    pub provider:   String,
    pub key:        PlannedItemKey,
    pub title:      String,
    pub slug:       Option<String>,
    pub url:        Option<String>,
    pub release_id: Option<ReleaseId>,
    pub position:   u32,
    pub state:      PlannedItemState,
    /// Newest first.
    pub runs:       Vec<PlannedItemRun>,
    /// One for each track the item is out on.
    pub shipped_in: Vec<PlannedItemShipment>,
}

/// The items planned into a release, and what became of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePlan {
    pub provider:       String,
    pub capabilities:   PlanningCapabilities,
    /// Why there are no items: the provider could not be asked.
    pub unavailable:    Option<String>,
    /// The items that are in the release now, in order.
    pub items:          Vec<PlannedItemDetail>,
    /// Set once the release was cut and its changes are known.
    pub reconciliation: Option<ReleaseReconciliation>,
}

/// What was planned beside what the release contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseReconciliation {
    /// Planned, and in the release.
    pub included:     Vec<ReconciledItem>,
    /// Planned, and not in the release, or only in part.
    pub missing:      Vec<ReconciledItem>,
    /// The commits that belong to no planned item.
    pub unplanned:    Vec<String>,
    /// Missing items whose pull request merged into another branch than the
    /// one the release was cut from. They are in `missing` too.
    pub wrong_branch: Vec<crate::WrongBranchItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconciledItem {
    pub item:            PlannedItemDetail,
    /// The release's commits that belong to the item.
    pub commits:         Vec<String>,
    /// The earlier release of the track that had the item, when this one adds
    /// nothing to it.
    pub earlier_release: Option<String>,
    /// Where a missing item goes. Null when Fabro does not move it.
    pub carry_over:      Option<ReleaseCarryOver>,
}

/// Where an item goes when the release that misses it is published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCarryOver {
    /// Null is unscheduled.
    pub release_id: Option<ReleaseId>,
    /// That release's version.
    pub version:    Option<String>,
    /// Whether a person chose it. Otherwise it is the next planned release.
    pub chosen:     bool,
    /// Set once the item was moved.
    pub moved_at:   Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::{
        ItemRunFacts, PlannedItemState, PullRequestState, derive_item_state, is_shaping_workflow,
    };

    const BUILD: ItemRunFacts = ItemRunFacts {
        shaping:      false,
        active:       false,
        pull_request: None,
        shipped:      false,
    };
    const ACTIVE: ItemRunFacts = ItemRunFacts {
        active: true,
        ..BUILD
    };

    fn shape(pull_request: Option<PullRequestState>) -> ItemRunFacts {
        ItemRunFacts {
            shaping: true,
            pull_request,
            ..BUILD
        }
    }

    fn pull(state: PullRequestState) -> ItemRunFacts {
        ItemRunFacts {
            pull_request: Some(state),
            ..BUILD
        }
    }

    #[test]
    fn an_item_is_as_far_as_the_run_that_is_furthest_behind() {
        use PullRequestState::{Closed, Merged, Open, Unknown};
        let shipped = ItemRunFacts {
            shipped: true,
            ..pull(Merged)
        };
        for (runs, state) in [
            (vec![], PlannedItemState::Planned),
            (vec![shape(None)], PlannedItemState::Shaping),
            // A spec that merged is not the work.
            (vec![shape(Some(Merged))], PlannedItemState::Shaping),
            (vec![shape(None), ACTIVE], PlannedItemState::Building),
            // It failed, or it opened no pull request.
            (vec![BUILD], PlannedItemState::Building),
            (vec![pull(Closed)], PlannedItemState::Building),
            (vec![pull(Open)], PlannedItemState::InReview),
            (vec![pull(Unknown)], PlannedItemState::InReview),
            (vec![pull(Merged), pull(Open)], PlannedItemState::InReview),
            (vec![pull(Merged)], PlannedItemState::Merged),
            (
                vec![shape(Some(Open)), pull(Merged)],
                PlannedItemState::Merged,
            ),
            // An attempt that was dropped does not hold the item back.
            (
                vec![pull(Closed), BUILD, pull(Merged)],
                PlannedItemState::Merged,
            ),
            (vec![pull(Merged), ACTIVE], PlannedItemState::Building),
            (vec![shipped, pull(Merged)], PlannedItemState::Merged),
            (vec![shipped, shipped], PlannedItemState::Released),
        ] {
            assert_eq!(derive_item_state(&runs), state, "{runs:?}");
        }
    }

    #[test]
    fn the_workflows_that_write_about_the_work_are_shaping() {
        for slug in ["brief", "explore", "spec", "architecture"] {
            assert!(is_shaping_workflow(Some(slug)), "{slug}");
        }
        assert!(!is_shaping_workflow(Some("deliver")));
        assert!(!is_shaping_workflow(None));
    }
}
