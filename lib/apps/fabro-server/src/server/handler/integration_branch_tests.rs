//! Tracks cut from an integration branch, and how their releases land on the
//! default branch.

use axum::body::Body;
use axum::http::{Request, header};
use chrono::{DateTime, TimeDelta};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::release_fixture::{Fixture, code, fixture, text};
use super::*;
use crate::server::releases::schedule;
use crate::test_support::issue_test_github_user_token;

const TRACK: &str = "/projects/app/release-tracks/production";

fn now() -> DateTime<Utc> {
    Utc::now()
}

/// The production track with `change`, as `token`'s user, or as the dev-token
/// user when `token` is `None`.
async fn change_track(
    fixture: &Fixture,
    token: Option<&str>,
    change: Value,
    expected: StatusCode,
) -> Value {
    let track = fixture.get("/release-tracks/production").await;
    let mut body = json!({
        "name": "Production", "tag_prefix": "v", "version_scheme": "semver", "workflow": "release",
    });
    body.as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    let mut request = Request::put(format!("/api/v1{TRACK}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::IF_MATCH,
            format!("\"{}\"", text(&track["revision"])),
        );
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = fixture
        .app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    fabro_test::expect_axum_json(response, expected, "PUT track").await
}

async fn flags(fixture: &Fixture, token: Option<&str>) -> Vec<String> {
    let mut request = Request::get("/api/v1/auth/me");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = fixture
        .app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let me = fabro_test::expect_axum_json(response, StatusCode::OK, "auth/me").await;
    serde_json::from_value(me["flags"].clone()).unwrap()
}

async fn round(fixture: &Fixture, at: DateTime<Utc>) {
    schedule::run_round(Arc::clone(&fixture.state), at).await;
}

/// A project whose production track cuts from `next`, made from `main` at
/// `v1.0.0`, which is out. Returns the commit `v1.0.0` is at.
async fn on_next(fixture: &Fixture) -> String {
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    github.release("v1.0.0");
    change_track(fixture, None, json!({"branch": "next"}), StatusCode::OK).await;
    github.take_written();
    first
}

/// Cut a release of `next` and publish it as its run would, at the head of
/// `next`. Returns the release and the commit it was released at.
async fn publish(fixture: &Fixture, at: DateTime<Utc>) -> (String, String) {
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]).to_string();
    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    let released = text(&cut["head_sha"]).to_string();
    fixture.github.tag(text(&cut["tag"]), &released);
    fixture.github.release(text(&cut["tag"]));
    fixture.end(text(&cut["run"]["id"]), true).await;
    round(fixture, at).await;
    (id, released)
}

// -- The flag and the branch ------------------------------------------------

#[tokio::test]
async fn only_a_dev_token_user_turns_integration_branches_on() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    let github_user = issue_test_github_user_token();

    let dev = flags(&fixture, None).await;
    assert!(dev.contains(&"releases.integration_branches".to_string()));
    assert!(dev.contains(&"releases.plan".to_string()));
    let signed_in = flags(&fixture, Some(&github_user)).await;
    assert!(!signed_in.contains(&"releases.integration_branches".to_string()));
    assert!(signed_in.contains(&"releases.plan".to_string()));

    // The feature is off for a GitHub user, which is not a bad value.
    let refused = change_track(
        &fixture,
        Some(&github_user),
        json!({"branch": "next"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(code(&refused), "integration_branches_off");
    // Naming the default branch is no integration branch.
    let same = change_track(
        &fixture,
        Some(&github_user),
        json!({"branch": "main"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(same["branch"], Value::Null);
    let refused = change_track(
        &fixture,
        None,
        json!({"branch": "fabro/next"}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(code(&refused), "invalid_branch");
    assert!(fixture.github.take_written().is_empty());

    // The dev-token user turns it on, and the branch is made from main.
    let track = change_track(&fixture, None, json!({"branch": "next"}), StatusCode::OK).await;
    assert_eq!(track["branch"], "next");
    assert_eq!(fixture.github.take_written(), [format!(
        "branch next at {first}"
    )]);
    // Then anyone works with it: keeping it needs no flag, and nor does
    // going back to the default branch while next has nothing main does not.
    let kept = change_track(
        &fixture,
        Some(&github_user),
        json!({"name": "Prod", "branch": "next"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(kept["branch"], "next");
    let omitted = change_track(&fixture, Some(&github_user), json!({}), StatusCode::OK).await;
    assert_eq!(omitted["branch"], "next", "a replace without it keeps it");
    let back = change_track(
        &fixture,
        Some(&github_user),
        json!({"branch": null}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(back["branch"], Value::Null);
    assert!(fixture.github.take_written().is_empty());
}

#[tokio::test]
async fn a_branch_that_exists_is_kept_and_one_with_work_is_not_left() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    let side = github.side_commit("Started elsewhere", &first);
    github.with(|repository| repository.branches.insert("next".to_string(), side.clone()));
    change_track(&fixture, None, json!({"branch": "next"}), StatusCode::OK).await;
    assert!(github.take_written().is_empty(), "next is left where it is");

    // next has a commit main does not, so the track cannot leave it.
    let refused = change_track(
        &fixture,
        None,
        json!({"branch": null}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&refused), "integration_branch_not_level");
    let refused = change_track(
        &fixture,
        None,
        json!({"branch": "other"}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&refused), "integration_branch_not_level");

    // A branch deleted on GitHub is made again when the track is saved.
    github.with(|repository| repository.branches.remove("next"));
    fixture.state.releases.forget("acme/app");
    let unreleased = fixture.get("/unreleased").await;
    assert_eq!(unreleased["divergence"]["exists"], false);
    change_track(&fixture, None, json!({"branch": "next"}), StatusCode::OK).await;
    assert_eq!(github.take_written(), [format!("branch next at {first}")]);
}

// -- What is cut from it ----------------------------------------------------

#[tokio::test]
async fn the_unreleased_list_and_the_cut_are_on_the_integration_branch() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    let github = &fixture.github;
    let feature = github.commit_on("next", "Feature (#2)");
    github.commit("Hotfix on main (#3)");
    fixture.state.releases.forget("acme/app");

    let unreleased = fixture.get("/unreleased").await;
    assert_eq!(unreleased["branch"], "next");
    assert_eq!(unreleased["head_commit"], feature.as_str());
    let titles = unreleased["changes"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| text(&change["title"]))
        .collect::<Vec<_>>();
    assert_eq!(titles, ["Feature (#2)"]);
    assert_eq!(
        unreleased["divergence"],
        json!({
            "branch": "next", "default_branch": "main", "exists": true,
            "ahead_by": 1, "behind_by": 1,
        })
    );

    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(cut["head_sha"], feature.as_str());
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured[0].target.branch, "next");
    assert_eq!(captured[0].target.sha.as_deref(), Some(feature.as_str()));
    let release = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(release["divergence"]["ahead_by"], 1);
    assert_eq!(
        release["landing"],
        Value::Null,
        "nothing lands before it is out"
    );
}

// -- Landing ----------------------------------------------------------------

#[tokio::test]
async fn a_release_lands_by_a_merge_commit_and_next_is_fast_forwarded() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    let github = &fixture.github;
    github.commit_on("next", "Feature (#2)");
    let at = now();
    let (id, released) = publish(&fixture, at).await;

    let written = github.take_written();
    assert_eq!(written, [
        format!("branch fabro/land/v1.1.0 at {released}"),
        "pull request #100 from fabro/land/v1.1.0 into main".to_string(),
    ]);
    let waiting = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(waiting["status"], "published");
    assert_eq!(
        waiting["landing"],
        json!({
            "branch": "next",
            "into": "main",
            "state": "open",
            "pull_request": {
                "number": 100, "url": "https://github.com/acme/app/pull/100",
                "state": "open", "problem": null,
            },
            "level": null,
            "problem": null,
        })
    );
    // Opening it again finds it.
    round(&fixture, at + TimeDelta::minutes(6)).await;
    assert!(github.take_written().is_empty());

    let merged = github.merge_pull(100, false);
    round(&fixture, at + TimeDelta::minutes(12)).await;
    assert_eq!(github.take_written(), [format!(
        "fast-forward next to {merged}"
    )]);
    let landed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(landed["landing"]["state"], "landed");
    assert_eq!(
        landed["landing"]["level"],
        json!({"method": "fast_forward", "problem": null})
    );
    assert_eq!(landed["landing"]["pull_request"]["state"], "merged");
    assert_eq!(landed["divergence"]["ahead_by"], 0);
    assert_eq!(landed["divergence"]["behind_by"], 0);
    // Its merge is no change in the next release.
    let unreleased = fixture.get("/unreleased").await;
    assert_eq!(unreleased["changes"]["data"], json!([]));

    round(&fixture, at + TimeDelta::hours(2)).await;
    assert!(github.take_written().is_empty(), "a landed release is done");
}

#[tokio::test]
async fn the_landing_is_the_released_commit_and_a_squash_is_merged_back() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    let github = &fixture.github;
    github.commit_on("next", "Feature (#2)");
    let at = now();
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]).to_string();
    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    let released = text(&cut["head_sha"]).to_string();
    // Work merges into next after the cut; it is not in the release.
    let later = github.commit_on("next", "Later (#3)");
    github.tag("v1.1.0", &released);
    github.release("v1.1.0");
    fixture.end(text(&cut["run"]["id"]), true).await;
    round(&fixture, at).await;
    github.take_written();
    let head = github.with(|repository| repository.proposed[&100]["head"]["sha"].clone());
    assert_eq!(head, released.as_str());
    assert_ne!(head, later.as_str());

    let main = github.merge_pull(100, true);
    round(&fixture, at + TimeDelta::minutes(6)).await;
    assert_eq!(github.take_written(), [format!("merge {main} into next")]);
    let landed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(landed["landing"]["state"], "landed");
    assert_eq!(landed["landing"]["level"]["method"], "merge_back");
    assert_eq!(landed["divergence"]["behind_by"], 0);
    // The squash and the merge back are no changes; the work after the cut is.
    let unreleased = fixture.get("/unreleased").await;
    let titles = unreleased["changes"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| text(&change["title"]))
        .collect::<Vec<_>>();
    assert_eq!(titles, ["Later (#3)"]);
}

#[tokio::test]
async fn a_merge_commit_with_later_work_on_next_is_merged_back() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    let github = &fixture.github;
    github.commit_on("next", "Feature (#2)");
    let at = now();
    let (id, _) = publish(&fixture, at).await;
    github.commit_on("next", "Later (#3)");
    github.take_written();

    let main = github.merge_pull(100, false);
    round(&fixture, at + TimeDelta::minutes(6)).await;
    assert_eq!(github.take_written(), [format!("merge {main} into next")]);
    let landed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(landed["landing"]["level"]["method"], "merge_back");
}

#[tokio::test]
async fn a_level_that_cannot_be_made_is_said_with_what_to_do() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    let github = &fixture.github;
    github.commit_on("next", "Feature (#2)");
    let at = now();
    let (id, _) = publish(&fixture, at).await;
    github.take_written();

    // The branch is protected: the fast-forward is refused.
    github.with(|repository| repository.refused.push("PATCH /git/refs/heads/next"));
    github.merge_pull(100, false);
    round(&fixture, at + TimeDelta::minutes(6)).await;
    let stuck = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(stuck["landing"]["state"], "merged");
    assert_eq!(stuck["landing"]["level"]["method"], "fast_forward");
    let problem = text(&stuck["landing"]["level"]["problem"]);
    assert!(
        problem.contains("Bring next level with main by hand"),
        "{problem}"
    );

    // Later work lands on next meanwhile, and the merge back conflicts.
    github.with(|repository| {
        repository.refused.clear();
        repository.conflicts = true;
    });
    github.commit_on("next", "Later (#3)");
    round(&fixture, at + TimeDelta::minutes(20)).await;
    let conflict = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(conflict["landing"]["state"], "merged");
    assert_eq!(conflict["landing"]["level"]["method"], "merge_back");
    let problem = text(&conflict["landing"]["level"]["problem"]);
    assert!(problem.contains("conflict"), "{problem}");
    assert!(github.take_written().is_empty());

    // Merged by hand, the next look finds next level.
    github.with(|repository| repository.conflicts = false);
    round(&fixture, at + TimeDelta::hours(2)).await;
    let landed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(landed["landing"]["state"], "landed");
}

#[tokio::test]
async fn a_landing_pull_request_closed_without_merging_is_said() {
    let fixture = fixture().await;
    on_next(&fixture).await;
    fixture.github.commit_on("next", "Feature (#2)");
    let at = now();
    let (id, _) = publish(&fixture, at).await;
    fixture.github.close(100, None);
    round(&fixture, at + TimeDelta::minutes(6)).await;
    let closed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(closed["landing"]["state"], "closed");
    let problem = text(&closed["landing"]["problem"]);
    assert!(problem.contains("Reopen and merge it"), "{problem}");
}
