//! What a release contains.

use chrono::{DateTime, Utc};
use fabro_types::RunId;
use serde::{Deserialize, Serialize};

use crate::{BranchDivergence, ReleaseReference, ReleaseTrack};

/// One change in a release: a commit on the branch's first-parent line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChange {
    pub commit:       String,
    pub title:        String,
    pub author:       ReleaseChangeAuthor,
    pub committed_at: Option<DateTime<Utc>>,
    pub pull_request: Option<ReleaseChangePullRequest>,
    /// The Fabro run that opened the pull request.
    pub run:          Option<ReleaseChangeRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChangeAuthor {
    pub name:  String,
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChangePullRequest {
    pub number: u64,
    pub url:    String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChangeRun {
    pub id:              RunId,
    pub title:           String,
    pub workflow:        Option<String>,
    /// What the run cost, when that is known.
    pub cost_usd_micros: Option<u64>,
}

/// The changes between two commits, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChangeList {
    pub data:      Vec<ReleaseChange>,
    /// Whether older commits were left out.
    pub truncated: bool,
}

/// What is on a track's branch and in none of its releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreleasedChanges {
    pub track:             ReleaseTrack,
    pub branch:            String,
    pub base_tag:          Option<String>,
    pub base_commit:       Option<String>,
    pub head_commit:       Option<String>,
    pub suggested_version: String,
    /// The release to promote next, on a track that promotes from another.
    pub candidate:         Option<ReleaseReference>,
    pub changes:           ReleaseChangeList,
    /// How far the track's integration branch and the default branch have
    /// moved apart; `None` on a track cut from the default branch.
    pub divergence:        Option<BranchDivergence>,
}

/// A change as it is stored: what Git and GitHub say, which does not change.
/// The run that opened its pull request is looked up when it is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedChange {
    pub commit:       String,
    pub title:        String,
    pub author:       ReleaseChangeAuthor,
    pub committed_at: Option<DateTime<Utc>>,
    pub pull_request: Option<u64>,
}

/// What a commit message says about its change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMessage {
    pub title:        String,
    pub pull_request: Option<u64>,
}

/// Read a commit message as the release workflow's inventory does: a merge
/// commit GitHub made names its pull request in the first line and has the
/// pull request's title in the next one, and a squash merge ends its first
/// line with `(#142)`.
#[must_use]
pub fn describe_commit(message: &str) -> CommitMessage {
    let mut lines = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or("(no message)");
    if let Some(rest) = first.strip_prefix("Merge pull request #") {
        if let Some(number) = rest
            .split_once(' ')
            .and_then(|(number, _)| number.parse().ok())
        {
            return CommitMessage {
                title:        lines.next().unwrap_or(first).to_string(),
                pull_request: Some(number),
            };
        }
    }
    let squashed = first
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once("(#"))
        .and_then(|(_, number)| number.parse().ok());
    CommitMessage {
        title:        first.to_string(),
        pull_request: squashed,
    }
}

/// Whether a commit is a release's own, which the release workflow made to
/// keep the changelog and the version in the repository, or the merge of the
/// pull request it opened with that commit, or what landing a release from an
/// integration branch left: the merge of its landing pull request, that pull
/// request squashed, and the merge of the default branch back into the
/// integration branch.
#[must_use]
pub fn is_release_commit(message: &str) -> bool {
    let mut lines = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next();
    let landing = first.is_some_and(|first| {
        let squashed = first.starts_with("Land release ") && first.ends_with(')');
        let merged_back = first.starts_with("Merge ") && first.contains(" after landing ");
        squashed || merged_back
    });
    let merge = first
        .and_then(|first| first.strip_prefix("Merge pull request #"))
        .and_then(|rest| rest.split_once(" from "))
        .and_then(|(_, branch)| branch.split_once('/'))
        .is_some_and(|(_, branch)| {
            branch.starts_with("fabro/release/") || branch.starts_with(crate::LANDING_BRANCH_PREFIX)
        });
    landing
        || merge
        || lines
            .next_back()
            .is_some_and(|last| last.starts_with("Fabro-Release: "))
}

#[cfg(test)]
mod tests {
    use super::{describe_commit, is_release_commit};

    #[test]
    fn a_release_does_not_list_its_own_commit() {
        for (message, expected) in [
            ("Release 1.4.0\n\nFaster.\n\nFabro-Release: v1.4.0\n", true),
            (
                "Release v1.4.0 (#9)\n\nFaster.\n\nFabro-Release: v1.4.0",
                true,
            ),
            (
                "Merge pull request #9 from acme/fabro/release/v1.4.0\n\nRelease v1.4.0",
                true,
            ),
            (
                "Merge pull request #9 from acme/release/v1.4.0\n\nRelease",
                false,
            ),
            (
                "Merge pull request #10 from acme/fabro/land/v1.4.0\n\nLand v1.4.0",
                true,
            ),
            (
                "Land release v1.4.0 on main (#10)\n\nOpened by Fabro.",
                true,
            ),
            ("Merge main into next after landing v1.4.0", true),
            ("Land release notes in the docs", false),
            ("Read the trailer\n\nFabro-Release: is it\n\nMore.", false),
            ("Release 1.4.0", false),
        ] {
            assert_eq!(is_release_commit(message), expected, "{message}");
        }
    }

    #[test]
    fn a_commit_message_gives_the_title_and_the_pull_request() {
        let cases = [
            (
                "Merge pull request #142 from acme/sso\n\nAdd single sign-on\n",
                "Add single sign-on",
                Some(142),
            ),
            (
                "Merge pull request #142 from acme/sso",
                "Merge pull request #142 from acme/sso",
                Some(142),
            ),
            (
                "Add sign-on (#7)\n\nDetails (#8)",
                "Add sign-on (#7)",
                Some(7),
            ),
            ("Fix typo", "Fix typo", None),
            ("Follow up on (#7) again", "Follow up on (#7) again", None),
            ("Mention (#x)", "Mention (#x)", None),
            ("", "(no message)", None),
        ];
        for (message, title, pull_request) in cases {
            let described = describe_commit(message);
            assert_eq!(described.title, title);
            assert_eq!(described.pull_request, pull_request, "{message}");
        }
    }
}
