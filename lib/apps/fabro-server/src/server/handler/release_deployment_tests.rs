//! Where releases are deployed, promoting them, rolling them back, and what a
//! project's Slack channel is told of it.

use std::sync::Mutex;

use axum::body::Bytes;
use chrono::{DateTime, TimeDelta};
use fabro_slack::client::SlackClient;
use fabro_types::RunId;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::super::release_fixture::{Fixture, code, fixture, list_of, sha, text};
use super::*;
use crate::server::releases::schedule;

const TRACKS: &str = "/projects/app/release-tracks";

async fn set_track(fixture: &Fixture, id: &str, change: Value) {
    let track = fixture.get(&format!("/release-tracks/{id}")).await;
    let mut body = json!({
        "name": track["name"], "tag_prefix": "v", "version_scheme": "semver",
        "workflow": "release",
    });
    body.as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    fixture
        .send(
            "PUT",
            &format!("{TRACKS}/{id}"),
            Some(body),
            Some(text(&track["revision"])),
            StatusCode::OK,
        )
        .await;
}

/// Betas run on staging, and are promoted to production.
async fn promoting() -> Fixture {
    let fixture = fixture().await;
    let beta = json!({"name": "Beta", "suffix": "beta", "deploy_target": "staging"});
    fixture
        .send("POST", TRACKS, Some(beta), None, StatusCode::CREATED)
        .await;
    set_track(
        &fixture,
        "production",
        json!({"promotes_from": "beta", "deploy_target": "production"}),
    )
    .await;
    fixture
}

async fn post(
    fixture: &Fixture,
    release: &str,
    action: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    let path = format!("/projects/app/releases/{release}/{action}");
    fixture
        .send("POST", &path, Some(body), None, expected)
        .await
}

async fn status(fixture: &Fixture, release: &str) -> String {
    let release = fixture.get(&format!("/releases/{release}")).await;
    text(&release["status"]).to_string()
}

async fn round(fixture: &Fixture, now: DateTime<Utc>) {
    schedule::run_round(Arc::clone(&fixture.state), now).await;
}

// -- Deployments ------------------------------------------------------------

#[tokio::test]
async fn a_release_is_deployed_where_its_tag_or_its_commit_is() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    let second = github.commit("Second (#2)");
    github.tag("v1.1.0", &second);
    let stray = github.commit("Third (#3)");
    github.deploy("production", "v1.0.0", 1);
    // Another environment, by commit, and a commit that is no release.
    github.deploy("preview", &second, 2);
    github.deploy("preview", &stray, 3);

    // Without a deploy target there is nothing to be deployed to.
    assert_eq!(status(&fixture, "v1.0.0").await, "published");
    set_track(
        &fixture,
        "production",
        json!({"deploy_target": "Production"}),
    )
    .await;

    let first = fixture.get("/releases/v1.0.0").await;
    assert_eq!(first["status"], "deployed");
    let deployment = &first["deployments"]["data"][0];
    assert_eq!(deployment["target"], "production");
    assert_eq!(deployment["state"], "current");
    assert_eq!(deployment["matched_by"], "tag");
    assert_eq!(deployment["deployed_at"], "2026-12-20T10:01:00Z");
    assert_eq!(deployment["url"], "https://production.example.com");
    assert_eq!(deployment["replaced"], Value::Null);
    assert_eq!(first["deployments"]["unavailable"], Value::Null);

    // It ran on a target that is not its track's, and does no longer.
    let second = fixture.get("/releases/v1.1.0").await;
    assert_eq!(second["status"], "published");
    let deployment = &second["deployments"]["data"][0];
    assert_eq!(deployment["matched_by"], "commit");
    assert_eq!(deployment["state"], "replaced");
    assert_eq!(deployment["ended_at"], "2026-12-20T10:03:00Z");
    assert_eq!(deployment["replaced_by"]["commit"], stray.as_str());
    assert_eq!(deployment["replaced_by"]["release"], Value::Null);
}

#[tokio::test]
async fn the_webhook_and_the_poll_find_the_same_replacement() {
    let mut found = Vec::new();
    for webhook in [true, false] {
        let fixture = fixture().await;
        set_track(
            &fixture,
            "production",
            json!({"deploy_target": "production"}),
        )
        .await;
        let github = &fixture.github;
        let first = github.commit("First (#1)");
        github.tag("v1.0.0", &first);
        let second = github.commit("Second (#2)");
        github.tag("v1.1.0", &second);
        github.deploy("production", "v1.0.0", 1);
        fixture.pushed().await;
        assert_eq!(status(&fixture, "v1.0.0").await, "deployed");
        assert_eq!(status(&fixture, "v1.1.0").await, "published");

        github.deploy("production", "v1.1.0", 5);
        // One read serves every page and every row for a minute.
        fixture.get("/releases").await;
        assert_eq!(status(&fixture, "v1.0.0").await, "deployed");
        assert_eq!(github.with(|github| github.deployment_reads), 1);
        if webhook {
            fixture
                .webhook(
                    "deployment_status",
                    json!({
                        "action": "created",
                        "deployment_status": { "state": "success" },
                        "repository": { "full_name": "Acme/App" },
                    }),
                )
                .await;
        } else {
            // What the round does once the minute is over.
            fixture.state.releases.forget_deployments("acme/app");
        }

        let releases = fixture.get("/releases").await;
        assert_eq!(github.with(|github| github.deployment_reads), 2);
        assert_eq!(list_of(&releases, "version"), ["1.1.0", "1.0.0"]);
        assert_eq!(list_of(&releases, "status"), ["deployed", "published"]);
        let replaced = &releases["data"][1]["deployments"]["data"][0];
        assert_eq!(replaced["state"], "replaced");
        assert_eq!(replaced["replaced_by"]["release"]["tag"], "v1.1.0");
        let current = &releases["data"][0]["deployments"]["data"][0];
        assert_eq!(current["replaced"]["release"]["version"], "1.0.0");
        found.push(releases["data"].clone());
    }
    assert_eq!(found[0], found[1]);
}

#[tokio::test]
async fn every_deployment_of_a_release_is_listed() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.0.0", &first);
    let second = fixture.github.commit("Second (#2)");
    fixture.github.tag("v1.1.0", &second);
    for (tag, minute) in [("v1.0.0", 1), ("v1.1.0", 2), ("v1.0.0", 3)] {
        fixture.github.deploy("production", tag, minute);
    }

    let history = fixture.get("/releases/v1.0.0/deployments").await;
    assert_eq!(list_of(&history, "state"), ["current", "replaced"]);
    assert_eq!(history["data"][0]["replaced"]["release"]["tag"], "v1.1.0");
    // The release itself has the last of each target.
    let release = fixture.get("/releases/v1.0.0").await;
    assert_eq!(list_of(&release["deployments"], "state"), ["current"]);

    let missing = fixture
        .respond(
            "GET",
            "/projects/app/releases/v9.0.0/deployments",
            None,
            None,
        )
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn releases_work_without_the_deployments_permission() {
    let fixture = promoting().await;
    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.0.0", &first);
    fixture.github.deploy("production", "v1.0.0", 1);
    let forbidden = json!({
        "data": { "repository": null },
        "errors": [{ "type": "FORBIDDEN", "message": "Resource not accessible by integration" }],
    });
    fixture
        .github
        .with(|github| github.deployments_fail = Some((200, forbidden)));

    let releases = fixture.get("/releases").await;
    assert_eq!(list_of(&releases, "status"), ["published"]);
    let deployments = &releases["data"][0]["deployments"];
    assert_eq!(deployments["unavailable"]["code"], "missing_permission");
    assert!(text(&deployments["unavailable"]["detail"]).contains("Deployments"));
    assert_eq!(deployments["data"], json!([]));
    fixture.get("/unreleased").await;
    // Everything else still works, and GitHub is not asked again each time.
    let planned = fixture.plan(json!({"track": "beta"})).await;
    fixture.cut(text(&planned["id"]), StatusCode::CREATED).await;
    let reads = fixture.github.with(|github| github.deployment_reads);
    assert!(reads <= 2, "{reads}");

    // Once it is accepted a refresh shows them.
    fixture.github.with(|github| github.deployments_fail = None);
    let releases = fixture.get("/releases?refresh=true&track=production").await;
    assert_eq!(list_of(&releases, "status"), ["deployed"]);

    // A GitHub that is down for a moment takes nothing back.
    fixture
        .github
        .with(|github| github.deployments_fail = Some((502, json!({}))));
    let releases = fixture.get("/releases?refresh=true&track=production").await;
    assert_eq!(list_of(&releases, "status"), ["deployed"]);
    assert_eq!(
        releases["data"][0]["deployments"]["unavailable"]["code"],
        "github_error"
    );
}

// -- Promotion --------------------------------------------------------------

#[tokio::test]
async fn a_promotion_cuts_the_candidate_again_in_full() {
    let fixture = promoting().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    let beta = github.commit("Second (#2)");
    github.tag("v1.1.0-beta.1", &beta);
    github.release("v1.1.0-beta.1");
    // What came after the beta is not in the release.
    github.commit("Third (#3)");

    let candidate = fixture.get("/releases/v1.1.0-beta.1").await;
    assert_eq!(candidate["can_promote_to"], json!(["production"]));
    assert_eq!(candidate["promoted_to"], json!([]));
    let unreleased = fixture.get("/unreleased").await;
    assert_eq!(unreleased["candidate"]["tag"], "v1.1.0-beta.1");

    let promoted = post(
        &fixture,
        "v1.1.0-beta.1",
        "promote",
        json!({"trigger": "web"}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(promoted["version"], "1.1.0");
    assert_eq!(promoted["track_id"], "production");
    assert_eq!(promoted["status"], "in_progress");
    assert_eq!(promoted["head_sha"], beta.as_str());
    assert_eq!(promoted["base_tag"], "v1.0.0");
    assert_eq!(promoted["promoted_from"]["tag"], "v1.1.0-beta.1");
    assert_eq!(promoted["promoted_from"]["track_id"], "beta");

    // It is the same workflow with the same inputs as any cut: nothing says
    // that some of it was done.
    let run_id: RunId = text(&promoted["run"]["id"]).parse().unwrap();
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].workflow, "release");
    assert_eq!(captured[0].target.sha.as_deref(), Some(beta.as_str()));

    let candidate = fixture.get("/releases/v1.1.0-beta.1").await;
    assert_eq!(candidate["promoted_to"][0]["id"], promoted["id"]);
    assert_eq!(candidate["promoted_to"][0]["tag"], "v1.1.0");
    assert_eq!(candidate["can_promote_to"], json!([]));
    let again = post(
        &fixture,
        "v1.1.0-beta.1",
        "promote",
        json!({}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&again), "release_run_active");

    // After a run that failed, cutting it again takes the same candidate.
    fixture.end(&run_id.to_string(), false).await;
    let again = fixture
        .cut(text(&promoted["id"]), StatusCode::CREATED)
        .await;
    assert_eq!(again["head_sha"], beta.as_str());
    assert_eq!(again["promoted_from"]["tag"], "v1.1.0-beta.1");

    github.tag("v1.1.0", &beta);
    github.release("v1.1.0");
    fixture.end(text(&again["run"]["id"]), true).await;
    let published = post(
        &fixture,
        "v1.1.0-beta.1",
        "promote",
        json!({}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&published), "tag_exists");

    // Both are on one commit. A deployment of it is of the track that
    // deploys there.
    github.deploy("staging", &beta, 1);
    github.deploy("production", &beta, 2);
    fixture.state.releases.forget_deployments("acme/app");
    assert_eq!(status(&fixture, "v1.1.0").await, "deployed");
    let candidate = fixture.get("/releases/v1.1.0-beta.1").await;
    assert_eq!(candidate["status"], "deployed");
    assert_eq!(list_of(&candidate["deployments"], "target"), ["staging"]);
}

#[tokio::test]
async fn a_promoting_track_is_not_cut_from_the_branch_by_accident() {
    let fixture = promoting().await;
    let github = &fixture.github;
    let beta = github.commit("First (#1)");
    let head = github.commit("Second (#2)");
    let planned = fixture.plan(json!({"version": "1.0.0"})).await;
    let id = text(&planned["id"]).to_string();
    assert_eq!(
        fixture.cut_refused(&id, StatusCode::CONFLICT).await,
        "promotion_required"
    );
    assert_eq!(status(&fixture, &id).await, "planned");

    // The planned release is the one a candidate is promoted to.
    github.tag("v1.0.0-beta.1", &beta);
    fixture.pushed().await;
    let release = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(release["candidate"]["tag"], "v1.0.0-beta.1");
    let forced = post(
        &fixture,
        &id,
        "cut",
        json!({"from_branch": true}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(forced["head_sha"], head.as_str());
    assert_eq!(forced["promoted_from"], Value::Null);
    fixture.end(text(&forced["run"]["id"]), false).await;
    let promoted = post(
        &fixture,
        "v1.0.0-beta.1",
        "promote",
        json!({}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(promoted["id"], id.as_str());
    assert_eq!(promoted["head_sha"], beta.as_str());
}

#[tokio::test]
async fn a_promotion_that_cannot_be_leaves_nothing_behind() {
    let fixture = promoting().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    github.tag("v1.1.0-beta.1", &first);
    let planned = fixture
        .plan(json!({"version": "1.2.0-beta.1", "track": "beta"}))
        .await;
    let production = json!({"track": "production"});
    for (release, body, expected, refusal) in [
        (
            "v1.0.0",
            json!({}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "release_not_promotable",
        ),
        (
            "v1.0.0",
            production,
            StatusCode::UNPROCESSABLE_ENTITY,
            "release_not_promotable",
        ),
        (
            text(&planned["id"]),
            json!({}),
            StatusCode::CONFLICT,
            "release_not_published",
        ),
        (
            "v9.0.0",
            json!({}),
            StatusCode::NOT_FOUND,
            "release_not_found",
        ),
        (
            "v1.1.0-beta.1",
            json!({"track": "nightly"}),
            StatusCode::NOT_FOUND,
            "release_track_not_found",
        ),
        (
            "v1.1.0-beta.1",
            json!({"base_tag": "v0.9.0"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "base_tag_not_found",
        ),
    ] {
        let refused = post(&fixture, release, "promote", body, expected).await;
        assert_eq!(code(&refused), refusal, "{release}");
    }
    let releases = fixture.get("/releases?track=production").await;
    assert_eq!(list_of(&releases, "version"), ["1.0.0"]);

    // A release that was given up is not brought back by its beta.
    let planned = fixture.plan(json!({"version": "1.1.0"})).await;
    fixture
        .send(
            "PUT",
            &format!("/projects/app/releases/{}", text(&planned["id"])),
            Some(json!({"version": "1.1.0", "cancelled": true})),
            Some(text(&planned["revision"])),
            StatusCode::OK,
        )
        .await;
    let refused = post(
        &fixture,
        "v1.1.0-beta.1",
        "promote",
        json!({}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&refused), "release_cancelled");
}

#[tokio::test]
async fn a_date_on_a_promoting_track_takes_the_newest_candidate() {
    let fixture = promoting().await;
    let github = &fixture.github;
    let now = Utc::now();
    github.commit("First (#1)");
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": now.date_naive().to_string()}))
        .await;
    let path = format!("/releases/{}", text(&planned["id"]));
    round(&fixture, now).await;
    let refused = fixture.get(&path).await;
    assert_eq!(refused["status"], "planned");
    assert_eq!(
        refused["schedule"]["refusal"]["code"],
        "candidate_not_found"
    );

    let first = github.commit("Second (#2)");
    github.tag("v1.0.0-beta.1", &first);
    let second = github.commit("Third (#3)");
    github.tag("v1.0.0-beta.2", &second);
    // One of another version, and what is on the branch, are not it.
    let other = github.commit("Fourth (#4)");
    github.tag("v1.1.0-beta.1", &other);
    fixture.pushed().await;
    round(&fixture, now + TimeDelta::hours(2)).await;
    let cut = fixture.get(&path).await;
    assert_eq!(cut["status"], "in_progress");
    assert_eq!(cut["head_sha"], second.as_str());
    assert_eq!(cut["promoted_from"]["tag"], "v1.0.0-beta.2");
}

// -- Rollback ---------------------------------------------------------------

/// Three releases, of which the first two ran on production: 1.0.0, 1.2.0
/// and what `last` is.
async fn deployed_releases() -> Fixture {
    let fixture = fixture().await;
    set_track(
        &fixture,
        "production",
        json!({"deploy_target": "production"}),
    )
    .await;
    for (index, version) in ["1.0.0", "1.1.0", "1.2.0"].iter().enumerate() {
        let commit = fixture.github.commit(&format!("Change (#{index})"));
        fixture.github.tag(&format!("v{version}"), &commit);
    }
    // 1.1.0 was never deployed.
    fixture.github.deploy("production", "v1.0.0", 1);
    fixture.github.deploy("production", "v1.2.0", 2);
    fixture
}

#[tokio::test]
async fn a_rollback_goes_back_to_what_ran_before_and_is_remembered() {
    let fixture = deployed_releases().await;
    let release = post(
        &fixture,
        "v1.2.0",
        "rollback",
        json!({"trigger": "web"}),
        StatusCode::CREATED,
    )
    .await;
    let rollback = &release["rollbacks"][0];
    assert_eq!(rollback["status"], "in_progress");
    assert_eq!(rollback["to"]["tag"], "v1.0.0");
    assert_eq!(rollback["deploy_target"], "production");
    // It says nothing about where the release is.
    assert_eq!(release["status"], "deployed");
    let run_id = text(&rollback["run_id"]);
    let id: RunId = run_id.parse().unwrap();
    let run = fixture.state.load_run_projection(&id).await.unwrap();
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured[0].workflow, "rollback");
    // On the head of the branch, where a revert goes.
    assert_eq!(captured[0].target.branch, "main");
    assert_eq!(run.title, "Roll back v1.2.0 to v1.0.0");

    // Kept in the record, with the commits, for whoever counts them.
    let project = fixture.state.project_store().list().await.unwrap()[0]
        .id
        .clone();
    let stored = fixture.state.release_store().rollbacks(&project).await;
    let stored = stored.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].run_id, id);
    assert_eq!(stored[0].from_tag, "v1.2.0");
    assert_eq!(stored[0].from_sha, sha(3));
    assert_eq!(stored[0].to_sha, sha(1));

    let active = post(
        &fixture,
        "v1.1.0",
        "rollback",
        json!({}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(code(&active), "rollback_active");

    // While it asks, the attention list says which release it rolls back. That
    // one has no record, so it goes by its tag.
    fixture.ask(run_id).await;
    let release = fixture.get("/releases/v1.2.0").await;
    assert_eq!(release["rollbacks"][0]["status"], "waiting_for_approval");
    let attention = fixture.get("/attention").await;
    assert_eq!(list_of(&attention, "run_id"), [run_id]);
    assert_eq!(attention["data"][0]["release_id"], "v1.2.0");
    assert_eq!(attention["data"][0]["rollback"], true);

    let done = json!({"context_updates": {"rollback": {"by": "command"}}});
    fixture
        .end_with(run_id, &format!("Rolled back\n{done}\n"))
        .await;
    let release = fixture.get("/releases/v1.2.0").await;
    assert_eq!(release["rollbacks"][0]["status"], "rolled_back");
    assert_eq!(release["rollbacks"][0]["pull_request"], Value::Null);

    // The earlier release is deployed once GitHub says so, by the same path
    // as any deployment.
    fixture.github.deploy("production", "v1.0.0", 9);
    fixture.state.releases.forget_deployments("acme/app");
    assert_eq!(status(&fixture, "v1.0.0").await, "deployed");
    assert_eq!(status(&fixture, "v1.2.0").await, "published");
}

#[tokio::test]
async fn a_rollback_by_pull_request_is_proposed_and_a_failed_one_says_why() {
    let fixture = deployed_releases().await;
    let release = post(
        &fixture,
        "v1.2.0",
        "rollback",
        json!({"to": "v1.1.0"}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(release["rollbacks"][0]["to"]["version"], "1.1.0");
    fixture
        .end(text(&release["rollbacks"][0]["run_id"]), false)
        .await;
    let release = fixture.get("/releases/v1.2.0").await;
    assert_eq!(release["rollbacks"][0]["status"], "failed");
    assert_eq!(release["rollbacks"][0]["run"]["failure"], "2 tests failed");

    // Without having run before it, the release before it is taken.
    let release = post(
        &fixture,
        "v1.1.0",
        "rollback",
        json!({}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(release["rollbacks"][0]["to"]["version"], "1.0.0");
    let url = "https://github.com/acme/app/pull/12";
    let proposed = json!({"context_updates": {"rollback": {
        "by": "pull_request", "number": 12, "url": url,
    }}});
    fixture
        .end_with(
            text(&release["rollbacks"][0]["run_id"]),
            &proposed.to_string(),
        )
        .await;
    let release = fixture.get("/releases/v1.1.0").await;
    assert_eq!(release["rollbacks"][0]["status"], "revert_proposed");
    assert_eq!(
        release["rollbacks"][0]["pull_request"],
        json!({"number": 12, "url": url})
    );

    for (release, body, expected, refusal) in [
        (
            "v1.0.0",
            json!({}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "rollback_target_not_found",
        ),
        (
            "v1.0.0",
            json!({"to": "v1.2.0"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_rollback_target",
        ),
        (
            "v1.2.0",
            json!({"to": "v1.2.0"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_rollback_target",
        ),
        (
            "v9.0.0",
            json!({}),
            StatusCode::NOT_FOUND,
            "release_not_found",
        ),
    ] {
        let refused = post(&fixture, release, "rollback", body, expected).await;
        assert_eq!(code(&refused), refusal, "{release}");
    }
}

#[tokio::test]
async fn a_repository_without_the_rollback_workflow_says_so() {
    let files = &super::super::release_fixture::FILES[..2];
    let fixture = super::super::release_fixture::fixture_with(files, true).await;
    for version in ["1.0.0", "1.1.0"] {
        let commit = fixture.github.commit("Change (#1)");
        fixture.github.tag(&format!("v{version}"), &commit);
    }
    let refused = post(
        &fixture,
        "v1.1.0",
        "rollback",
        json!({}),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(code(&refused), "workflow_not_found");
    assert!(text(&refused["errors"][0]["detail"]).contains("rollback"));
    let release = fixture.get("/releases/v1.1.0").await;
    assert_eq!(release["rollbacks"], json!([]));
}

// -- Slack ------------------------------------------------------------------

const CHANNEL: &str = "C0123ABCD";

/// A Slack that keeps the messages that were posted.
#[derive(Clone, Default)]
struct FakeSlack {
    posted: Arc<Mutex<Vec<Value>>>,
    broken: Arc<Mutex<bool>>,
}

impl FakeSlack {
    /// Have `fixture` post here.
    async fn connect(&self, fixture: &Fixture) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let slack = self.clone();
        let app = Router::new().fallback(move |body: Bytes| {
            let slack = slack.clone();
            async move {
                if *slack.broken.lock().unwrap() {
                    return Json(json!({ "ok": false, "error": "not_in_channel" }));
                }
                let message = serde_json::from_slice(&body).unwrap();
                slack.posted.lock().unwrap().push(message);
                Json(json!({ "ok": true, "channel": CHANNEL, "ts": "1.1" }))
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = SlackClient::with_api_base_and_http(
            "xoxb-test".to_string(),
            format!("http://{address}"),
            fabro_test::test_http_client(),
        );
        fixture.state.slack.set_test_service(client);
    }

    /// What was posted since the last call: each title, and the text under it.
    fn take(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.posted.lock().unwrap())
            .into_iter()
            .map(|message| {
                assert_eq!(message["channel"], CHANNEL);
                (
                    text(&message["blocks"][0]["text"]["text"]).to_string(),
                    text(&message["blocks"][1]["text"]["text"]).to_string(),
                )
            })
            .collect()
    }

    fn titles(&self) -> Vec<String> {
        self.take().into_iter().map(|(title, _)| title).collect()
    }
}

async fn notify(fixture: &Fixture, events: Value) {
    let project = fixture.get("").await;
    let mut settings = project["settings"].clone();
    settings["slack"]["channel_id"] = json!(CHANNEL);
    settings["slack"]["notify"] = events;
    fixture
        .send(
            "PUT",
            "/projects/app",
            Some(json!({
                "name": project["name"], "default_branch": "main",
                "environment_id": "default", "settings": settings,
            })),
            Some(text(&project["revision"])),
            StatusCode::OK,
        )
        .await;
}

fn every_event() -> Value {
    json!([
        "run.completed",
        "release.waiting",
        "release.published",
        "release.deployed",
        "release.failed",
        "release.rolled_back"
    ])
}

#[tokio::test]
async fn the_channel_is_told_once_of_everything_that_happens_to_a_release() {
    let fixture = fixture().await;
    let slack = FakeSlack::default();
    slack.connect(&fixture).await;
    let github = &fixture.github;
    // From before the channel was set up, and so no news.
    let first = github.commit("First (#1)");
    github.tag("v0.1.0", &first);
    github.release("v0.1.0");
    github.deploy("production", "v0.1.0", 1);
    notify(&fixture, every_event()).await;
    let mut now = Utc::now() - TimeDelta::minutes(1);
    round(&fixture, now).await;
    assert_eq!(slack.titles(), Vec::<String>::new());

    let planned = fixture.plan(json!({"version": "1.0.0"})).await;
    let id = text(&planned["id"]).to_string();
    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    fixture.end(text(&cut["run"]["id"]), false).await;
    now += TimeDelta::seconds(30);
    round(&fixture, now).await;
    let told = slack.take();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "Release failed");
    assert!(told[0].1.contains("v1.0.0") && told[0].1.contains("2 tests failed"));

    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    let run_id = text(&cut["run"]["id"]);
    fixture.ask(run_id).await;
    now += TimeDelta::seconds(30);
    round(&fixture, now).await;
    round(&fixture, now).await;
    assert_eq!(slack.titles(), ["Release waits for approval"]);

    github.tag("v1.0.0", &first);
    fixture.end(run_id, true).await;
    now += TimeDelta::seconds(30);
    round(&fixture, now).await;
    assert_eq!(slack.titles(), ["Release published"]);

    // The next deployment is found by the poll.
    let at = Utc::now() + TimeDelta::minutes(1);
    let id = github.deploy("production", "v1.0.0", 1);
    github.with(|github| {
        let at = json!(at.to_rfc3339());
        github.deployments[0]["createdAt"] = at.clone();
        github.deployments[0]["statuses"]["nodes"][0]["createdAt"] = at;
    });
    assert_eq!(id, 2);
    fixture.state.releases.forget_deployments("acme/app");
    now += TimeDelta::minutes(6);
    round(&fixture, now).await;
    let told = slack.take();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "Release deployed");
    assert!(told[0].1.contains("replaced v0.1.0"), "{told:?}");

    let release = post(
        &fixture,
        "v1.0.0",
        "rollback",
        json!({}),
        StatusCode::CREATED,
    )
    .await;
    let done = json!({"context_updates": {"rollback": {"by": "command"}}});
    fixture
        .end_with(text(&release["rollbacks"][0]["run_id"]), &done.to_string())
        .await;
    now += TimeDelta::seconds(30);
    round(&fixture, now).await;
    let told = slack.take();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "Release rolled back");
    assert!(told[0].1.contains("went back to v0.1.0"), "{told:?}");

    // A server that starts anew looks at all of it, and says nothing twice.
    let restarted = fixture.restarted();
    slack.connect(&restarted).await;
    round(&restarted, now + TimeDelta::minutes(6)).await;
    assert_eq!(restarted.get("/releases").await["meta"]["total"], 2);
    assert_eq!(slack.titles(), Vec::<String>::new());
}

#[tokio::test]
async fn what_slack_refused_is_sent_later_and_without_slack_nothing_is() {
    let fixture = fixture().await;
    let slack = FakeSlack::default();
    let commit = fixture.github.commit("First (#1)");
    let mut now = Utc::now() - TimeDelta::minutes(1);
    notify(&fixture, json!(["release.published"])).await;
    // No Slack: nothing is read, stored or sent.
    round(&fixture, now).await;
    assert_eq!(fixture.github.take_requests(), Vec::<String>::new());

    slack.connect(&fixture).await;
    round(&fixture, now).await;
    let planned = fixture.plan(json!({"version": "1.0.0"})).await;
    let cut = fixture.cut(text(&planned["id"]), StatusCode::CREATED).await;
    fixture.github.tag("v1.0.0", &commit);
    fixture.end(text(&cut["run"]["id"]), true).await;
    *slack.broken.lock().unwrap() = true;
    now += TimeDelta::minutes(6);
    round(&fixture, now).await;
    assert_eq!(slack.titles(), Vec::<String>::new());
    *slack.broken.lock().unwrap() = false;
    now += TimeDelta::minutes(6);
    round(&fixture, now).await;
    assert_eq!(slack.titles(), ["Release published"]);
    now += TimeDelta::minutes(6);
    round(&fixture, now).await;
    assert_eq!(slack.titles(), Vec::<String>::new());
}

#[tokio::test]
async fn a_project_that_names_no_release_event_is_told_nothing() {
    let fixture = fixture().await;
    let slack = FakeSlack::default();
    slack.connect(&fixture).await;
    notify(&fixture, json!(["run.completed", "run.failed"])).await;
    let now = Utc::now() - TimeDelta::minutes(1);
    round(&fixture, now).await;
    let commit = fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({"version": "1.0.0"})).await;
    let cut = fixture.cut(text(&planned["id"]), StatusCode::CREATED).await;
    fixture.github.tag("v1.0.0", &commit);
    fixture.end(text(&cut["run"]["id"]), true).await;
    round(&fixture, now + TimeDelta::minutes(6)).await;
    assert_eq!(slack.titles(), Vec::<String>::new());
}

// -- Demo -------------------------------------------------------------------

#[tokio::test]
async fn the_demo_shows_where_releases_run_and_what_can_be_done() {
    let app = crate::test_support::build_test_router(crate::test_support::test_app_state());
    let send = async |method: &str, path: &str, expected: StatusCode| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(format!("/api/v1/projects/api-server/releases{path}"))
            .header("X-Fabro-Demo", "1")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(app.clone(), request)
            .await
            .unwrap();
        fabro_test::expect_axum_json(response, expected, path).await
    };
    let get = async |path: &str| send("GET", path, StatusCode::OK).await;

    let current = get("/v1.4.0").await;
    assert_eq!(current["status"], "deployed");
    assert_eq!(current["promoted_from"]["tag"], "v1.4.0-beta.2");
    assert_eq!(current["rollbacks"][0]["status"], "waiting_for_approval");
    let replaced = get("/v1.3.0").await;
    assert_eq!(replaced["status"], "published");
    assert_eq!(replaced["deployments"]["data"][0]["state"], "replaced");
    assert_eq!(replaced["rollbacks"][0]["status"], "rolled_back");
    let history = get("/v1.3.0/deployments").await;
    assert_eq!(list_of(&history, "state"), ["replaced", "replaced"]);
    let unavailable = get("/v1.4.0-beta.1").await;
    assert_eq!(
        unavailable["deployments"]["unavailable"]["code"],
        "missing_permission"
    );
    // Each reference opens the release it names.
    for release in get("").await["data"].as_array().unwrap() {
        for reference in [&release["promoted_from"], &release["candidate"]] {
            if reference.is_object() {
                let named = get(&format!("/{}", text(&reference["id"]))).await;
                assert_eq!(named["tag"], reference["tag"]);
            }
        }
    }

    let promoted = send("POST", "/v1.6.0-beta.1/promote", StatusCode::CREATED).await;
    assert_eq!(promoted["tag"], "v1.6.0");
    assert_eq!(promoted["status"], "in_progress");
    let refused = send("POST", "/v1.4.0-beta.2/promote", StatusCode::CONFLICT).await;
    assert_eq!(code(&refused), "tag_exists");
    let refused = send("POST", "/v1.6.0/cut", StatusCode::CONFLICT).await;
    assert_eq!(code(&refused), "promotion_required");
    let rolled = send("POST", "/v1.6.0-beta.1/rollback", StatusCode::CREATED).await;
    assert_eq!(rolled["rollbacks"][0]["to"]["tag"], "v1.4.0-beta.2");
    let refused = send("POST", "/v1.4.0/rollback", StatusCode::CONFLICT).await;
    assert_eq!(code(&refused), "rollback_active");
}
