use axum::body::Body;
use axum::http::{Request, header};
use chrono::{DateTime, TimeDelta};
use fabro_types::{
    BlockedReason, FailureReason, InterviewQuestionRecord, PendingInterviewRecord, PullRequestLink,
    RunStatus, StageState, first_event_seq,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::release_fixture::{
    FILES, Fixture, code, fixture, fixture_with, list_of, projection, sha, text,
};
use super::*;
use crate::server::releases::schedule;
use crate::test_support::build_test_router;

// -- Tracks -----------------------------------------------------------------

#[tokio::test]
async fn a_project_has_one_track_that_can_be_changed_by_revision() {
    let fixture = fixture().await;
    let tracks = fixture.get("/release-tracks").await;
    assert_eq!(tracks["data"].as_array().unwrap().len(), 1);
    let track = &tracks["data"][0];
    assert_eq!(track["id"], "production");
    assert_eq!(track["is_default"], true);
    assert_eq!(track["suffix"], Value::Null);
    assert_eq!(fixture.get("/release-tracks/production").await, *track);

    let path = "/projects/app/release-tracks/production";
    let revision = text(&track["revision"]);
    let body = json!({
        "name": "Stable", "tag_prefix": "app-v", "version_scheme": "semver",
        // The default branch by name is the default branch.
        "branch": "main", "workflow": "release",
    });
    fixture
        .send(
            "PUT",
            path,
            Some(body.clone()),
            None,
            StatusCode::PRECONDITION_REQUIRED,
        )
        .await;
    let response = fixture
        .respond("PUT", path, Some(body.clone()), Some(revision))
        .await;
    let etag = response.headers()[header::ETAG].clone();
    let changed = fabro_test::expect_axum_json(response, StatusCode::OK, "PUT track").await;
    assert_eq!(changed["name"], "Stable");
    assert_eq!(changed["branch"], Value::Null);
    assert_eq!(etag, format!("\"{}\"", text(&changed["revision"])));
    fixture
        .send(
            "PUT",
            path,
            Some(body.clone()),
            Some(revision),
            StatusCode::CONFLICT,
        )
        .await;

    let mut other_branch = body;
    other_branch["branch"] = json!("integration");
    let refused = fixture
        .send(
            "PUT",
            path,
            Some(other_branch),
            Some(text(&changed["revision"])),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    // An integration branch starts from the default branch's head, which an
    // empty repository has not got.
    assert_eq!(code(&refused), "branch_not_found");

    let missing = fixture
        .send(
            "GET",
            "/projects/app/release-tracks/beta",
            None,
            None,
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(code(&missing), "release_track_not_found");
}

// -- What a release contains ------------------------------------------------

#[tokio::test]
async fn unreleased_changes_name_their_pull_requests_and_runs() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First");
    github.tag("v1.3.0", &first);
    let merged = github.side_commit("Work on it", &first);
    let merge = github.commit_with(
        "Merge pull request #142 from acme/sso\n\nAdd single sign-on",
        &[&merged],
    );
    let squash = github.commit("Speed up search (#143)");
    let rebased = github.commit("Rebased by hand");
    let direct = github.commit("Fix typo");
    github.with(|repository| {
        repository.pulls.insert(
            rebased.clone(),
            json!([
                { "number": 150, "merged_at": null },
                { "number": 144, "merged_at": "2026-12-20T10:00:00Z" },
            ]),
        );
    });
    let mut run = projection("Add SSO");
    run.pull_request = Some(PullRequestLink {
        owner:  "Acme".to_string(),
        repo:   "App".to_string(),
        number: 142,
    });
    fixture.store_run(&run).await;

    let unreleased = fixture.get("/unreleased").await;

    assert_eq!(unreleased["track"]["id"], "production");
    assert_eq!(unreleased["branch"], "main");
    assert_eq!(unreleased["base_tag"], "v1.3.0");
    assert_eq!(unreleased["base_commit"], first.as_str());
    assert_eq!(unreleased["head_commit"], direct.as_str());
    assert_eq!(unreleased["suggested_version"], "1.4.0");
    assert_eq!(unreleased["changes"]["truncated"], false);
    let changes = unreleased["changes"]["data"].as_array().unwrap();
    let summary = changes
        .iter()
        .map(|change| {
            (
                text(&change["commit"]),
                text(&change["title"]),
                change["pull_request"]["number"].as_u64(),
                change["run"]["title"].as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(summary, [
        (direct.as_str(), "Fix typo", None, None),
        (rebased.as_str(), "Rebased by hand", Some(144), None),
        (squash.as_str(), "Speed up search (#143)", Some(143), None),
        (
            merge.as_str(),
            "Add single sign-on",
            Some(142),
            Some("Add SSO")
        ),
    ]);
    assert_eq!(
        changes[3]["pull_request"]["url"],
        "https://github.com/acme/app/pull/142"
    );
    assert_eq!(changes[3]["run"]["id"], run.spec.run_id.to_string());
    assert_eq!(changes[3]["run"]["workflow"], "implement");
    assert_eq!(changes[3]["author"], json!({"name": "Ada", "login": "ada"}));
    // Only the commits whose message names no pull request were asked about.
    let asked = github
        .take_requests()
        .into_iter()
        .filter(|path| path.ends_with("/pulls"))
        .count();
    assert_eq!(asked, 2);
}

#[tokio::test]
async fn unreleased_changes_are_read_once_until_a_push() {
    let fixture = fixture().await;
    let github = &fixture.github;
    github.commit("First (#1)");
    let before = fixture.get("/unreleased").await;
    assert_eq!(before["base_tag"], Value::Null);
    assert_eq!(before["suggested_version"], "0.1.0");
    assert_eq!(before["changes"]["data"].as_array().unwrap().len(), 1);
    assert!(!github.take_requests().is_empty());

    let second = github.commit("Second (#2)");
    assert_eq!(fixture.get("/unreleased").await, before);
    assert!(
        github.take_requests().is_empty(),
        "the answer was in the cache"
    );

    crate::server::github_triggers::handle_push(&fixture.state, "Acme/App", "main").await;
    let after = fixture.get("/unreleased").await;
    assert_eq!(after["head_commit"], second.as_str());
    assert_eq!(after["changes"]["data"].as_array().unwrap().len(), 2);

    let third = github.commit("Third (#3)");
    let refreshed = fixture.get("/unreleased?refresh=true").await;
    assert_eq!(refreshed["head_commit"], third.as_str());
}

#[tokio::test]
async fn an_empty_repository_and_an_up_to_date_one_have_nothing_unreleased() {
    let fixture = fixture().await;
    let empty = fixture.get("/unreleased").await;
    assert_eq!(empty["head_commit"], Value::Null);
    assert_eq!(empty["changes"]["data"], json!([]));

    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.0.0", &first);
    let released = fixture.get("/unreleased?refresh=true").await;
    assert_eq!(released["head_commit"], first.as_str());
    assert_eq!(released["changes"]["data"], json!([]));
}

#[tokio::test]
async fn changes_without_pull_request_access_are_still_listed() {
    let fixture = fixture().await;
    fixture.github.commit("First");
    fixture
        .github
        .with(|repository| repository.refused.push("/pulls"));
    let unreleased = fixture.get("/unreleased").await;
    let changes = unreleased["changes"]["data"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["pull_request"], Value::Null);
}

#[tokio::test]
async fn a_github_that_cannot_be_read_is_said_so() {
    let fixture = fixture().await;
    fixture
        .github
        .with(|repository| repository.refused.push("/tags"));
    let refused = fixture
        .send(
            "GET",
            "/projects/app/releases",
            None,
            None,
            StatusCode::BAD_GATEWAY,
        )
        .await;
    assert_eq!(code(&refused), "github_error");

    let unconfigured = fixture_with(FILES, false).await;
    let refused = unconfigured
        .send(
            "GET",
            "/projects/app/unreleased",
            None,
            None,
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
    assert_eq!(code(&refused), "host_not_configured");
}

#[tokio::test]
async fn releases_made_outside_fabro_are_listed_with_their_changes_worked_out_once() {
    let fixture = fixture().await;
    let github = &fixture.github;
    // More than a page of tags, the newest version not on the first page.
    let first = github.commit("First (#1)");
    for patch in 0..120 {
        github.tag(&format!("v1.2.{patch}"), &first);
    }
    let second = github.commit("Second (#2)");
    github.tag("v1.10.0", &second);
    github.release("v1.10.0");
    github.tag("v1.9.0", &first);
    github.tag("v2.0.0-nightly.3", &second);
    github.tag("release-41", &first);

    let releases = fixture.get("/releases?page[limit]=3").await;
    assert_eq!(list_of(&releases, "tag"), ["v1.10.0", "v1.9.0", "v1.2.119"]);
    assert_eq!(releases["meta"], json!({"has_more": true, "total": 122}));
    assert_eq!(
        releases["untracked_tags"],
        json!({
            "data": [
                {"name": "v2.0.0-nightly.3", "commit": second},
                {"name": "release-41", "commit": first},
            ],
            "total": 2,
        })
    );
    let newest = &releases["data"][0];
    assert_eq!(newest["recorded"], false);
    assert_eq!(newest["id"], "v1.10.0");
    assert_eq!(newest["status"], "published");
    assert_eq!(newest["base_tag"], "v1.9.0");
    assert_eq!(newest["publication"]["commit"], second.as_str());
    assert_eq!(
        newest["publication"]["url"],
        "https://github.com/acme/app/releases/tag/v1.10.0"
    );
    assert_eq!(newest["publication"]["notes"], Value::Null);
    assert_eq!(newest["change_count"], Value::Null);
    assert_eq!(releases["data"][1]["publication"]["url"], Value::Null);

    github.take_requests();
    let detail = fixture.get("/releases/v1.10.0").await;
    assert_eq!(detail["publication"]["notes"], "Notes of v1.10.0");
    assert_eq!(detail["changes"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(detail["changes"]["data"][0]["title"], "Second (#2)");
    assert_eq!(detail["change_count"], 1);
    assert_eq!(github.take_requests().len(), 1);
    // From the database, and not from the memory of this server.
    let project = fixture_project(&fixture).await;
    let stored = fixture
        .state
        .release_store()
        .changes(&project, "v1.10.0")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.head_sha, second);
    assert_eq!(stored.base_sha.as_deref(), Some(first.as_str()));
    let listed = fixture.get("/releases?page[limit]=1").await;
    assert_eq!(listed["data"][0]["change_count"], 1);
    assert_eq!(listed["data"][0]["changes"], Value::Null);

    // It has no record, so there is nothing to change or cut.
    assert_eq!(
        fixture.cut_refused("v1.10.0", StatusCode::NOT_FOUND).await,
        "release_not_found"
    );
    let missing = fixture
        .send(
            "GET",
            "/projects/app/releases/release-41",
            None,
            None,
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(code(&missing), "release_not_found");
}

async fn fixture_project(fixture: &Fixture) -> fabro_project::ProjectId {
    fixture
        .state
        .project_store()
        .get_by_repository("acme/app")
        .await
        .unwrap()
        .unwrap()
        .id
}

// -- Planning ---------------------------------------------------------------

#[tokio::test]
async fn a_release_is_planned_edited_cancelled_and_deleted() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.4.0", &first);

    let planned = fixture
        .plan(json!({"name": "Faster checkout", "target_date": "2027-01-15"}))
        .await;
    assert_eq!(planned["version"], "1.5.0", "the next one is suggested");
    assert_eq!(planned["tag"], "v1.5.0");
    assert_eq!(planned["status"], "planned");
    assert_eq!(planned["recorded"], true);
    assert_eq!(planned["run"], Value::Null);
    assert_eq!(planned["changes"], Value::Null);
    assert_eq!(planned["created_by"]["kind"], "user");
    // A planned version is taken, so the next suggestion follows it.
    assert_eq!(
        fixture.get("/unreleased").await["suggested_version"],
        "1.6.0"
    );
    let undated = fixture.plan(json!({"version": "1.4.1"})).await;

    for (body, status, expected) in [
        (
            json!({"version": "1.5.0"}),
            StatusCode::CONFLICT,
            "release_exists",
        ),
        (
            json!({"version": "1.4.0"}),
            StatusCode::CONFLICT,
            "tag_exists",
        ),
        (
            json!({"version": "1.5.0-beta.1"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_version",
        ),
        (
            json!({"track": "beta"}),
            StatusCode::NOT_FOUND,
            "release_track_not_found",
        ),
    ] {
        let refused = fixture
            .send(
                "POST",
                "/projects/app/releases",
                Some(body.clone()),
                None,
                status,
            )
            .await;
        assert_eq!(code(&refused), expected, "{body}");
    }

    let releases = fixture.get("/releases?track=production").await;
    assert_eq!(list_of(&releases, "version"), ["1.5.0", "1.4.1", "1.4.0"]);

    let path = format!("/projects/app/releases/{}", text(&planned["id"]));
    let body = json!({"version": "1.6.0", "name": null, "target_date": null, "cancelled": true});
    let revision = text(&planned["revision"]);
    let cancelled = fixture
        .send(
            "PUT",
            &path,
            Some(body.clone()),
            Some(revision),
            StatusCode::OK,
        )
        .await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["tag"], "v1.6.0");
    fixture
        .send(
            "PUT",
            &path,
            Some(body),
            Some(revision),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(
        fixture
            .cut_refused(text(&planned["id"]), StatusCode::CONFLICT)
            .await,
        "release_cancelled"
    );
    let releases = fixture.get("/releases").await;
    assert_eq!(list_of(&releases, "version"), ["1.4.1", "1.6.0", "1.4.0"]);

    // By its tag, too.
    fixture
        .send(
            "DELETE",
            "/projects/app/releases/v1.4.1",
            None,
            Some(text(&undated["revision"])),
            StatusCode::NO_CONTENT,
        )
        .await;
    assert_eq!(list_of(&fixture.get("/releases").await, "version"), [
        "1.6.0", "1.4.0"
    ]);
}

// -- Cutting ----------------------------------------------------------------

#[tokio::test]
async fn a_cut_pins_the_head_and_starts_the_release_workflow() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.3.0", &first);
    github.tag("v1.2.9", &first);
    let head = github.commit("Second (#2)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    // The head moved after the cache was filled; the cut reads it again.
    let moved = github.commit("Third (#3)");
    assert_ne!(head, moved);

    let response = fixture
        .respond(
            "POST",
            &format!("/projects/app/releases/{id}/cut"),
            Some(json!({"trigger": "web"})),
            None,
        )
        .await;
    let etag = response.headers().get(header::ETAG).cloned();
    let release = fabro_test::expect_axum_json(response, StatusCode::CREATED, "cut").await;

    assert_eq!(etag.unwrap(), format!("\"{}\"", text(&release["revision"])));
    assert_eq!(release["status"], "in_progress");
    assert_eq!(release["head_sha"], moved.as_str());
    assert_eq!(release["base_tag"], "v1.3.0");
    assert_eq!(release["run"]["title"], "Release v1.4.0");
    assert_eq!(release["changes"]["data"].as_array().unwrap().len(), 2);
    let run_id = text(&release["run"]["id"]);
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].workflow, "release");
    assert_eq!(captured[0].target.branch, "main");
    assert_eq!(captured[0].target.sha.as_deref(), Some(moved.as_str()));
    let settings = fixture
        .send(
            "GET",
            &format!("/runs/{run_id}/settings"),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        settings["run"]["inputs"],
        json!({
            "version": "1.4.0",
            "tag": "v1.4.0",
            "base_tag": "v1.3.0",
            "head_sha": moved,
            "branch": "main",
            "track": "production",
            "prerelease": "false",
            "planned_items": "",
        })
    );
    let run = fixture
        .send(
            "GET",
            &format!("/runs/{run_id}"),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(run["labels"]["fabro.trigger"], "web");
    assert_eq!(run["labels"]["fabro.project"], "app");

    // While its run is active it cannot be cut, changed or deleted.
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "release_run_active"
    );
    let path = format!("/projects/app/releases/{id}");
    let revision = text(&release["revision"]);
    for body in [
        json!({"version": "1.4.1", "cancelled": false}),
        json!({"version": "1.4.0", "cancelled": true}),
    ] {
        let refused = fixture
            .send(
                "PUT",
                &path,
                Some(body),
                Some(revision),
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(code(&refused), "release_run_active");
    }
    let refused = fixture
        .send("DELETE", &path, None, Some(revision), StatusCode::CONFLICT)
        .await;
    assert_eq!(code(&refused), "release_run_active");
    // Its name can.
    let renamed = fixture
        .send(
            "PUT",
            &path,
            Some(json!({"version": "1.4.0", "name": "Renamed", "cancelled": false})),
            Some(revision),
            StatusCode::OK,
        )
        .await;
    assert_eq!(renamed["name"], "Renamed");
    assert_eq!(renamed["run"]["id"], run_id);
}

#[tokio::test]
async fn a_failed_release_is_cut_again_at_the_new_head_and_then_published() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(cut["base_tag"], Value::Null, "the first release");
    let first_run = text(&cut["run"]["id"]).to_string();
    fixture.end(&first_run, false).await;

    let failed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["run"]["id"], first_run.as_str());
    assert_eq!(failed["run"]["failure"], "2 tests failed");
    assert_eq!(failed["head_sha"], first.as_str());

    let second = github.commit("Second (#2)");
    let again = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(again["status"], "in_progress");
    assert_eq!(again["head_sha"], second.as_str());
    let second_run = text(&again["run"]["id"]).to_string();
    assert_ne!(second_run, first_run);

    // The run makes the tag and ends. The tags read a moment ago do not have
    // it; that the run ended since is what makes them be read again.
    github.tag("v0.1.0", &second);
    github.release("v0.1.0");
    fixture.end(&second_run, true).await;
    let published = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(published["status"], "published");
    assert_eq!(published["publication"]["commit"], second.as_str());
    assert_eq!(
        published["publication"]["published_at"],
        "2026-12-20T10:00:00Z"
    );
    assert_eq!(published["changes"]["data"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "tag_exists"
    );
    let refused = fixture
        .send(
            "PUT",
            &format!("/projects/app/releases/{id}"),
            Some(json!({"version": "0.1.0", "cancelled": true})),
            Some(text(&published["revision"])),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(code(&refused), "release_published");

    // Deleting the record leaves the release in the history.
    fixture
        .send(
            "DELETE",
            &format!("/projects/app/releases/{id}"),
            None,
            Some(text(&published["revision"])),
            StatusCode::NO_CONTENT,
        )
        .await;
    let outside = fixture.get("/releases/v0.1.0").await;
    assert_eq!(outside["recorded"], false);
    assert_eq!(outside["status"], "published");
}

#[tokio::test]
async fn a_run_that_ends_well_without_a_tag_did_not_publish() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    fixture.end(text(&cut["run"]["id"]), true).await;
    let release = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(release["status"], "failed");
    assert_eq!(
        release["run"]["failure"],
        "the run ended and tag v0.1.0 does not exist"
    );
}

#[tokio::test]
async fn a_release_follows_its_run_to_the_question_and_to_a_retry() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let project = fixture_project(&fixture).await;

    let mut retry = projection("Release v0.1.0");
    retry.status = RunStatus::Blocked {
        blocked_reason: BlockedReason::HumanInputRequired,
    };
    retry
        .pending_interviews
        .insert("q-1".to_string(), PendingInterviewRecord {
            question:   InterviewQuestionRecord {
                id: "q-1".to_string(),
                text: "Publish this release?".to_string(),
                ..InterviewQuestionRecord::default()
            },
            started_at: Utc::now(),
        });
    retry.stage_entry("verify", 1, first_event_seq(1)).state = StageState::Succeeded;
    retry.stage_entry("gate", 1, first_event_seq(2)).state = StageState::AwaitingInput;
    let mut run = projection("Release v0.1.0");
    run.status = RunStatus::Failed {
        reason: FailureReason::WorkflowError,
    };
    run.superseded_by = Some(retry.spec.run_id);
    fixture.store_run(&run).await;
    fixture.store_run(&retry).await;
    fixture
        .state
        .release_store()
        .record_cut(
            &project,
            &id.parse().unwrap(),
            &text(&planned["revision"]).parse().unwrap(),
            fabro_release::ReleaseCut {
                run_id:        run.spec.run_id,
                tag_name:      "v0.1.0".to_string(),
                base_tag:      None,
                head_sha:      first,
                promoted_from: None,
                branch:        None,
            },
            Utc::now(),
        )
        .await
        .unwrap();

    let releases = fixture.get("/releases").await;
    let release = &releases["data"][0];
    assert_eq!(release["status"], "waiting_for_approval");
    assert_eq!(release["run"]["id"], retry.spec.run_id.to_string());
    assert_eq!(release["run"]["question"]["id"], "q-1");
    assert_eq!(
        release["run"]["stage"],
        json!({"id": "gate@1", "label": "gate"})
    );
    // The question on the attention list says which release it is about.
    let attention = fixture.get("/attention").await;
    assert_eq!(list_of(&attention, "run_id"), [retry
        .spec
        .run_id
        .to_string()]);
    assert_eq!(attention["data"][0]["release_id"], planned["id"]);
    assert_eq!(attention["data"][0]["rollback"], false);
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "release_run_active"
    );
}

#[tokio::test]
async fn two_cuts_at_once_start_one_run() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let path = format!("/projects/app/releases/{}/cut", text(&planned["id"]));
    let (a, b) = tokio::join!(
        fixture.respond("POST", &path, None, None),
        fixture.respond("POST", &path, None, None),
    );
    let mut statuses = [a.status(), b.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT]);
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
}

#[tokio::test]
async fn a_cut_is_refused_with_what_is_wrong() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);

    // Nothing to release.
    assert_eq!(
        fixture
            .cut_refused(id, StatusCode::UNPROCESSABLE_ENTITY)
            .await,
        "branch_not_found"
    );
    let first = github.commit("First (#1)");
    let refused = fixture
        .send(
            "POST",
            &format!("/projects/app/releases/{id}/cut"),
            Some(json!({"base_tag": "release-41"})),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(code(&refused), "base_tag_not_found");

    // The track changed under the planned release.
    let track = fixture.get("/release-tracks/production").await;
    let mut body = json!({
        "name": "Production", "tag_prefix": "v", "version_scheme": "semver", "workflow": "ship",
    });
    let track = fixture
        .send(
            "PUT",
            "/projects/app/release-tracks/production",
            Some(body.clone()),
            Some(text(&track["revision"])),
            StatusCode::OK,
        )
        .await;
    let refused = fixture.cut(id, StatusCode::NOT_FOUND).await;
    assert_eq!(code(&refused), "workflow_not_found");
    assert!(
        text(&refused["errors"][0]["detail"]).contains("fabro repo init --pack sdlc"),
        "{refused}"
    );
    // A calendar version can have a leading zero, and a semantic one cannot.
    fixture.plan(json!({"version": "3.0.0"})).await;
    let mut revision = text(&track["revision"]).to_string();
    let mut calendar = None;
    for scheme in ["calver", "semver"] {
        body["workflow"] = json!("release");
        body["version_scheme"] = json!(scheme);
        let track = fixture
            .send(
                "PUT",
                "/projects/app/release-tracks/production",
                Some(body.clone()),
                Some(&revision),
                StatusCode::OK,
            )
            .await;
        revision = text(&track["revision"]).to_string();
        if scheme == "calver" {
            calendar = Some(fixture.plan(json!({"version": "2026.04.1"})).await);
        }
    }
    assert_eq!(
        fixture
            .cut_refused(
                text(&calendar.unwrap()["id"]),
                StatusCode::UNPROCESSABLE_ENTITY
            )
            .await,
        "invalid_version"
    );

    // Someone made the tag after the release was planned.
    github.tag("v3.0.0", &first);
    assert_eq!(
        fixture.cut_refused("v3.0.0", StatusCode::CONFLICT).await,
        "tag_exists"
    );
    assert!(fixture.materializer.captured_inputs().is_empty());
}

#[tokio::test]
async fn a_repository_without_the_workflow_says_how_to_add_it() {
    let fixture = fixture_with(&[("README.md", "hello\n")], true).await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let refused = fixture
        .cut(text(&planned["id"]), StatusCode::NOT_FOUND)
        .await;
    assert_eq!(code(&refused), "workflow_not_found");
    assert!(
        text(&refused["errors"][0]["detail"]).contains("fabro repo init --pack sdlc"),
        "{refused}"
    );
}

// -- More tracks ------------------------------------------------------------

#[tokio::test]
async fn a_new_track_takes_the_tags_that_fit_it_as_its_history() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.4.0", &first);
    let second = github.commit("Second (#2)");
    github.tag("v1.5.0-beta.1", &second);
    let third = github.commit("Third (#3)");
    github.tag("v1.5.0-beta.2", &third);
    let before = fixture.get("/releases").await;
    assert_eq!(before["untracked_tags"]["total"], 2);

    let path = "/projects/app/release-tracks";
    let body = json!({
        "name": "Beta", "suffix": "beta", "cut": "ask", "cadence": "0 9 * * 4",
    });
    let beta = fixture
        .send("POST", path, Some(body.clone()), None, StatusCode::CREATED)
        .await;
    assert_eq!(beta["id"], "beta");
    assert_eq!(beta["is_default"], false);
    assert_eq!(beta["tag_prefix"], "v");
    assert_eq!(beta["workflow"], "release");
    assert_eq!(beta["cut"], "ask");

    let releases = fixture.get("/releases?track=beta").await;
    assert_eq!(releases["untracked_tags"]["total"], 0);
    assert_eq!(list_of(&releases, "version"), [
        "1.5.0-beta.2",
        "1.5.0-beta.1"
    ]);
    assert_eq!(releases["data"][0]["base_tag"], "v1.5.0-beta.1");
    assert_eq!(releases["data"][0]["prerelease"], true);
    let detail = fixture.get("/releases/v1.5.0-beta.2").await;
    assert_eq!(detail["changes"]["data"][0]["title"], "Third (#3)");
    let unreleased = fixture.get("/unreleased?track=beta").await;
    assert_eq!(unreleased["suggested_version"], "1.5.0-beta.3");
    assert_eq!(unreleased["base_tag"], "v1.5.0-beta.2");
    // Production is still at its own last release.
    let unreleased = fixture.get("/unreleased").await;
    assert_eq!(unreleased["base_tag"], "v1.4.0");
    assert_eq!(unreleased["suggested_version"], "1.5.0");

    for (change, status, expected) in [
        (
            json!({"id": "beta", "suffix": "rc"}),
            StatusCode::CONFLICT,
            "release_track_exists",
        ),
        (
            json!({"id": "other"}),
            StatusCode::CONFLICT,
            "release_suffix_taken",
        ),
        (
            json!({"suffix": "rc", "branch": "fabro/integration"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_branch",
        ),
    ] {
        let mut body = body.clone();
        body.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let refused = fixture.send("POST", path, Some(body), None, status).await;
        assert_eq!(code(&refused), expected, "{change}");
    }
    let mut unreadable = body;
    unreadable["suffix"] = json!("rc");
    unreadable["cadence"] = json!("now and then");
    fixture
        .send(
            "POST",
            path,
            Some(unreadable),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
}

#[tokio::test]
async fn the_default_track_moves_and_an_unused_one_is_deleted() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let path = "/projects/app/release-tracks";
    let beta = fixture
        .send(
            "POST",
            path,
            Some(json!({"name": "Beta", "suffix": "beta", "promotes_from": "production"})),
            None,
            StatusCode::CREATED,
        )
        .await;
    let replaced = fixture
        .send(
            "PUT",
            &format!("{path}/beta"),
            Some(json!({
                "name": "Beta", "tag_prefix": "v", "version_scheme": "semver",
                "workflow": "release", "is_default": true,
            })),
            Some(text(&beta["revision"])),
            StatusCode::OK,
        )
        .await;
    assert_eq!(replaced["promotes_from"], "production", "it was not named");
    let tracks = fixture.get("/release-tracks").await;
    let defaults = tracks["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|track| track["is_default"] == true)
        .map(|track| text(&track["id"]))
        .collect::<Vec<_>>();
    assert_eq!(defaults, ["beta"]);
    let planned = fixture.plan(json!({})).await;
    assert_eq!(planned["track_id"], "beta");
    assert_eq!(planned["version"], "0.1.0-beta.1");

    let delete = async |track: &str, expected: StatusCode| {
        let revision = fixture.get(&format!("/release-tracks/{track}")).await["revision"].clone();
        fixture
            .send(
                "DELETE",
                &format!("{path}/{track}"),
                None,
                Some(text(&revision)),
                expected,
            )
            .await
    };
    assert_eq!(
        code(&delete("beta", StatusCode::CONFLICT).await),
        "release_track_default"
    );
    let release = fixture
        .plan(json!({"track": "production", "version": "1.0.0"}))
        .await;
    assert_eq!(
        code(&delete("production", StatusCode::CONFLICT).await),
        "release_track_in_use"
    );
    fixture
        .send(
            "DELETE",
            &format!("/projects/app/releases/{}", text(&release["id"])),
            None,
            Some(text(&release["revision"])),
            StatusCode::NO_CONTENT,
        )
        .await;
    // The beta track is promoted from it.
    assert_eq!(
        code(&delete("production", StatusCode::CONFLICT).await),
        "release_track_in_use"
    );
    let beta = fixture.get("/release-tracks/beta").await;
    fixture
        .send(
            "PUT",
            &format!("{path}/beta"),
            Some(json!({
                "name": "Beta", "tag_prefix": "v", "version_scheme": "semver",
                "workflow": "release", "promotes_from": null,
            })),
            Some(text(&beta["revision"])),
            StatusCode::OK,
        )
        .await;
    delete("production", StatusCode::NO_CONTENT).await;
    let left = fixture.get("/release-tracks").await;
    assert_eq!(list_of(&left, "id"), ["beta"]);
}

// -- Cutting on a date ------------------------------------------------------

/// The server's clock in these tests: ten in the morning, today.
fn morning() -> DateTime<Utc> {
    Utc::now()
        .date_naive()
        .and_hms_opt(10, 0, 0)
        .unwrap()
        .and_utc()
}

fn day(at: DateTime<Utc>) -> String {
    at.date_naive().to_string()
}

async fn round(fixture: &Fixture, now: DateTime<Utc>) {
    schedule::run_round(Arc::clone(&fixture.state), now).await;
}

async fn change_track(fixture: &Fixture, change: Value) {
    let track = fixture.get("/release-tracks/production").await;
    let mut body = json!({
        "name": "Production", "tag_prefix": "v", "version_scheme": "semver", "workflow": "release",
    });
    body.as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    fixture
        .send(
            "PUT",
            "/projects/app/release-tracks/production",
            Some(body),
            Some(text(&track["revision"])),
            StatusCode::OK,
        )
        .await;
}

/// The due releases on the attention list.
async fn due(fixture: &Fixture) -> Vec<Value> {
    fixture.get("/attention").await["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "release_due")
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_release_is_cut_on_its_date_and_not_before() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let now = morning();
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now)}))
        .await;
    let id = text(&planned["id"]);
    assert_eq!(
        planned["schedule"],
        json!({
            "due_at": format!("{}T00:00:00Z", day(now)),
            "due": true, "automatic": true, "refusal": null,
        })
    );
    fixture.plan(json!({"version": "1.1.0"})).await;

    round(&fixture, now - TimeDelta::days(1)).await;
    assert!(fixture.materializer.captured_inputs().is_empty());

    let head = fixture.github.commit("Second (#2)");
    round(&fixture, now).await;
    round(&fixture, now + TimeDelta::minutes(1)).await;
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured.len(), 1, "once, and only the one with a date");
    assert_eq!(captured[0].target.sha.as_deref(), Some(head.as_str()));
    let cut = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(cut["status"], "in_progress");
    assert_eq!(cut["schedule"], Value::Null);
    let run = fixture
        .send(
            "GET",
            &format!("/runs/{}", text(&cut["run"]["id"])),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(run["labels"]["fabro.trigger"], "schedule");

    // A run that fails is for a person to look at.
    fixture.end(text(&cut["run"]["id"]), false).await;
    round(&fixture, now + TimeDelta::days(1)).await;
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
}

#[tokio::test]
async fn a_release_cut_on_its_date_acts_for_whoever_planned_it() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let now = morning();
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now)}))
        .await;
    let id = text(&planned["id"]);
    round(&fixture, now).await;

    let cut = fixture.get(&format!("/releases/{id}")).await;
    let run = fixture
        .send(
            "GET",
            &format!("/runs/{}", text(&cut["run"]["id"])),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    // The fixture plans as the dev-token user.
    assert_eq!(run["acting_user"]["login"], "dev", "{run}");
}

#[tokio::test]
async fn a_date_that_was_missed_is_made_up_for() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let now = morning();
    fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now - TimeDelta::days(9))}))
        .await;
    let cancelled = fixture
        .plan(json!({"version": "0.9.0", "target_date": day(now - TimeDelta::days(9))}))
        .await;
    fixture
        .send(
            "PUT",
            &format!("/projects/app/releases/{}", text(&cancelled["id"])),
            Some(json!({
                "version": "0.9.0", "target_date": day(now - TimeDelta::days(9)), "cancelled": true,
            })),
            Some(text(&cancelled["revision"])),
            StatusCode::OK,
        )
        .await;
    round(&fixture, now).await;
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
}

#[tokio::test]
async fn a_track_that_asks_says_that_a_release_is_due() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    change_track(&fixture, json!({"cut": "ask"})).await;
    let now = morning();
    fixture
        .plan(json!({"version": "1.1.0", "target_date": day(now + TimeDelta::days(2))}))
        .await;
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now)}))
        .await;
    round(&fixture, now).await;
    assert!(fixture.materializer.captured_inputs().is_empty());
    assert_eq!(planned["schedule"]["automatic"], false);
    let items = due(&fixture).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["release_id"], planned["id"]);
    assert_eq!(items[0]["run_id"], Value::Null);
    assert_eq!(items[0]["title"], "Release v1.0.0");

    fixture.cut(text(&planned["id"]), StatusCode::CREATED).await;
    assert!(due(&fixture).await.is_empty());
}

#[tokio::test]
async fn an_automatic_cut_that_is_refused_is_said_and_tried_again_later() {
    let fixture = fixture().await;
    let now = morning();
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now)}))
        .await;
    let id = text(&planned["id"]);
    assert!(due(&fixture).await.is_empty(), "the server will cut it");
    // The repository has no commit.
    round(&fixture, now).await;
    let refused = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(refused["status"], "planned");
    let refusal = &refused["schedule"]["refusal"];
    assert_eq!(refusal["code"], "branch_not_found");
    assert!(refusal["detail"].is_string());
    assert_eq!(
        refusal["retry_at"]
            .as_str()
            .unwrap()
            .parse::<DateTime<Utc>>()
            .unwrap(),
        now + TimeDelta::hours(1)
    );
    let items = due(&fixture).await;
    assert_eq!(items.len(), 1);
    assert!(text(&items[0]["summary"]).contains("not cut"), "{items:?}");

    // It could be cut now, and is left alone for an hour all the same.
    fixture.github.commit("First (#1)");
    fixture.pushed().await;
    fixture.github.take_requests();
    round(&fixture, now + TimeDelta::minutes(30)).await;
    assert!(fixture.github.take_requests().is_empty());
    assert!(fixture.materializer.captured_inputs().is_empty());
    round(&fixture, now + TimeDelta::hours(1)).await;
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
    assert!(due(&fixture).await.is_empty());
}

#[tokio::test]
async fn two_releases_of_a_track_are_not_cut_at_once() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let now = morning();
    let first = fixture.plan(json!({"version": "1.0.0"})).await;
    fixture.cut(text(&first["id"]), StatusCode::CREATED).await;
    let second = fixture
        .plan(json!({"version": "1.1.0", "target_date": day(now)}))
        .await;
    round(&fixture, now).await;
    let second = fixture
        .get(&format!("/releases/{}", text(&second["id"])))
        .await;
    assert_eq!(second["schedule"]["refusal"]["code"], "release_track_busy");
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
}

#[tokio::test]
async fn a_cadence_plans_the_next_release_once_one_is_out() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    change_track(&fixture, json!({"cadence": "0 9 * * *"})).await;
    let now = morning();
    let planned = fixture
        .plan(json!({"version": "1.0.0", "target_date": day(now)}))
        .await;
    assert_eq!(
        planned["schedule"]["due_at"],
        format!("{}T09:00:00Z", day(now)),
        "at the time the cadence names"
    );
    round(&fixture, now).await;
    let cut = fixture
        .get(&format!("/releases/{}", text(&planned["id"])))
        .await;
    assert_eq!(cut["status"], "in_progress");
    assert_eq!(fixture.get("/releases").await["meta"]["total"], 1);

    fixture.end(text(&cut["run"]["id"]), true).await;
    fixture.github.tag("v1.0.0", text(&cut["head_sha"]));
    fixture.pushed().await;
    round(&fixture, now).await;
    round(&fixture, now).await;
    let releases = fixture.get("/releases").await;
    assert_eq!(list_of(&releases, "version"), ["1.1.0", "1.0.0"]);
    assert_eq!(releases["data"][0]["status"], "planned");
    assert_eq!(
        releases["data"][0]["target_date"],
        day(now + TimeDelta::days(1))
    );
    assert_eq!(releases["data"][0]["created_by"]["kind"], "system");
}

// -- Releases that a merge publishes ------------------------------------------

/// Release `1.0.0`, approved, with its commit in pull request 9.
struct Approved {
    fixture: Fixture,
    id:      String,
    head:    String,
    commit:  String,
}

impl Approved {
    async fn new() -> Self {
        let fixture = fixture().await;
        let head = fixture.github.commit("First (#1)");
        let planned = fixture.plan(json!({"version": "1.0.0"})).await;
        let id = text(&planned["id"]).to_string();
        let cut = fixture.cut(&id, StatusCode::CREATED).await;
        let commit = fixture.github.side_commit(
            "Release 1.0.0\n\nThe first.\n\n## New\n\n- All of it.\n\nFabro-Release: v1.0.0",
            &head,
        );
        fixture
            .end_proposing(text(&cut["run"]["id"]), 9, &commit)
            .await;
        Self {
            fixture,
            id,
            head,
            commit,
        }
    }

    async fn release(&self) -> Value {
        self.fixture.get(&format!("/releases/{}", self.id)).await
    }

    /// What the merge of the pull request leaves on `main`: a merge commit.
    fn merge(&self) -> String {
        let merge = self.fixture.github.commit_with(
            "Merge pull request #9 from acme/fabro/release/v1.0.0\n\nRelease v1.0.0",
            &[&self.commit],
        );
        self.fixture.github.close(9, Some(&merge));
        merge
    }

    /// The same as a squash or a rebase, which write the commit anew.
    fn squash(&self) -> String {
        let squashed = self.fixture.github.commit("Release v1.0.0 (#9)");
        self.fixture.github.close(9, Some(&squashed));
        squashed
    }

    /// The push of the merge arrives, and the scheduler has its round.
    async fn landed(&self) -> Value {
        self.fixture.pushed().await;
        round(&self.fixture, morning()).await;
        self.release().await
    }
}

#[tokio::test]
async fn an_approved_release_is_published_when_its_pull_request_merges() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    let waiting = approved.release().await;
    assert_eq!(waiting["status"], "approved");
    assert_eq!(
        waiting["pull_request"],
        json!({
            "number": 9,
            "url": "https://github.com/acme/app/pull/9",
            "state": "open",
            "problem": null,
        })
    );
    // A person has to merge it.
    let attention = approved.fixture.get("/attention").await;
    assert_eq!(list_of(&attention, "kind"), ["release_approved"]);
    let item = &attention["data"][0];
    assert_eq!(item["release_id"], waiting["id"]);
    assert_eq!(item["run_id"], Value::Null);
    assert_eq!(item["title"], "Release v1.0.0");
    assert_eq!(
        item["summary"],
        "Approved. Merge pull request #9 to publish it"
    );
    assert_eq!(waiting["publication"], Value::Null);
    assert_eq!(waiting["run"]["failure"], Value::Null);
    round(&approved.fixture, morning()).await;
    assert!(github.take_written().is_empty(), "nothing before the merge");

    // The branch moved on before the merge, which keeps the approved commit.
    github.commit("Second (#2)");
    approved.merge();
    let published = approved.landed().await;
    assert_eq!(published["status"], "published");
    assert_eq!(
        approved.fixture.get("/attention").await["data"],
        json!([]),
        "nothing is left to do"
    );
    assert_eq!(published["pull_request"], Value::Null);
    assert_eq!(published["publication"]["commit"], approved.commit.as_str());
    assert_eq!(
        published["publication"]["notes"],
        "The first.\n\n## New\n\n- All of it."
    );
    assert_eq!(github.take_written(), [
        "tag object: Release 1.0.0 (production)".to_string(),
        format!("tag v1.0.0 at {}", approved.commit),
        "release v1.0.0".to_string(),
    ]);
    // The release's own commit is no change in it, and its merge is none in
    // the next one.
    let changes = published["changes"].clone();
    assert_eq!(list_of(&changes, "commit"), [approved.head.as_str()]);
    let unreleased = approved.fixture.get("/unreleased").await;
    assert_eq!(list_of(&unreleased["changes"], "title"), ["Second (#2)"]);

    for _ in 0..2 {
        approved.landed().await;
    }
    assert!(github.take_written().is_empty(), "nothing is done twice");
}

#[tokio::test]
async fn a_rewritten_release_commit_is_tagged_only_with_the_approved_files() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    let squashed = approved.squash();
    github.with(|repository| {
        repository
            .trees
            .insert(squashed.clone(), approved.commit.clone());
    });
    let published = approved.landed().await;
    assert_eq!(published["status"], "published");
    assert_eq!(published["publication"]["commit"], squashed.as_str());

    // After the branch moved on, the squashed commit has other files.
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    github.commit("Second (#2)");
    let squashed = approved.squash();
    let failed = approved.landed().await;
    assert_eq!(failed["status"], "failed");
    let reason = text(&failed["run"]["failure"]);
    assert!(reason.contains("was squashed or rebased"), "{reason}");
    assert!(reason.contains(&squashed), "{reason}");
    assert_eq!(failed["pull_request"]["state"], "merged");
    assert_eq!(failed["pull_request"]["problem"], reason);
    assert!(github.take_written().is_empty());
    // What it says to do works.
    let again = approved
        .fixture
        .cut(&approved.id, StatusCode::CREATED)
        .await;
    assert_eq!(again["status"], "in_progress");
    assert_eq!(again["head_sha"], squashed.as_str());
}

#[tokio::test]
async fn a_pull_request_that_is_closed_publishes_nothing_until_it_merges_after_all() {
    let approved = Approved::new().await;
    approved.fixture.github.close(9, None);
    let failed = approved.landed().await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["pull_request"]["state"], "closed");
    let reason = text(&failed["run"]["failure"]);
    assert!(reason.contains("closed without merging"), "{reason}");
    assert_eq!(
        approved.fixture.get("/attention").await["data"],
        json!([]),
        "a failed release is not one to merge"
    );
    assert!(approved.fixture.github.take_written().is_empty());

    approved.merge();
    assert_eq!(approved.landed().await["status"], "published");
}

#[tokio::test]
async fn a_half_published_release_is_finished_later() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    approved.merge();
    github.with(|repository| repository.refused = vec!["POST /git/refs"]);
    let waiting = approved.landed().await;
    assert_eq!(waiting["status"], "approved", "it is tried again");
    let problem = text(&waiting["pull_request"]["problem"]);
    assert!(
        problem.contains("Resource not accessible by integration"),
        "{problem}"
    );

    github.with(|repository| repository.refused = vec!["POST /releases"]);
    let tagged = approved.landed().await;
    assert_eq!(tagged["status"], "published", "the tag is on GitHub");
    assert_eq!(tagged["publication"]["url"], Value::Null);

    github.with(|repository| repository.refused.clear());
    github.take_written();
    // Not at once, and without a push to say so.
    round(&approved.fixture, morning()).await;
    assert!(github.take_written().is_empty());
    round(&approved.fixture, morning() + TimeDelta::minutes(11)).await;
    assert_eq!(github.take_written(), ["release v1.0.0"]);
    let published = approved.release().await;
    assert!(published["publication"]["url"].is_string());
}

#[tokio::test]
async fn what_was_not_approved_is_not_published() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    let extra = github.side_commit("One more thing", &approved.commit);
    github.propose(9, &extra);
    approved.fixture.pushed().await;
    let waiting = approved.release().await;
    assert_eq!(waiting["status"], "approved");
    let problem = text(&waiting["pull_request"]["problem"]);
    assert!(
        problem.contains("no longer ends with the approved commit"),
        "{problem}"
    );
    let merge = github.commit_with("Merge pull request #9", &[&extra]);
    github.close(9, Some(&merge));
    assert_eq!(approved.landed().await["status"], "failed");

    // Another branch than the one the release is cut from.
    let approved = Approved::new().await;
    approved.merge();
    let github = &approved.fixture.github;
    github.with(|repository| {
        repository.proposed.get_mut(&9).unwrap()["base"]["ref"] = json!("next");
    });
    let failed = approved.landed().await;
    let reason = text(&failed["run"]["failure"]);
    assert!(
        reason.contains("merges into next and not into main"),
        "{reason}"
    );

    // A commit that is not on top of the one that was cut.
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    approved.merge();
    github.with(|repository| {
        repository
            .commits
            .get_mut(&approved.commit)
            .unwrap()
            .parents = vec![sha(77)];
    });
    let failed = approved.landed().await;
    let reason = text(&failed["run"]["failure"]);
    assert!(
        reason.contains("is not a release commit of v1.0.0"),
        "{reason}"
    );
    assert!(github.take_written().is_empty());

    // The tag was made by hand somewhere else.
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    approved.merge();
    github.tag("v1.0.0", &approved.head);
    let published = approved.landed().await;
    assert_eq!(published["status"], "published");
    assert_eq!(published["publication"]["commit"], approved.head.as_str());
    assert!(github.take_written().is_empty());
}

#[tokio::test]
async fn a_cancelled_release_is_not_published_by_the_merge() {
    let approved = Approved::new().await;
    let release = approved.release().await;
    let path = format!("/projects/app/releases/{}", approved.id);
    approved
        .fixture
        .send(
            "PUT",
            &path,
            Some(json!({"version": "1.0.0", "cancelled": true})),
            Some(text(&release["revision"])),
            StatusCode::OK,
        )
        .await;
    approved.merge();
    let cancelled = approved.landed().await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["pull_request"], Value::Null);
    assert!(approved.fixture.github.take_written().is_empty());
}

#[tokio::test]
async fn a_pull_request_that_cannot_be_read_is_said_so() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    github.with(|repository| repository.refused = vec!["/pulls/9"]);
    let waiting = approved.release().await;
    assert_eq!(waiting["status"], "approved");
    assert_eq!(waiting["pull_request"]["state"], "unknown");
    assert!(waiting["pull_request"]["problem"].is_string());
}

#[tokio::test]
async fn a_merge_is_found_without_a_webhook_however_late_it_comes() {
    let approved = Approved::new().await;
    let github = &approved.fixture.github;
    let later = morning() + TimeDelta::days(30);
    round(&approved.fixture, later).await;
    approved.merge();
    // The next look forgets nothing by itself: a minute has to pass, or here
    // the cache.
    approved.fixture.state.releases.forget("acme/app");
    round(&approved.fixture, later + TimeDelta::minutes(1)).await;
    assert!(github.take_written().is_empty());
    round(&approved.fixture, later + TimeDelta::minutes(6)).await;
    assert_eq!(approved.release().await["status"], "published");
}

#[tokio::test]
async fn the_next_release_is_not_cut_while_one_waits_for_its_merge() {
    let approved = Approved::new().await;
    let fixture = &approved.fixture;
    let now = morning();
    let next = fixture
        .plan(json!({"version": "1.1.0", "target_date": day(now)}))
        .await;
    round(fixture, now).await;
    let next = fixture
        .get(&format!("/releases/{}", text(&next["id"])))
        .await;
    let refusal = &next["schedule"]["refusal"];
    assert_eq!(refusal["code"], "release_track_busy");
    assert_eq!(
        refusal["detail"],
        "release 1.0.0 of the same track waits for its pull request to merge"
    );
}

// -- Demo -------------------------------------------------------------------

#[tokio::test]
async fn the_demo_has_a_release_in_every_status() {
    let app = build_test_router(crate::test_support::test_app_state());
    let get = async |path: &str| {
        let request = Request::get(format!("/api/v1{path}"))
            .header("X-Fabro-Demo", "1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        fabro_test::expect_axum_json(response, StatusCode::OK, path).await
    };
    let releases = get("/projects/api-server/releases").await;
    let _: PaginatedReleaseList = serde_json::from_value(releases.clone()).unwrap();
    assert_eq!(list_of(&releases, "status"), [
        "planned",
        "waiting_for_approval",
        "in_progress",
        "planned",
        "failed",
        "approved",
        "deployed",
        "published",
        "published",
        "deployed",
        "cancelled",
        "published",
        "published",
        // Older releases, so that release metrics have a history.
        "published",
        "published",
        "published",
        "published",
        "published",
    ]);
    for release in releases["data"].as_array().unwrap() {
        let detail = get(&format!(
            "/projects/api-server/releases/{}",
            text(&release["id"])
        ))
        .await;
        let run = detail["run"].clone();
        let _: Release = serde_json::from_value(detail).unwrap();
        if run.is_object() {
            // The release page links to its run.
            let run_page = get(&format!("/runs/{}", text(&run["id"]))).await;
            assert_eq!(run_page["title"], run["title"]);
        }
    }

    // The gate shown on the release page is the run's own question, with the
    // draft that the workflow shows, and the run is on the attention list.
    let waiting = &releases["data"][1]["run"];
    let questions = get(&format!("/runs/{}/questions", text(&waiting["id"]))).await;
    assert_eq!(list_of(&questions, "id"), [text(
        &waiting["question"]["id"]
    )]);
    let shown = text(&questions["data"][0]["context_display"]);
    assert!(shown.contains("<!-- changelog:start -->"), "{shown}");
    let attention = get("/projects/api-server/attention").await;
    let listed = attention["data"].as_array().unwrap();
    let asked = listed.iter().find(|item| item["run_id"] == waiting["id"]);
    assert_eq!(asked.unwrap()["release_id"], releases["data"][1]["id"]);
    assert!(listed.iter().any(|item| item["kind"] == "release_approved"));

    // The rollback of the release that is out asks too, on the same page.
    let out = get("/projects/api-server/releases/v1.4.0").await;
    let rollback = &out["rollbacks"][0];
    assert_eq!(rollback["status"], "waiting_for_approval");
    let run = text(&rollback["run_id"]);
    let asks = listed.iter().find(|item| item["run_id"] == run).unwrap();
    assert_eq!(asks["release_id"], out["id"]);
    assert_eq!(asks["rollback"], true);
    let questions = get(&format!("/runs/{run}/questions")).await;
    let shown = text(&questions["data"][0]["context_display"]);
    assert!(shown.contains("### Undone"), "{shown}");

    // Nothing is stored, but cutting a new release leads to a page that
    // follows its run.
    let cut = get("/projects/api-server/releases/01kjzv00000000000000000170").await;
    assert_eq!(cut["status"], "in_progress");
    get(&format!("/runs/{}", text(&cut["run"]["id"]))).await;
    for project in ["api-server", "web-dashboard"] {
        let unreleased = get(&format!("/projects/{project}/unreleased")).await;
        assert!(
            !unreleased["changes"]["data"].as_array().unwrap().is_empty(),
            "{project}"
        );
        get(&format!("/projects/{project}/release-tracks/production")).await;
    }
}

#[tokio::test]
async fn the_demo_has_a_track_on_an_integration_branch() {
    let app = build_test_router(crate::test_support::test_app_state());
    let get = async |path: &str| {
        let request = Request::get(format!("/api/v1/projects/web-dashboard{path}"))
            .header("X-Fabro-Demo", "1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        fabro_test::expect_axum_json(response, StatusCode::OK, path).await
    };
    let track = get("/release-tracks/production").await;
    assert_eq!(track["branch"], "next");
    let releases = get("/releases").await;
    let _: PaginatedReleaseList = serde_json::from_value(releases.clone()).unwrap();
    assert_eq!(list_of(&releases, "tag"), ["v0.2.0", "v0.1.0"]);
    assert_eq!(releases["untracked_tags"]["total"], 0);

    // One release has landed on main, and one waits for its pull request.
    let landed = get("/releases/v0.1.0").await;
    assert_eq!(landed["landing"]["state"], "landed");
    assert_eq!(landed["landing"]["level"]["method"], "fast_forward");
    let waiting = get("/releases/v0.2.0").await;
    let _: Release = serde_json::from_value(waiting.clone()).unwrap();
    assert_eq!(waiting["landing"]["state"], "open");
    assert_eq!(waiting["landing"]["pull_request"]["number"], 61);
    assert_eq!(waiting["landing"]["into"], "main");
    assert_eq!(
        waiting["divergence"],
        json!({
            "branch": "next", "default_branch": "main", "exists": true,
            "ahead_by": 3, "behind_by": 1,
        })
    );
    // An item merged into main, not next.
    let reconciliation = &waiting["plan"]["reconciliation"];
    let wrong = &reconciliation["wrong_branch"][0];
    assert_eq!(wrong["merged_into"], "main");
    assert_eq!(wrong["expected"], "next");
    assert_eq!(
        reconciliation["missing"][0]["item"]["key"], wrong["key"],
        "it is missing from the release too"
    );
    assert_eq!(reconciliation["included"].as_array().unwrap().len(), 1);

    let unreleased = get("/unreleased").await;
    assert_eq!(unreleased["branch"], "next");
    assert_eq!(unreleased["base_tag"], "v0.2.0");
    assert_eq!(unreleased["divergence"]["ahead_by"], 3);
    assert_eq!(unreleased["suggested_version"], "0.3.0");
}

#[tokio::test]
async fn the_demo_has_items_in_every_state_and_a_release_that_is_due() {
    let app = build_test_router(crate::test_support::test_app_state());
    let send = async |method: &str, path: &str, body: Option<Value>, expected: StatusCode| {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("X-Fabro-Demo", "1");
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        fabro_test::expect_axum_json(response, expected, format!("{method} {path}")).await
    };
    let get = async |path: &str| send("GET", path, None, StatusCode::OK).await;

    let items = get("/projects/api-server/planned-items").await;
    let _: fabro_api::types::PlannedItemListResponse =
        serde_json::from_value(items.clone()).unwrap();
    let mut states = list_of(&items, "state");
    states.sort_unstable();
    states.dedup();
    assert_eq!(states, [
        "building",
        "in_review",
        "merged",
        "planned",
        "released",
        "shaping"
    ]);
    for item in items["data"].as_array().unwrap() {
        for run in item["runs"].as_array().unwrap() {
            let page = get(&format!("/runs/{}", text(&run["id"]))).await;
            assert_eq!(page["title"], run["title"]);
        }
    }
    let unscheduled = get("/projects/api-server/planned-items?unscheduled=true").await;
    assert_eq!(unscheduled["data"].as_array().unwrap().len(), 2);

    let waiting = get("/projects/api-server/releases/v1.5.0").await;
    let found = &waiting["plan"]["reconciliation"];
    for group in ["included", "missing", "unplanned"] {
        assert!(!found[group].as_array().unwrap().is_empty(), "{group}");
    }

    let tracks = get("/projects/api-server/release-tracks").await;
    assert_eq!(list_of(&tracks, "id"), ["production", "beta"]);
    fabro_automation::parse_schedule_expression(text(&tracks["data"][0]["cadence"])).unwrap();
    let betas = get("/projects/api-server/releases?track=beta").await;
    assert_eq!(list_of(&betas, "status"), [
        "planned",
        "deployed",
        "published",
        "published"
    ]);
    let attention = get("/projects/api-server/attention").await;
    let due = attention["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "release_due")
        .unwrap();
    assert_eq!(due["release_id"], betas["data"][0]["id"]);

    let created = send(
        "POST",
        "/projects/api-server/planned-items",
        Some(json!({"title": "New one"})),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(created["title"], "New one");
    let key = text(&found["missing"][0]["item"]["key"]);
    let chosen = send(
        "PUT",
        &format!("/projects/api-server/releases/v1.5.0/carry-over/{key}"),
        Some(json!({"release_id": null})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        chosen["plan"]["reconciliation"]["missing"][0]["carry_over"]["chosen"],
        true
    );
}
