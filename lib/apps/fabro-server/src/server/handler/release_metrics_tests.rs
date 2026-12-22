//! Release metrics against a fake GitHub: what each measure covers, what it
//! leaves out, and that nothing is read from GitHub per release.

use std::time::Instant;

use chrono::{DateTime, Utc};
use fabro_release::{NewRelease, ReleaseCut, StoredChanges, StoredRollback};
use fabro_store::RunProjection;
use fabro_store::platform_records::{InterviewAnsweredRecord, PlatformRecord};
use fabro_types::{PullRequestLink, RunId};
use serde_json::{Value, json};

use super::super::super::run_records;
use super::super::release_fixture::{Fixture, code, fixture, projection, text};
use super::*;

const DAY: u64 = 86_400;

fn at(timestamp: &str) -> DateTime<Utc> {
    timestamp.parse().unwrap()
}

/// A run that opened pull request `number`, created at `created`.
fn pull_request_run(title: &str, number: u64, created: DateTime<Utc>) -> RunProjection {
    // A run's creation is read from its id.
    let mut spec = projection(title).spec;
    spec.run_id = RunId::with_timestamp(created, u128::from(number));
    let mut run = RunProjection::new(title.to_string(), spec, created);
    run.pull_request = Some(PullRequestLink {
        owner: "acme".to_string(),
        repo: "app".to_string(),
        number,
    });
    run
}

async fn metrics(fixture: &Fixture, query: &str) -> Value {
    fixture.get(&format!("/release-metrics?{query}")).await
}

async fn project_id(fixture: &Fixture) -> fabro_project::ProjectId {
    fixture
        .state
        .project_store()
        .get_by_repository("acme/app")
        .await
        .unwrap()
        .unwrap()
        .id
}

fn left_out(measure: &Value) -> Vec<(&str, u64)> {
    measure["left_out"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| (text(&gap["reason"]), gap["releases"].as_u64().unwrap()))
        .collect()
}

/// A release made outside Fabro, and one Fabro cut twice, answered and
/// rolled back.
async fn history(fixture: &Fixture) -> (String, String) {
    let github = &fixture.github;
    let first = github.commit("Add login (#1)");
    github.tag("v1.0.0", &first);
    github.release("v1.0.0");
    github.commit("Add search (#2)");
    github.commit("Fix typo");
    // The GitHub Releases of the fake are published on 2026-12-20 at ten.
    fixture
        .store_run(&pull_request_run("Search", 2, at("2026-12-17T10:00:00Z")))
        .await;

    let planned = fixture.plan(json!({"version": "1.1.0"})).await;
    let id = text(&planned["id"]).to_string();
    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    fixture.end(text(&cut["run"]["id"]), false).await;
    let again = fixture.cut(&id, StatusCode::CREATED).await;
    let run_id = text(&again["run"]["id"]).to_string();
    let head = text(&again["head_sha"]).to_string();
    run_records::append(
        &fixture.state,
        run_id.parse().unwrap(),
        PlatformRecord::InterviewAnswered(InterviewAnsweredRecord {
            question:  "q-gate".to_string(),
            principal: None,
            channel:   None,
            text:      Some("Publish v1.1.0?".to_string()),
            answer:    Some("Approve".to_string()),
        }),
    )
    .await
    .unwrap();
    github.tag("v1.1.0", &head);
    github.release("v1.1.0");
    fixture.end(&run_id, true).await;
    fixture
        .state
        .release_store()
        .record_rollback(&project_id(fixture).await, &StoredRollback {
            run_id:        RunId::new(),
            track_id:      "production".parse().unwrap(),
            from_tag:      "v1.1.0".to_string(),
            from_sha:      head.clone(),
            to_tag:        "v1.0.0".to_string(),
            to_sha:        first,
            deploy_target: None,
            started_by:    fabro_types::Principal::System {
                system_kind: fabro_types::SystemActorKind::Watchdog,
            },
            created_at:    Utc::now(),
        })
        .await
        .unwrap();
    (id, run_id)
}

#[tokio::test]
async fn metrics_cover_what_is_known_and_say_what_they_leave_out() {
    let fixture = fixture().await;
    let (id, _) = history(&fixture).await;
    // Opening the release works its changes out, as it always has.
    fixture.get("/releases/v1.1.0").await;
    fixture.github.take_requests();

    let measured = metrics(&fixture, "days=3650").await;

    // Nothing was read from GitHub for a release: the tags are a minute old.
    assert_eq!(fixture.github.take_requests(), Vec::<String>::new());
    assert_eq!(measured["track_id"], "production");
    assert_eq!(measured["releases"], 2);
    assert_eq!(measured["undated"], 0);
    assert_eq!(measured["deploy_lead_time"], Value::Null);
    let series = measured["series"].as_array().unwrap();
    let tags = series
        .iter()
        .map(|point| text(&point["release"]["tag"]))
        .collect::<Vec<_>>();
    assert_eq!(tags, ["v1.0.0", "v1.1.0"]);

    // v1.0.0's changes were never worked out; v1.1.0 has a change a run made
    // three days before it, and a commit no run made.
    let lead = &measured["lead_time"];
    assert_eq!(lead["covered"], 1);
    assert_eq!(lead["changes"], 1);
    assert_eq!(lead["changes_without_run"], 1);
    assert_eq!(lead["median_seconds"], 3 * DAY);
    assert_eq!(left_out(lead), [("changes_unknown", 1)]);

    let recut = &measured["recut"];
    assert_eq!((&recut["count"], &recut["of"]), (&json!(1), &json!(1)));
    assert_eq!(left_out(recut), [("not_recorded", 1)]);
    assert_eq!(measured["rolled_back"]["count"], 1);
    assert_eq!(measured["rolled_back"]["of"], 2);
    assert_eq!(measured["gate_answers"]["total"], 1);
    assert_eq!(measured["gate_answers"]["covered"], 1);
    assert_eq!(left_out(&measured["unplanned"]), [
        ("not_recorded", 1),
        ("nothing_planned", 1)
    ]);
    // No run here has a known cost.
    assert_eq!(left_out(&measured["cost"]), [
        ("changes_unknown", 1),
        ("no_cost", 1)
    ]);

    let point = &series[1];
    assert_eq!(point["release"]["id"], id.as_str());
    assert_eq!(point["recorded"], true);
    assert_eq!(point["released_at"], "2026-12-20T10:00:00Z");
    assert_eq!(point["changes"], 2);
    assert_eq!(point["changes_with_run"], 1);
    assert_eq!(point["lead_time_seconds"], 3 * DAY);
    assert_eq!(point["cuts"], 2);
    assert_eq!(point["gate_answers"], 1);
    assert_eq!(point["rollbacks"], 1);
    assert_eq!(series[0]["changes"], Value::Null);
    assert_eq!(series[0]["cuts"], Value::Null);
}

#[tokio::test]
async fn changes_never_worked_out_are_worked_out_after_the_response() {
    let fixture = fixture().await;
    history(&fixture).await;
    let first = metrics(&fixture, "days=3650").await;
    assert_eq!(left_out(&first["lead_time"]), [("changes_unknown", 2)]);

    let project = project_id(&fixture).await;
    let started = Instant::now();
    loop {
        let stored = fixture
            .state
            .release_store()
            .change_counts(&project)
            .await
            .unwrap();
        if stored.len() == 2 {
            break;
        }
        assert!(
            started.elapsed().as_secs() < 3,
            "the changes were not worked out: {stored:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let second = metrics(&fixture, "days=3650").await;
    assert_eq!(second["lead_time"]["covered"], 1);
    // v1.0.0's one change no run made.
    assert_eq!(left_out(&second["lead_time"]), [("no_run_changes", 1)]);
}

#[tokio::test]
async fn metrics_take_a_track_a_period_or_one_release() {
    let fixture = fixture().await;
    let (id, _) = history(&fixture).await;

    let one = metrics(&fixture, "release=v1.1.0").await;
    assert_eq!(one["from"], Value::Null);
    assert_eq!(one["releases"], 1);
    assert_eq!(one["series"][0]["release"]["id"], id.as_str());
    assert_eq!(one["series"][0]["cuts"], 2);
    let by_id = metrics(&fixture, &format!("release={id}")).await;
    assert_eq!(by_id["series"][0]["release"]["tag"], "v1.1.0");

    // The fake's releases are dated more than a day ago.
    let empty = metrics(&fixture, "days=1").await;
    assert_eq!(empty["releases"], 0);
    assert_eq!(empty["series"], json!([]));
    assert_eq!(empty["lead_time"]["median_seconds"], Value::Null);
    assert_eq!(empty["lead_time"]["covered"], 0);

    let default = metrics(&fixture, "").await;
    let from = at(text(&default["from"]));
    let to = at(text(&default["to"]));
    assert_eq!((to - from).num_days(), 90);

    for (query, status, expected) in [
        ("days=0", StatusCode::BAD_REQUEST, "invalid_period"),
        ("days=3651", StatusCode::BAD_REQUEST, "invalid_period"),
        (
            "track=nightly",
            StatusCode::NOT_FOUND,
            "release_track_not_found",
        ),
        ("release=v9.9.9", StatusCode::NOT_FOUND, "release_not_found"),
    ] {
        let refused = fixture
            .send(
                "GET",
                &format!("/projects/app/release-metrics?{query}"),
                None,
                None,
                status,
            )
            .await;
        assert_eq!(code(&refused), expected, "{query}");
    }
}

#[tokio::test]
async fn items_planned_into_a_release_make_its_other_changes_unplanned() {
    let fixture = fixture().await;
    let github = &fixture.github;
    github.commit("Add search (#2)");
    github.commit("Add export (#3)");
    let search = pull_request_run("Search", 2, at("2026-12-18T10:00:00Z"));
    fixture.store_run(&search).await;
    fixture
        .store_run(&pull_request_run("Export", 3, at("2026-12-19T10:00:00Z")))
        .await;

    let planned = fixture.plan(json!({"version": "1.0.0"})).await;
    let id = text(&planned["id"]).to_string();
    let item = fixture
        .send(
            "POST",
            "/projects/app/planned-items",
            Some(json!({"title": "Search", "release_id": id})),
            None,
            StatusCode::CREATED,
        )
        .await;
    fixture
        .send(
            "POST",
            &format!("/projects/app/planned-items/{}/runs", text(&item["key"])),
            Some(json!({"run_id": search.spec.run_id.to_string()})),
            None,
            StatusCode::OK,
        )
        .await;
    let cut = fixture.cut(&id, StatusCode::CREATED).await;
    github.tag("v1.0.0", text(&cut["head_sha"]));
    github.release("v1.0.0");
    fixture.end(text(&cut["run"]["id"]), true).await;
    fixture.get("/releases/v1.0.0").await;

    let measured = metrics(&fixture, "days=3650").await;
    let unplanned = &measured["unplanned"];
    assert_eq!(unplanned["covered"], 1);
    assert_eq!(
        (&unplanned["count"], &unplanned["of"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(measured["series"][0]["unplanned"], 1);
    assert_eq!(measured["lead_time"]["median_seconds"], (DAY * 3) / 2);
}

/// A few hundred releases with their changes stored and a few thousand runs:
/// the request makes a fixed number of queries, each over an index.
#[tokio::test]
async fn metrics_of_a_long_history_are_read_over_indexes() {
    const RELEASES: usize = 300;
    const CHANGES: usize = 10;
    let fixture = fixture().await;
    let github = &fixture.github;
    let project = project_id(&fixture).await;
    // The default track is made by the first read.
    fixture.get("/release-tracks").await;
    let store = fixture.state.release_store();
    let mut base = None;
    for release in 0..RELEASES {
        let head = github.commit(&format!("Release {release}"));
        let tag = format!("v1.{release}.0");
        github.tag(&tag, &head);
        github.release(&tag);
        let changes = (0..CHANGES)
            .map(|change| {
                let number = (release * CHANGES + change + 1) as u64;
                fabro_release::RecordedChange {
                    commit:       format!("{number:040x}"),
                    title:        format!("Change (#{number})"),
                    author:       fabro_release::ReleaseChangeAuthor {
                        name:  "Ada".to_string(),
                        login: None,
                    },
                    committed_at: None,
                    pull_request: Some(number),
                }
            })
            .collect();
        store
            .put_changes(
                &project,
                &tag,
                &StoredChanges {
                    head_sha: head.clone(),
                    base_sha: base.clone(),
                    changes,
                    truncated: false,
                },
                Utc::now(),
            )
            .await
            .unwrap();
        base = Some(head);
    }
    // Recorded releases, so the release-run and answer queries have work.
    for release in 0..50 {
        let version = format!("1.{release}.0");
        let record = store
            .create(
                &project,
                NewRelease {
                    track_id:    "production".parse().unwrap(),
                    version:     version.clone(),
                    name:        None,
                    target_date: None,
                },
                fabro_types::Principal::System {
                    system_kind: fabro_types::SystemActorKind::Watchdog,
                },
                Utc::now(),
            )
            .await
            .unwrap();
        store
            .record_cut(
                &project,
                &record.id,
                &record.revision,
                ReleaseCut {
                    run_id:        RunId::new(),
                    tag_name:      format!("v{version}"),
                    base_tag:      None,
                    head_sha:      "0".repeat(40),
                    promoted_from: None,
                    branch:        None,
                },
                Utc::now(),
            )
            .await
            .unwrap();
    }
    let runs_pool = fixture.state.stores.run_summaries.pool();
    let mut transaction = runs_pool.begin().await.unwrap();
    for number in 1..=(RELEASES * CHANGES) as u64 {
        let run = pull_request_run("Work", number, at("2026-12-01T10:00:00Z"));
        fabro_store::RunSummaryStore::write_petri_run_row_on_connection(
            &mut transaction,
            &run.spec.run_id,
            &run,
        )
        .await
        .unwrap();
    }
    transaction.commit().await.unwrap();

    let started = Instant::now();
    let measured = metrics(&fixture, "days=3650").await;
    let took = started.elapsed();
    assert_eq!(measured["releases"], RELEASES as u64);
    assert_eq!(measured["lead_time"]["covered"], RELEASES as u64);
    assert_eq!(
        measured["lead_time"]["changes"],
        (RELEASES * CHANGES) as u64
    );
    assert!(took.as_millis() < 2000, "metrics took {took:?}");

    // The fixture's run store has only the run tables; the plans are read
    // from the schema a server migrates to.
    let dir = tempfile::tempdir().unwrap();
    let database = fabro_db::Database::connect(dir.path().join("fabro.db"))
        .await
        .unwrap();
    database.migrate().await.unwrap();
    let pool = database.pool().clone();

    for (query, index) in [
        (
            "EXPLAIN QUERY PLAN SELECT runs.id FROM platform_records \
             JOIN runs ON runs.id = platform_records.run_id WHERE kind = 'run.created' \
             AND json_extract(record_json, '$.spec.settings.run.inputs.tag') IN ('v1.0.0')",
            "platform_records_by_tag_input",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT run_id, COUNT(*) FROM platform_records \
             WHERE kind = 'interview.answered' AND run_id IN ('a') GROUP BY run_id",
            "platform_records_by_kind",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT id FROM runs \
             WHERE lower(json_extract(summary_json, '$.pull_request.owner')) = 'acme' \
             AND lower(json_extract(summary_json, '$.pull_request.repo')) = 'app' \
             AND json_extract(summary_json, '$.pull_request.number') IN (1, 2) \
             AND json_extract(summary_json, '$.pull_request.number') IS NOT NULL",
            "runs_by_pull_request",
        ),
    ] {
        // The plan's detail is its fourth column.
        let plan = sqlx::query(query)
            .fetch_all(&pool)
            .await
            .unwrap()
            .iter()
            .map(|row| sqlx::Row::get::<String, _>(row, 3))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains(index), "{index} is not used:\n{plan}");
    }
}

#[tokio::test]
async fn the_demo_has_metrics_with_plenty_of_history_and_with_too_little() {
    let app = crate::test_support::build_test_router(crate::test_support::test_app_state());
    let get = async |query: &str| {
        let path = format!("/api/v1/projects/api-server/release-metrics?{query}");
        let request = axum::http::Request::get(&path)
            .header("X-Fabro-Demo", "1")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(app.clone(), request)
            .await
            .unwrap();
        fabro_test::expect_axum_json(response, StatusCode::OK, &path).await
    };
    let production = get("").await;
    let _: fabro_release::ReleaseMetrics = serde_json::from_value(production.clone()).unwrap();
    assert_eq!(production["releases"], 8);
    assert!(production["deploy_lead_time"]["covered"].as_u64().unwrap() > 0);
    assert!(production["recut"]["count"].as_u64().unwrap() > 0);
    assert!(production["rolled_back"]["count"].as_u64().unwrap() > 0);
    let beta = get("track=beta").await;
    assert_eq!(beta["releases"], 3);
    assert!(
        beta["releases"].as_u64().unwrap() < 4,
        "too few for a trend"
    );
    assert_eq!(left_out(&production["lead_time"]), [
        ("changes_unknown", 1),
        ("no_run_changes", 1)
    ]);
    let one = get("release=v1.4.0").await;
    assert_eq!(one["series"][0]["release"]["tag"], "v1.4.0");
    // Every release measured is one the demo lists, under the same id.
    for point in production["series"].as_array().unwrap() {
        let id = point["release"]["id"].as_str().unwrap();
        let path = format!("/api/v1/projects/api-server/releases/{id}");
        let request = axum::http::Request::get(&path)
            .header("X-Fabro-Demo", "1")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(app.clone(), request)
            .await
            .unwrap();
        let release = fabro_test::expect_axum_json(response, StatusCode::OK, &path).await;
        assert_eq!(release["recorded"], point["recorded"], "{id}");
        assert_eq!(release["tag"], point["release"]["tag"]);
    }
    let elsewhere = get("days=30").await;
    assert_eq!(elsewhere["releases"], 2);
}
