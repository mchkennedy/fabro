//! Publishing an approved release: whether its pull request has merged, what
//! the merge made of its commit, and the tag and the GitHub Release.
//!
//! Every write looks first and does only what is missing, so publishing can
//! be tried again after it was cut short.

use anyhow::{Context as _, anyhow};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{HttpClient, HttpMethod, HttpResponse, github_headers};

/// Percent-encodes everything in a tag that a URL path would not carry.
fn encoded(tag: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const IN_PATH: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'/')
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(tag, IN_PATH).to_string()
}

/// A pull request, as far as a release depends on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedChange {
    pub open:         bool,
    pub merged_at:    Option<DateTime<Utc>>,
    /// The commit the merge left on the base branch: the merge commit, the
    /// squashed one, or the last rebased one.
    pub merge_commit: Option<String>,
    pub head_commit:  String,
    pub base_branch:  String,
}

/// A commit object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommit {
    pub tree:    String,
    pub parents: Vec<String>,
    pub message: String,
}

/// An annotated tag to create.
#[derive(Debug, Clone, Copy)]
pub struct NewTag<'a> {
    pub name:    &'a str,
    pub commit:  &'a str,
    pub message: &'a str,
}

/// The GitHub Release a tag gets.
#[derive(Debug, Clone, Copy)]
pub struct NewGitHubRelease<'a> {
    pub tag:        &'a str,
    pub body:       &'a str,
    pub prerelease: bool,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
}

/// What moving a branch forward came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastForward {
    Moved,
    /// The branch has commits the target does not.
    NotFastForward,
}

/// What merging into a branch came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The merge commit that was made.
    Merged(String),
    /// The branch already had everything.
    AlreadyMerged,
    /// The two conflict, and a person has to merge them.
    Conflict,
}

/// One repository, reached with a bearer token that may write its contents.
#[derive(Debug, Clone, Copy)]
pub struct ReleasePublisher<'a, C> {
    pub client:   &'a C,
    pub base_url: &'a str,
    pub token:    &'a str,
    pub owner:    &'a str,
    pub repo:     &'a str,
}

impl<C: HttpClient> ReleasePublisher<'_, C> {
    async fn send(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<HttpResponse> {
        let Self {
            base_url,
            owner,
            repo,
            ..
        } = self;
        let url = format!("{base_url}/repos/{owner}/{repo}{path}");
        let auth = format!("Bearer {}", self.token);
        self.client
            .request(method, &url, &github_headers(&auth), body)
            .await
    }

    /// What a status that was not expected means. GitHub's own message says
    /// which permission or rule is in the way.
    fn refused(&self, what: &str, response: &HttpResponse) -> anyhow::Error {
        #[derive(Deserialize)]
        struct Body {
            message: String,
        }
        let message = response
            .json::<Body>()
            .map(|body| format!(": {}", body.message))
            .unwrap_or_default();
        anyhow!(
            "GitHub did not {what} of {}/{} (status {}){message}",
            self.owner,
            self.repo,
            response.status
        )
    }

    pub async fn pull_request(&self, number: u64) -> anyhow::Result<ProposedChange> {
        #[derive(Deserialize)]
        struct Item {
            state:            String,
            #[serde(default)]
            merged_at:        Option<DateTime<Utc>>,
            #[serde(default)]
            merge_commit_sha: Option<String>,
            head:             Object,
            base:             Base,
        }
        #[derive(Deserialize)]
        struct Base {
            #[serde(rename = "ref")]
            branch: String,
        }

        let response = self
            .send(HttpMethod::Get, &format!("/pulls/{number}"), None)
            .await
            .context("Failed to read the pull request")?;
        if response.status != 200 {
            return Err(self.refused(&format!("read pull request #{number}"), &response));
        }
        let item: Item = response
            .json()
            .context("Failed to parse the pull request")?;
        Ok(ProposedChange {
            open:         item.state == "open",
            // GitHub names a trial merge here while the pull request is open.
            merge_commit: item.merged_at.and(item.merge_commit_sha),
            merged_at:    item.merged_at,
            head_commit:  item.head.sha,
            base_branch:  item.base.branch,
        })
    }

    pub async fn commit(&self, sha: &str) -> anyhow::Result<GitCommit> {
        #[derive(Deserialize)]
        struct Item {
            tree:    Object,
            #[serde(default)]
            parents: Vec<Object>,
            message: String,
        }

        let response = self
            .send(HttpMethod::Get, &format!("/git/commits/{sha}"), None)
            .await
            .context("Failed to read a commit")?;
        if response.status != 200 {
            return Err(self.refused(&format!("read commit {sha}"), &response));
        }
        let item: Item = response.json().context("Failed to parse a commit")?;
        Ok(GitCommit {
            tree:    item.tree.sha,
            parents: item.parents.into_iter().map(|parent| parent.sha).collect(),
            message: item.message,
        })
    }

    /// Whether `commit` is `head` or in its history.
    pub async fn is_in_history(&self, commit: &str, head: &str) -> anyhow::Result<bool> {
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
        }

        let response = self
            .send(
                HttpMethod::Get,
                &format!("/compare/{commit}...{head}?per_page=1"),
                None,
            )
            .await
            .context("Failed to compare commits")?;
        if response.status != 200 {
            return Err(self.refused(&format!("compare {commit} with {head}"), &response));
        }
        let comparison: Comparison = response.json().context("Failed to parse the comparison")?;
        Ok(matches!(comparison.status.as_str(), "ahead" | "identical"))
    }

    /// The commit a tag names, through an annotated tag's object, or `None`
    /// when there is no such tag.
    pub async fn tag_commit(&self, tag: &str) -> anyhow::Result<Option<String>> {
        #[derive(Deserialize)]
        struct Named {
            object: Target,
        }
        #[derive(Deserialize)]
        struct Target {
            sha:  String,
            #[serde(rename = "type")]
            kind: String,
        }

        let mut path = format!("/git/ref/tags/{}", encoded(tag));
        // A tag can name a tag.
        for step in 0..5 {
            let response = self
                .send(HttpMethod::Get, &path, None)
                .await
                .context("Failed to read a tag")?;
            if response.status == 404 && step == 0 {
                return Ok(None);
            }
            if response.status != 200 {
                return Err(self.refused(&format!("read tag {tag}"), &response));
            }
            let named: Named = response.json().context("Failed to parse a tag")?;
            if named.object.kind == "commit" {
                return Ok(Some(named.object.sha));
            }
            path = format!("/git/tags/{}", named.object.sha);
        }
        Err(anyhow!("tag {tag} does not lead to a commit"))
    }

    /// Create an annotated tag unless it exists, and return the commit the
    /// tag names afterwards. A tag that exists is never moved.
    pub async fn create_tag(&self, tag: &NewTag<'_>) -> anyhow::Result<String> {
        if let Some(commit) = self.tag_commit(tag.name).await? {
            return Ok(commit);
        }
        let what = format!("create tag {}", tag.name);
        let body = json!({
            "tag": tag.name, "message": tag.message, "object": tag.commit, "type": "commit",
        });
        let response = self
            .send(HttpMethod::Post, "/git/tags", Some(&body))
            .await
            .context("Failed to create a tag")?;
        if response.status != 201 {
            return Err(self.refused(&what, &response));
        }
        let object: Object = response.json().context("Failed to parse the new tag")?;
        let body = json!({ "ref": format!("refs/tags/{}", tag.name), "sha": object.sha });
        let response = self
            .send(HttpMethod::Post, "/git/refs", Some(&body))
            .await
            .context("Failed to create a tag")?;
        // Someone else may have created it meanwhile.
        self.tag_commit(tag.name)
            .await?
            .ok_or_else(|| self.refused(&what, &response))
    }

    /// The commit `branch` is at, or `None` when there is no such branch.
    pub async fn branch_commit(&self, branch: &str) -> anyhow::Result<Option<String>> {
        #[derive(Deserialize)]
        struct Named {
            object: Object,
        }

        let response = self
            .send(
                HttpMethod::Get,
                &format!("/git/ref/heads/{}", encoded(branch)),
                None,
            )
            .await
            .context("Failed to read a branch")?;
        match response.status {
            200 => Ok(Some(
                response
                    .json::<Named>()
                    .context("Failed to parse a branch")?
                    .object
                    .sha,
            )),
            404 => Ok(None),
            _ => Err(self.refused(&format!("read branch {branch}"), &response)),
        }
    }

    /// Create `branch` at `commit` unless it exists, and return the commit the
    /// branch is at afterwards. A branch that exists is never moved.
    pub async fn create_branch(&self, branch: &str, commit: &str) -> anyhow::Result<String> {
        if let Some(at) = self.branch_commit(branch).await? {
            return Ok(at);
        }
        let body = json!({ "ref": format!("refs/heads/{branch}"), "sha": commit });
        let response = self
            .send(HttpMethod::Post, "/git/refs", Some(&body))
            .await
            .context("Failed to create a branch")?;
        // Someone else may have created it meanwhile.
        self.branch_commit(branch)
            .await?
            .ok_or_else(|| self.refused(&format!("create branch {branch}"), &response))
    }

    /// Move `branch` forward to `commit`, which must have the branch's head in
    /// its history. GitHub refuses anything else, and so nothing is lost.
    pub async fn fast_forward(&self, branch: &str, commit: &str) -> anyhow::Result<FastForward> {
        let body = json!({ "sha": commit, "force": false });
        let response = self
            .send(
                HttpMethod::Patch,
                &format!("/git/refs/heads/{}", encoded(branch)),
                Some(&body),
            )
            .await
            .context("Failed to move a branch")?;
        match response.status {
            200 => Ok(FastForward::Moved),
            // GitHub says "Update is not a fast forward".
            422 if response.text().contains("fast forward") => Ok(FastForward::NotFastForward),
            _ => Err(self.refused(&format!("move branch {branch} to {commit}"), &response)),
        }
    }

    /// Merge `commit` into `branch` with a merge commit, as a person would by
    /// merging one branch into another.
    pub async fn merge_into(
        &self,
        branch: &str,
        commit: &str,
        message: &str,
    ) -> anyhow::Result<MergeOutcome> {
        let body = json!({ "base": branch, "head": commit, "commit_message": message });
        let response = self
            .send(HttpMethod::Post, "/merges", Some(&body))
            .await
            .context("Failed to merge")?;
        match response.status {
            201 => Ok(MergeOutcome::Merged(
                response
                    .json::<Object>()
                    .context("Failed to parse the merge")?
                    .sha,
            )),
            204 => Ok(MergeOutcome::AlreadyMerged),
            409 => Ok(MergeOutcome::Conflict),
            _ => Err(self.refused(&format!("merge {commit} into {branch}"), &response)),
        }
    }

    async fn release_of(&self, tag: &str) -> anyhow::Result<Option<ExistingRelease>> {
        let response = self
            .send(
                HttpMethod::Get,
                &format!("/releases/tags/{}", encoded(tag)),
                None,
            )
            .await
            .context("Failed to read a release")?;
        match response.status {
            200 => Ok(Some(
                response.json().context("Failed to parse the release")?,
            )),
            404 => Ok(None),
            _ => Err(self.refused(&format!("read the release of {tag}"), &response)),
        }
    }

    /// Give the tag its GitHub Release, or give the one it has this text: a
    /// build that the tag started can have created it first. The tag must
    /// exist, or GitHub would create it on the default branch.
    pub async fn publish_release(&self, release: &NewGitHubRelease<'_>) -> anyhow::Result<()> {
        let NewGitHubRelease {
            tag,
            body,
            prerelease,
        } = *release;
        let mut wanted = json!({
            "tag_name": tag, "name": tag, "body": body, "draft": false, "prerelease": prerelease,
        });
        let mut found = self.release_of(tag).await?;
        if found.is_none() {
            // `legacy` leaves it to GitHub which release is the latest, so a
            // fix to an older version does not take that place.
            wanted["make_latest"] = json!(if prerelease { "false" } else { "legacy" });
            let response = self
                .send(HttpMethod::Post, "/releases", Some(&wanted))
                .await
                .context("Failed to create a release")?;
            if response.status == 201 {
                return Ok(());
            }
            found = self.release_of(tag).await?;
            if found.is_none() {
                return Err(self.refused(&format!("create the release of {tag}"), &response));
            }
        }
        let Some(found) = found.filter(|found| {
            found.body.as_deref().unwrap_or_default() != body
                || found.draft
                || found.prerelease != prerelease
        }) else {
            return Ok(());
        };
        let response = self
            .send(
                HttpMethod::Patch,
                &format!("/releases/{}", found.id),
                Some(&wanted),
            )
            .await
            .context("Failed to update a release")?;
        if response.status != 200 {
            return Err(self.refused(&format!("update the release of {tag}"), &response));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct ExistingRelease {
    id:         u64,
    #[serde(default)]
    body:       Option<String>,
    #[serde(default)]
    draft:      bool,
    #[serde(default)]
    prerelease: bool,
}

#[cfg(test)]
mod tests {
    use super::{
        FastForward, MergeOutcome, NewGitHubRelease, NewTag, ProposedChange, ReleasePublisher,
    };
    use crate::HttpMethod::{Get, Patch, Post};
    use crate::tests_mock::MockHttpClient;

    const REPO: &str = "/repos/acme/app";
    const RELEASE: NewGitHubRelease<'static> = NewGitHubRelease {
        tag:        "v1.0.0",
        body:       "The first.",
        prerelease: false,
    };
    const TAG: NewTag<'static> = NewTag {
        name:    "v1.0.0",
        commit:  "c1",
        message: "Release 1.0.0 (production)",
    };

    fn publisher(client: &MockHttpClient) -> ReleasePublisher<'_, MockHttpClient> {
        ReleasePublisher {
            client,
            base_url: "https://github.test",
            token: "t",
            owner: "acme",
            repo: "app",
        }
    }

    fn path(rest: &str) -> String {
        format!("{REPO}{rest}")
    }

    #[tokio::test]
    async fn a_pull_request_names_its_merge_commit_only_once_it_has_merged() {
        let pull = |state: &str, merged: &str| {
            format!(
                r#"{{"state":"{state}","merged_at":{merged},"merge_commit_sha":"m1",
                    "head":{{"sha":"h1"}},"base":{{"ref":"main"}}}}"#
            )
        };
        for (state, merged, open, commit) in [
            ("open", "null", true, None),
            ("closed", "null", false, None),
            (
                "closed",
                r#""2026-08-01T00:00:00Z""#,
                false,
                Some("m1".to_string()),
            ),
        ] {
            let client = MockHttpClient::new()
                .on(Get, &path("/pulls/7"), 200, &pull(state, merged))
                .with_req_header("Authorization", "Bearer t");
            let read = publisher(&client).pull_request(7).await.unwrap();
            assert_eq!(read, ProposedChange {
                open,
                merged_at: (merged != "null").then(|| "2026-08-01T00:00:00Z".parse().unwrap()),
                merge_commit: commit,
                head_commit: "h1".to_string(),
                base_branch: "main".to_string(),
            });
        }
    }

    #[tokio::test]
    async fn a_commit_is_in_the_history_of_what_is_ahead_of_it() {
        for (status, expected) in [("ahead", true), ("identical", true), ("diverged", false)] {
            let client = MockHttpClient::new().on(
                Get,
                &path("/compare/c1...m1?per_page=1"),
                200,
                &format!(r#"{{"status":"{status}"}}"#),
            );
            assert_eq!(
                publisher(&client).is_in_history("c1", "m1").await.unwrap(),
                expected,
                "{status}"
            );
        }
    }

    #[tokio::test]
    async fn a_tag_that_exists_is_returned_and_not_moved() {
        let client = MockHttpClient::new()
            .on(
                Get,
                &path("/git/ref/tags/v1.0.0"),
                200,
                r#"{"object":{"type":"tag","sha":"o1"}}"#,
            )
            .on(
                Get,
                &path("/git/tags/o1"),
                200,
                r#"{"object":{"type":"commit","sha":"other"}}"#,
            );
        assert_eq!(publisher(&client).create_tag(&TAG).await.unwrap(), "other");
        assert_eq!(client.request_count(), 2);
    }

    #[tokio::test]
    async fn a_tag_that_github_refuses_says_why() {
        let client = MockHttpClient::new()
            .on(Get, &path("/git/ref/tags/v1.0.0"), 404, "{}")
            .on(Post, &path("/git/tags"), 201, r#"{"sha":"o1"}"#)
            .with_req_body(
                r#"{"tag":"v1.0.0","message":"Release 1.0.0 (production)","object":"c1","type":"commit"}"#,
            )
            .on(
                Post,
                &path("/git/refs"),
                422,
                r#"{"message":"Repository rule violations found"}"#,
            )
            .with_req_body(r#"{"ref":"refs/tags/v1.0.0","sha":"o1"}"#);
        let err = publisher(&client).create_tag(&TAG).await.unwrap_err();
        assert!(
            err.to_string().contains("Repository rule violations found"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_branch_is_created_once_and_never_moved() {
        let client = MockHttpClient::new()
            .on(Get, &path("/git/ref/heads/next"), 404, "{}")
            .once()
            .on(Post, &path("/git/refs"), 201, "{}")
            .with_req_body(r#"{"ref":"refs/heads/next","sha":"c1"}"#)
            .on(
                Get,
                &path("/git/ref/heads/next"),
                200,
                r#"{"object":{"sha":"c1"}}"#,
            );
        assert_eq!(
            publisher(&client)
                .create_branch("next", "c1")
                .await
                .unwrap(),
            "c1"
        );

        let there = MockHttpClient::new().on(
            Get,
            &path("/git/ref/heads/next"),
            200,
            r#"{"object":{"sha":"other"}}"#,
        );
        assert_eq!(
            publisher(&there).create_branch("next", "c1").await.unwrap(),
            "other"
        );
        assert_eq!(there.request_count(), 1);
    }

    #[tokio::test]
    async fn a_branch_moves_forward_only() {
        let moved = MockHttpClient::new()
            .on(Patch, &path("/git/refs/heads/next"), 200, "{}")
            .with_req_body(r#"{"sha":"m1","force":false}"#);
        assert_eq!(
            publisher(&moved).fast_forward("next", "m1").await.unwrap(),
            FastForward::Moved
        );
        let refused = MockHttpClient::new().on(
            Patch,
            &path("/git/refs/heads/next"),
            422,
            r#"{"message":"Update is not a fast forward"}"#,
        );
        assert_eq!(
            publisher(&refused)
                .fast_forward("next", "m1")
                .await
                .unwrap(),
            FastForward::NotFastForward
        );
        let protected = MockHttpClient::new().on(
            Patch,
            &path("/git/refs/heads/next"),
            422,
            r#"{"message":"Protected branch update failed"}"#,
        );
        let err = publisher(&protected)
            .fast_forward("next", "m1")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Protected branch"), "{err}");
    }

    #[tokio::test]
    async fn a_merge_says_whether_it_was_made() {
        for (status, body, expected) in [
            (
                201,
                r#"{"sha":"mb"}"#,
                MergeOutcome::Merged("mb".to_string()),
            ),
            (204, "", MergeOutcome::AlreadyMerged),
            (
                409,
                r#"{"message":"Merge conflict"}"#,
                MergeOutcome::Conflict,
            ),
        ] {
            let client = MockHttpClient::new()
                .on(Post, &path("/merges"), status, body)
                .with_req_body(r#"{"base":"next","head":"m1","commit_message":"Level"}"#);
            assert_eq!(
                publisher(&client)
                    .merge_into("next", "m1", "Level")
                    .await
                    .unwrap(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn a_release_is_created_once_and_gets_the_approved_text() {
        let created = MockHttpClient::new()
            .on(Get, &path("/releases/tags/v1.0.0"), 404, "{}")
            .on(Post, &path("/releases"), 201, "{}")
            .with_req_body(
                r#"{"tag_name":"v1.0.0","name":"v1.0.0","body":"The first.","draft":false,
                    "prerelease":false,"make_latest":"legacy"}"#,
            );
        publisher(&created).publish_release(&RELEASE).await.unwrap();

        let there = MockHttpClient::new().on(
            Get,
            &path("/releases/tags/v1.0.0"),
            200,
            r#"{"id":9,"body":"The first."}"#,
        );
        publisher(&there).publish_release(&RELEASE).await.unwrap();
        assert_eq!(there.request_count(), 1);

        let generated = MockHttpClient::new()
            .on(
                Get,
                &path("/releases/tags/v1.0.0"),
                200,
                r#"{"id":9,"body":"Generated"}"#,
            )
            .on(Patch, &path("/releases/9"), 200, "{}")
            .with_req_body(
                r#"{"tag_name":"v1.0.0","name":"v1.0.0","body":"The first.","draft":false,
                    "prerelease":false}"#,
            );
        publisher(&generated)
            .publish_release(&RELEASE)
            .await
            .unwrap();
        assert_eq!(generated.request_count(), 2);
    }
}
