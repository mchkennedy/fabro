//! A release's status, derived from facts on each request.

use fabro_types::RunStatus;
use serde::{Deserialize, Serialize};

/// Where a release is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ReleaseStatus {
    /// Not cut yet.
    Planned,
    /// The release run is active.
    InProgress,
    /// The release run waits for a person's answer.
    WaitingForApproval,
    /// The release was approved, and its tag follows the merge of the pull
    /// request its run opened.
    Approved,
    /// The release run ended and there is no tag.
    Failed,
    /// The tag is on GitHub.
    Published,
    /// The tag is on GitHub, and it is what runs on the deploy target of its
    /// track.
    Deployed,
    Cancelled,
}

impl ReleaseStatus {
    /// Whether the release is out. One that is deployed is published too.
    #[must_use]
    pub fn is_published(self) -> bool {
        matches!(self, Self::Published | Self::Deployed)
    }
}

/// The facts a status is derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseFacts {
    /// `cancelled_at_ms` is set.
    pub cancelled:  bool,
    /// The release's tag exists on GitHub.
    pub tag_exists: bool,
    /// The release is what runs on the deploy target of its track. False on a
    /// track without one, and when GitHub's deployments cannot be read.
    pub deployed:   bool,
    /// The release run opened a pull request with the approved release, and
    /// its merge can still publish it.
    pub approved:   bool,
    /// The status of the release run. `None` when the release was not cut,
    /// or its run was deleted.
    pub run:        Option<RunStatus>,
}

/// The status `facts` add up to. The tag comes first: a published release is
/// published whatever its record or its run says. A run that ended well
/// without a tag did not publish either, so it is a failure, unless a merge
/// is what publishes the release.
#[must_use]
pub fn derive_status(facts: ReleaseFacts) -> ReleaseStatus {
    if facts.tag_exists {
        return if facts.deployed {
            ReleaseStatus::Deployed
        } else {
            ReleaseStatus::Published
        };
    }
    if facts.cancelled {
        return ReleaseStatus::Cancelled;
    }
    match facts.run {
        None => ReleaseStatus::Planned,
        Some(RunStatus::Blocked { .. }) => ReleaseStatus::WaitingForApproval,
        Some(run) if run.is_active() => ReleaseStatus::InProgress,
        Some(RunStatus::Succeeded { .. }) if facts.approved => ReleaseStatus::Approved,
        Some(_) => ReleaseStatus::Failed,
    }
}

#[cfg(test)]
mod tests {
    use fabro_types::{BlockedReason, FailureReason, PendingReason, RunStatus, SuccessReason};

    use super::{ReleaseFacts, ReleaseStatus, derive_status};

    fn status(cancelled: bool, tag_exists: bool, run: Option<RunStatus>) -> ReleaseStatus {
        derive_status(ReleaseFacts {
            cancelled,
            tag_exists,
            deployed: false,
            approved: false,
            run,
        })
    }

    const BLOCKED: RunStatus = RunStatus::Blocked {
        blocked_reason: BlockedReason::HumanInputRequired,
    };
    const FAILED: RunStatus = RunStatus::Failed {
        reason: FailureReason::WorkflowError,
    };

    #[test]
    fn no_run_is_planned() {
        assert_eq!(status(false, false, None), ReleaseStatus::Planned);
    }

    #[test]
    fn an_active_run_is_in_progress() {
        for run in [
            RunStatus::Submitted,
            RunStatus::Pending {
                reason: PendingReason::ApprovalRequired,
            },
            RunStatus::Runnable,
            RunStatus::Starting,
            RunStatus::Running,
            RunStatus::Paused { prior_block: None },
        ] {
            assert_eq!(
                status(false, false, Some(run)),
                ReleaseStatus::InProgress,
                "{run:?}"
            );
        }
    }

    #[test]
    fn a_blocked_run_waits_for_approval() {
        assert_eq!(
            status(false, false, Some(BLOCKED)),
            ReleaseStatus::WaitingForApproval
        );
    }

    #[test]
    fn a_run_that_ended_without_a_tag_failed() {
        for run in [
            FAILED,
            RunStatus::Failed {
                reason: FailureReason::Cancelled,
            },
            RunStatus::Dead,
            RunStatus::Succeeded {
                reason: SuccessReason::Completed,
            },
        ] {
            assert_eq!(
                status(false, false, Some(run)),
                ReleaseStatus::Failed,
                "{run:?}"
            );
        }
    }

    #[test]
    fn an_approved_release_waits_for_its_merge_until_it_is_tagged_or_cancelled() {
        let status = |cancelled, tag_exists, run| {
            derive_status(ReleaseFacts {
                cancelled,
                tag_exists,
                deployed: false,
                approved: true,
                run: Some(run),
            })
        };
        let succeeded = RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        };
        assert_eq!(status(false, false, succeeded), ReleaseStatus::Approved);
        assert_eq!(status(false, true, succeeded), ReleaseStatus::Published);
        assert_eq!(status(true, false, succeeded), ReleaseStatus::Cancelled);
        // Cut again, the new run decides.
        assert_eq!(
            status(false, false, RunStatus::Running),
            ReleaseStatus::InProgress
        );
        assert_eq!(status(false, false, FAILED), ReleaseStatus::Failed);
    }

    #[test]
    fn a_tag_is_published_whatever_else_is_true() {
        for run in [None, Some(BLOCKED), Some(FAILED), Some(RunStatus::Running)] {
            for cancelled in [false, true] {
                assert_eq!(
                    status(cancelled, true, run),
                    ReleaseStatus::Published,
                    "{run:?}"
                );
            }
        }
    }

    #[test]
    fn a_published_release_that_runs_on_its_target_is_deployed() {
        let status = |tag_exists, run| {
            derive_status(ReleaseFacts {
                cancelled: false,
                tag_exists,
                deployed: true,
                approved: false,
                run,
            })
        };
        assert_eq!(status(true, None), ReleaseStatus::Deployed);
        assert_eq!(status(true, Some(FAILED)), ReleaseStatus::Deployed);
        // Its commit may run there before it is a release.
        assert_eq!(status(false, None), ReleaseStatus::Planned);
        assert_eq!(
            status(false, Some(BLOCKED)),
            ReleaseStatus::WaitingForApproval
        );
        assert!(ReleaseStatus::Deployed.is_published());
        assert!(!ReleaseStatus::Approved.is_published());
    }

    #[test]
    fn a_cancelled_release_without_a_tag_is_cancelled() {
        assert_eq!(status(true, false, None), ReleaseStatus::Cancelled);
        assert_eq!(status(true, false, Some(FAILED)), ReleaseStatus::Cancelled);
    }
}
