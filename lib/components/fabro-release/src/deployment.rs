//! Where releases are deployed, worked out from the deployments GitHub knows.
//!
//! Fabro does not deploy. A deployment says which commit someone put on a
//! target (a GitHub environment), and its statuses say how that went. What
//! runs on a target now is the deployment that succeeded there last, unless
//! it was made inactive since.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use fabro_types::RunId;
use serde::{Deserialize, Serialize};

use crate::{ReleaseRun, ReleaseTrackId};

/// Another release, as a release names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseReference {
    /// The record's id, or the tag of a release without a record.
    pub id:       String,
    pub track_id: ReleaseTrackId,
    pub version:  String,
    pub tag:      String,
}

/// Where a deployment is.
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
pub enum DeploymentState {
    /// It did not get there yet.
    InProgress,
    /// It is what runs on the target.
    Current,
    /// Another deployment succeeded on the target after it.
    Replaced,
    /// It was made inactive, and nothing took its place.
    Inactive,
    /// It never succeeded.
    Failed,
}

/// How a deployment was tied to a release.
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
pub enum DeploymentMatch {
    /// It was made for the release's tag.
    Tag,
    /// It was made for the commit the release's tag is on.
    Commit,
}

/// What ran on a target before or after a deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployedRevision {
    pub commit:      String,
    /// The release it was of; `None` for a commit that is no release.
    pub release:     Option<ReleaseReference>,
    pub deployed_at: DateTime<Utc>,
}

/// A deployment of a release to a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseDeployment {
    /// GitHub's id of the deployment.
    pub id:          u64,
    /// The GitHub environment.
    pub target:      String,
    pub state:       DeploymentState,
    pub matched_by:  DeploymentMatch,
    pub commit:      String,
    pub created_at:  DateTime<Utc>,
    /// When it succeeded, and so since when it runs there.
    pub deployed_at: Option<DateTime<Utc>>,
    /// When it stopped being what runs there.
    pub ended_at:    Option<DateTime<Utc>>,
    /// What ran there before it.
    pub replaced:    Option<DeployedRevision>,
    /// What took its place.
    pub replaced_by: Option<DeployedRevision>,
    /// Where it can be seen running.
    pub url:         Option<String>,
    /// Where its output is.
    pub log_url:     Option<String>,
}

/// Why nothing is known about deployments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentsUnavailable {
    pub code:   DeploymentsUnavailableCode,
    pub detail: String,
}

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
pub enum DeploymentsUnavailableCode {
    /// The server's GitHub credentials may not read deployments.
    MissingPermission,
    /// GitHub could not be read.
    GithubError,
}

/// The deployments of a release. When `unavailable` is set, `data` has what
/// was known before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseDeployments {
    pub unavailable: Option<DeploymentsUnavailable>,
    /// Whether the repository has older deployments that were not read.
    pub truncated:   bool,
    pub data:        Vec<ReleaseDeployment>,
}

/// Where a rollback is, worked out from its run.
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
pub enum RollbackStatus {
    InProgress,
    /// The run waits for a person to say whether to roll back.
    WaitingForApproval,
    /// The run opened a pull request that takes the release's changes out.
    RevertProposed,
    /// The project's rollback command succeeded.
    RolledBack,
    /// The run ended without rolling back, or was deleted.
    Failed,
}

/// The pull request a rollback opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackPullRequest {
    pub number: u64,
    pub url:    String,
}

/// A run that rolls a release back to an earlier one of its track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRollback {
    pub run_id:        RunId,
    pub to:            ReleaseReference,
    /// The track's deploy target when it was started.
    pub deploy_target: Option<String>,
    pub status:        RollbackStatus,
    pub pull_request:  Option<RollbackPullRequest>,
    /// `None` when the run was deleted.
    pub run:           Option<ReleaseRun>,
    pub started_by:    fabro_types::Principal,
    pub created_at:    DateTime<Utc>,
}

// -- Working out what runs where --------------------------------------------

/// What GitHub says about a deployment at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedState {
    Success,
    Inactive,
    Failure,
    /// Anything before an outcome.
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedStatus {
    pub state:   ObservedState,
    pub at:      DateTime<Utc>,
    pub url:     Option<String>,
    pub log_url: Option<String>,
}

/// A deployment as GitHub has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedDeployment {
    pub id:         u64,
    pub target:     String,
    /// The tag it was made for, when it was made for one.
    pub tag:        Option<String>,
    pub commit:     String,
    pub created_at: DateTime<Utc>,
    /// In the order of their times.
    pub statuses:   Vec<ObservedStatus>,
}

impl ObservedDeployment {
    fn deployed_at(&self) -> Option<DateTime<Utc>> {
        self.statuses
            .iter()
            .find(|status| status.state == ObservedState::Success)
            .map(|status| status.at)
    }

    fn latest(&self) -> Option<&ObservedStatus> {
        self.statuses.last()
    }

    fn last_url(&self, url: impl Fn(&ObservedStatus) -> Option<&String>) -> Option<String> {
        self.statuses.iter().rev().find_map(url).cloned()
    }
}

/// A deployment placed among the others of its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedDeployment {
    pub observed:    ObservedDeployment,
    pub state:       DeploymentState,
    pub deployed_at: Option<DateTime<Utc>>,
    pub ended_at:    Option<DateTime<Utc>>,
    pub url:         Option<String>,
    pub log_url:     Option<String>,
    /// The index of the deployment that ran on the target before this one.
    pub replaced:    Option<usize>,
    /// The index of the one that took its place.
    pub replaced_by: Option<usize>,
}

/// Targets are the same in any letter case, as GitHub has them.
#[must_use]
pub fn is_same_target(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Work out what each deployment replaced and what replaced it. The indexes
/// of the result are into the result, which is newest first.
///
/// Deployments of a target follow each other by the time they succeeded, and
/// not by the time they were made: one that was slow took the place of one
/// that was quicker.
#[must_use]
pub fn place_deployments(mut observed: Vec<ObservedDeployment>) -> Vec<PlacedDeployment> {
    observed.sort_by_key(|deployment| std::cmp::Reverse((deployment.created_at, deployment.id)));
    let mut placed = observed
        .into_iter()
        .map(|observed| PlacedDeployment {
            state: DeploymentState::InProgress,
            deployed_at: observed.deployed_at(),
            ended_at: None,
            url: observed.last_url(|status| status.url.as_ref()),
            log_url: observed.last_url(|status| status.log_url.as_ref()),
            replaced: None,
            replaced_by: None,
            observed,
        })
        .collect::<Vec<_>>();

    let mut by_target = HashMap::<String, Vec<usize>>::new();
    for (index, deployment) in placed.iter().enumerate() {
        if deployment.deployed_at.is_some() {
            by_target
                .entry(deployment.observed.target.to_lowercase())
                .or_default()
                .push(index);
        }
    }
    for line in by_target.values_mut() {
        line.sort_by_key(|index| (placed[*index].deployed_at, placed[*index].observed.id));
        for pair in line.windows(2) {
            let (before, after) = (pair[0], pair[1]);
            placed[after].replaced = Some(before);
            placed[before].replaced_by = Some(after);
            placed[before].ended_at = placed[after].deployed_at;
        }
    }

    for deployment in &mut placed {
        let latest = deployment.observed.latest();
        let state = latest.map(|status| status.state);
        deployment.state = match (deployment.deployed_at, state) {
            (Some(_), _) if deployment.replaced_by.is_some() => DeploymentState::Replaced,
            (Some(_), Some(ObservedState::Inactive)) => {
                deployment.ended_at = latest.map(|status| status.at);
                DeploymentState::Inactive
            }
            (Some(_), _) => DeploymentState::Current,
            (None, Some(ObservedState::Failure)) => DeploymentState::Failed,
            (None, Some(ObservedState::Inactive)) => DeploymentState::Inactive,
            (None, _) => DeploymentState::InProgress,
        };
    }
    placed
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeZone as _, Utc};

    use super::{
        DeploymentState, ObservedDeployment, ObservedState, ObservedStatus, PlacedDeployment,
        is_same_target, place_deployments,
    };

    fn at(minute: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_766_000_000 + minute * 60, 0).unwrap()
    }

    fn deployment(
        id: u64,
        target: &str,
        created: i64,
        statuses: &[(ObservedState, i64)],
    ) -> ObservedDeployment {
        ObservedDeployment {
            id,
            target: target.to_string(),
            tag: None,
            commit: format!("{id:040x}"),
            created_at: at(created),
            statuses: statuses
                .iter()
                .map(|(state, minute)| ObservedStatus {
                    state:   *state,
                    at:      at(*minute),
                    url:     Some(format!("https://{id}.example.com")),
                    log_url: None,
                })
                .collect(),
        }
    }

    fn of(placed: &[PlacedDeployment], id: u64) -> &PlacedDeployment {
        placed
            .iter()
            .find(|placed| placed.observed.id == id)
            .unwrap()
    }

    fn id_at(placed: &[PlacedDeployment], index: Option<usize>) -> Option<u64> {
        index.map(|index| placed[index].observed.id)
    }

    use ObservedState::{Failure, Inactive, Pending, Success};

    #[test]
    fn the_last_success_runs_and_the_one_before_it_was_replaced() {
        let placed = place_deployments(vec![
            // GitHub makes the earlier one inactive by itself.
            deployment(1, "production", 0, &[
                (Pending, 0),
                (Success, 1),
                (Inactive, 11),
            ]),
            deployment(2, "Production", 10, &[(Success, 11)]),
            deployment(3, "production", 20, &[(Failure, 21)]),
            deployment(4, "production", 30, &[]),
            deployment(5, "staging", 40, &[(Success, 41)]),
        ]);
        let first = of(&placed, 1);
        assert_eq!(first.state, DeploymentState::Replaced);
        assert_eq!(id_at(&placed, first.replaced_by), Some(2));
        assert_eq!(
            (first.deployed_at, first.ended_at),
            (Some(at(1)), Some(at(11)))
        );
        let second = of(&placed, 2);
        assert_eq!(second.state, DeploymentState::Current);
        assert_eq!(id_at(&placed, second.replaced), Some(1));
        assert_eq!(second.url.as_deref(), Some("https://2.example.com"));
        assert_eq!(of(&placed, 3).state, DeploymentState::Failed);
        assert_eq!(of(&placed, 4).state, DeploymentState::InProgress);
        assert_eq!(of(&placed, 5).state, DeploymentState::Current);
        assert_eq!(of(&placed, 5).replaced, None);
    }

    #[test]
    fn the_order_is_the_order_of_success() {
        // The first one was slower than the second.
        let placed = place_deployments(vec![
            deployment(1, "production", 0, &[(Success, 30)]),
            deployment(2, "production", 10, &[(Success, 11)]),
        ]);
        assert_eq!(of(&placed, 1).state, DeploymentState::Current);
        assert_eq!(of(&placed, 2).state, DeploymentState::Replaced);
    }

    #[test]
    fn nothing_runs_where_the_last_one_was_taken_down() {
        let placed = place_deployments(vec![
            deployment(1, "production", 0, &[(Success, 1), (Inactive, 11)]),
            deployment(2, "production", 10, &[(Success, 11), (Inactive, 20)]),
        ]);
        assert_eq!(of(&placed, 1).state, DeploymentState::Replaced);
        let last = of(&placed, 2);
        assert_eq!(last.state, DeploymentState::Inactive);
        assert_eq!(last.ended_at, Some(at(20)));
    }

    #[test]
    fn a_target_is_the_same_in_any_letter_case() {
        assert!(is_same_target("Production", "production"));
        assert!(!is_same_target("production", "production-eu"));
    }
}
