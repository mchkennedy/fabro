//! Releases cut from an integration branch, and how they reach the default
//! branch.
//!
//! A track whose `branch` is not the project's default branch cuts its
//! releases from that standing branch. After such a release is published, a
//! pull request from the released commit to the default branch lands it: the
//! release has not reached the default branch until that pull request merges.
//! Afterwards the integration branch is brought level with the default
//! branch, so that the next landing carries only the next release.

use serde::{Deserialize, Serialize};

use crate::{PlannedItemKey, ReleaseChangePullRequest, ReleasePullRequest};

/// The prefix of the branches landing pull requests are opened from, one per
/// release, at the released commit.
pub const LANDING_BRANCH_PREFIX: &str = "fabro/land/";

/// The branch a landing pull request for `tag` is opened from.
#[must_use]
pub fn landing_branch(tag: &str) -> String {
    format!("{LANDING_BRANCH_PREFIX}{tag}")
}

/// The landing pull request Fabro opened for a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandingPullRequest {
    pub number: u64,
    pub url:    String,
}

/// Where the landing of a release cut from an integration branch is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseLanding {
    /// The integration branch the release was cut from.
    pub branch:       String,
    /// The branch it lands on: the project's default branch.
    pub into:         String,
    pub state:        ReleaseLandingState,
    /// The landing pull request, once it is opened.
    pub pull_request: Option<ReleasePullRequest>,
    /// How the integration branch is brought level after the landing, once
    /// the pull request has merged.
    pub level:        Option<ReleaseLevel>,
    /// What keeps the release from landing, for a person to act on.
    pub problem:      Option<String>,
}

/// How far a release is on its way to the default branch.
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
pub enum ReleaseLandingState {
    /// Published, and its landing pull request is not open yet.
    NotOpened,
    /// The landing pull request waits for its merge.
    Open,
    /// The landing pull request was closed without merging.
    Closed,
    /// On the default branch; the integration branch is not level with it
    /// yet.
    Merged,
    /// On the default branch, with the integration branch level.
    Landed,
}

impl ReleaseLandingState {
    /// Whether the release has reached the default branch.
    #[must_use]
    pub fn is_on_default_branch(self) -> bool {
        matches!(self, Self::Merged | Self::Landed)
    }
}

/// How the integration branch is brought level with the default branch after
/// a landing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseLevel {
    pub method:  LevelMethod,
    /// Why it could not be done, for a person to do by hand.
    pub problem: Option<String>,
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
pub enum LevelMethod {
    /// The integration branch is moved to the default branch's head: the
    /// landing kept the released commit and nothing merged into the
    /// integration branch since.
    FastForward,
    /// The default branch is merged into the integration branch: the landing
    /// was squashed or rebased, or work merged into the integration branch
    /// after the cut.
    MergeBack,
    /// Nothing to do: the integration branch already had the landing, or it
    /// no longer exists.
    None,
}

/// What GitHub says after a landing, which decides how the integration
/// branch is brought level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelFacts {
    /// Whether the integration branch still exists.
    pub branch_exists:      bool,
    /// Whether the integration branch already has the commit the landing
    /// left on the default branch.
    pub branch_has_landing: bool,
    /// Whether the integration branch's head is in the default branch's
    /// history, so that moving it there loses nothing.
    pub branch_is_behind:   bool,
}

/// How to bring the integration branch level after a landing.
///
/// Fabro does not ask the repository which merge methods it allows: it looks
/// at what the merge did. A merge commit or a fast-forward keeps the released
/// commit, and the integration branch is then an ancestor of the default
/// branch unless more work merged into it since the cut; it is fast-forwarded.
/// A squash or a rebase leaves a different commit for the same changes, and
/// later work cannot be moved over; then the default branch is merged into the
/// integration branch.
#[must_use]
pub fn level_method(facts: LevelFacts) -> LevelMethod {
    if !facts.branch_exists || facts.branch_has_landing {
        LevelMethod::None
    } else if facts.branch_is_behind {
        LevelMethod::FastForward
    } else {
        LevelMethod::MergeBack
    }
}

/// How far an integration branch and the default branch have moved apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchDivergence {
    pub branch:         String,
    pub default_branch: String,
    /// Whether the integration branch exists on GitHub.
    pub exists:         bool,
    /// Commits on the integration branch that the default branch does not
    /// have: what is waiting to be released or to land.
    pub ahead_by:       u32,
    /// Commits on the default branch that the integration branch does not
    /// have: changes merged there directly, which make the next landing
    /// conflict.
    pub behind_by:      u32,
}

/// A planned item whose pull request merged into another branch than the one
/// its release is cut from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrongBranchItem {
    pub key:          PlannedItemKey,
    pub pull_request: ReleaseChangePullRequest,
    /// The branch it merged into.
    pub merged_into:  String,
    /// The branch it should have merged into.
    pub expected:     String,
}

#[cfg(test)]
mod tests {
    use super::{LevelFacts, LevelMethod, landing_branch, level_method};

    #[test]
    fn the_branch_is_brought_level_by_what_the_landing_did() {
        let facts = |branch_exists, branch_has_landing, branch_is_behind| LevelFacts {
            branch_exists,
            branch_has_landing,
            branch_is_behind,
        };
        // A merge commit, and nothing merged into the integration branch since.
        assert_eq!(
            level_method(facts(true, false, true)),
            LevelMethod::FastForward
        );
        // A squash, or later work on the integration branch.
        assert_eq!(
            level_method(facts(true, false, false)),
            LevelMethod::MergeBack
        );
        // Done already, by hand or by an earlier round.
        assert_eq!(level_method(facts(true, true, false)), LevelMethod::None);
        assert_eq!(level_method(facts(false, false, false)), LevelMethod::None);
        assert_eq!(landing_branch("v1.4.0"), "fabro/land/v1.4.0");
    }
}
