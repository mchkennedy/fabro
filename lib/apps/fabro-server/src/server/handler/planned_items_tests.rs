use std::sync::Arc;

use fabro_release::test_support::{FailingPlanningProvider, ReadOnlyPlanningProvider};
use fabro_release::{PlannedItem, PlanningProvider};
use fabro_store::RunProjection;
use fabro_types::{PullRequestLink, RunId, RunStatus};
use serde_json::{Value, json};

use super::super::release_fixture::{Fixture, code, fixture, projection, sha, text};
use super::*;
use crate::server::releases::schedule;

const ITEMS: &str = "/projects/app/planned-items";

fn use_provider(fixture: &Fixture, provider: impl PlanningProvider + 'static) {
    *fixture.state.planning_provider.lock().unwrap() = Some(Arc::new(provider));
}

/// A stored run of `workflow`, still running, with its pull request.
async fn store_run(fixture: &Fixture, workflow: &str, pull: Option<u64>) -> RunProjection {
    let mut run = projection(&format!("Run {workflow}"));
    run.spec.workflow_slug = Some(workflow.to_string());
    run.status = RunStatus::Running;
    run.pull_request = pull.map(|number| PullRequestLink {
        owner: "acme".to_string(),
        repo: "app".to_string(),
        number,
    });
    fixture.store_run(&run).await;
    run
}

impl Fixture {
    async fn item(&self, body: Value) -> Value {
        self.send("POST", ITEMS, Some(body), None, StatusCode::CREATED)
            .await
    }

    async fn change_item(&self, key: &str, body: Value) -> Value {
        let path = format!("{ITEMS}/{key}");
        self.send("PATCH", &path, Some(body), None, StatusCode::OK)
            .await
    }

    async fn attach(&self, key: &str, run: &RunId, expected: StatusCode) -> Value {
        let body = json!({"run_id": run.to_string()});
        self.send(
            "POST",
            &format!("{ITEMS}/{key}/runs"),
            Some(body),
            None,
            expected,
        )
        .await
    }

    /// An item in `release` whose run has pull request `pull`.
    async fn item_with_pull(&self, title: &str, release: &str, pull: u64) -> String {
        let item = self
            .item(json!({"title": title, "release_id": release}))
            .await;
        let key = text(&item["key"]).to_string();
        let run = store_run(self, "implement", Some(pull)).await;
        self.attach(&key, &run.spec.run_id, StatusCode::OK).await;
        key
    }

    /// Finish the run of a cut release and tag what it was cut from.
    async fn publish(&self, release: &Value) {
        self.end(text(&release["run"]["id"]), true).await;
        self.github
            .tag(text(&release["tag"]), text(&release["head_sha"]));
        self.pushed().await;
    }

    async fn release(&self, id: &str) -> Value {
        self.get(&format!("/releases/{id}")).await
    }
}

fn titles(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            text(
                item.get("item")
                    .map_or(&item["title"], |item| &item["title"]),
            )
        })
        .collect()
}

// -- Items ------------------------------------------------------------------

#[tokio::test]
async fn items_are_planned_moved_reordered_and_deleted() {
    let fixture = fixture().await;
    let release = fixture.plan(json!({})).await;
    let release_id = text(&release["id"]);

    let carts = fixture
        .item(json!({"title": "Saved carts", "slug": "saved-carts", "issue_number": 7}))
        .await;
    assert_eq!(carts["provider"], "fabro");
    assert_eq!(carts["state"], "planned");
    assert_eq!(carts["release_id"], Value::Null);
    assert_eq!(carts["url"], "https://github.com/acme/app/issues/7");
    assert_eq!(carts["runs"], json!([]));
    assert_eq!(carts["shipped_in"], json!([]));
    let tax = fixture
        .item(json!({"title": "Tax", "release_id": release_id}))
        .await;

    let all = fixture.get("/planned-items").await;
    assert_eq!(all["provider"], "fabro");
    assert_eq!(all["capabilities"]["assign"], true);
    assert_eq!(all["delivery_error"], Value::Null);
    assert_eq!(all["data"].as_array().unwrap().len(), 2);
    let unscheduled = fixture.get("/planned-items?unscheduled=true").await;
    assert_eq!(titles(&unscheduled["data"]), ["Saved carts"]);

    let key = text(&carts["key"]);
    let moved = fixture
        .change_item(key, json!({"release_id": release_id, "position": 0}))
        .await;
    assert_eq!(moved["release_id"], release_id);
    assert_eq!(moved["slug"], "saved-carts", "what is not named stays");
    // By its tag, too.
    let planned = fixture.get("/planned-items?release=v0.1.0").await;
    assert_eq!(titles(&planned["data"]), ["Saved carts", "Tax"]);
    let detail = fixture.release(release_id).await;
    assert_eq!(titles(&detail["plan"]["items"]), ["Saved carts", "Tax"]);
    assert_eq!(detail["plan"]["reconciliation"], Value::Null);
    // Only the page of one release has them.
    let listed = fixture.get("/releases").await;
    assert_eq!(listed["data"][0]["plan"], Value::Null);

    let taken = fixture
        .send(
            "PATCH",
            &format!("{ITEMS}/{}", text(&tax["key"])),
            Some(json!({"slug": "saved-carts"})),
            None,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(code(&taken), "planned_item_slug_taken");

    let path = format!("{ITEMS}/{key}");
    fixture
        .send("DELETE", &path, None, None, StatusCode::NO_CONTENT)
        .await;
    let missing = fixture
        .send("GET", &path, None, None, StatusCode::NOT_FOUND)
        .await;
    assert_eq!(code(&missing), "planned_item_not_found");
}

#[tokio::test]
async fn nothing_is_planned_into_a_release_that_is_out_or_gone() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    let published = fixture.plan(json!({"version": "1.0.0"})).await;
    let release = text(&published["id"]);
    fixture.github.tag("v1.0.0", &first);
    fixture.pushed().await;
    let body = json!({"title": "Late", "release_id": release});
    let refused = fixture
        .send("POST", ITEMS, Some(body), None, StatusCode::CONFLICT)
        .await;
    assert_eq!(code(&refused), "release_closed");
    let body = json!({"title": "Lost", "release_id": "01kd0xw7v4q3z8m2n5p6r7s8t9"});
    let refused = fixture
        .send("POST", ITEMS, Some(body), None, StatusCode::NOT_FOUND)
        .await;
    assert_eq!(code(&refused), "release_not_found");
}

#[tokio::test]
async fn the_state_of_an_item_follows_its_runs_and_their_pull_requests() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    let item = fixture.item(json!({"title": "Saved carts"})).await;
    let key = text(&item["key"]);
    let state = async || {
        fixture.pushed().await;
        fixture.get(&format!("/planned-items/{key}")).await
    };
    assert_eq!(state().await["state"], "planned");

    let explored = store_run(&fixture, "explore", None).await;
    fixture
        .attach(key, &explored.spec.run_id, StatusCode::OK)
        .await;
    assert_eq!(state().await["state"], "shaping");

    let mut run = store_run(&fixture, "implement", None).await;
    fixture.attach(key, &run.spec.run_id, StatusCode::OK).await;
    let building = state().await;
    assert_eq!(building["state"], "building");
    assert_eq!(building["runs"].as_array().unwrap().len(), 2);
    assert_eq!(building["runs"][0]["link"], "attached");
    assert_eq!(building["runs"][0]["pull_request"], Value::Null);

    run.pull_request = Some(PullRequestLink {
        owner:  "acme".to_string(),
        repo:   "app".to_string(),
        number: 10,
    });
    fixture.store_run(&run).await;
    github.with(|repository| repository.open.push(10));
    let review = state().await;
    assert_eq!(review["state"], "in_review");
    let pull = &review["runs"][0]["pull_request"];
    assert_eq!(
        *pull,
        json!({
            "number": 10, "url": "https://github.com/acme/app/pull/10", "state": "open",
        })
    );

    github.with(|repository| repository.open.clear());
    let merged = github.commit("Save carts (#10)");
    let on_main = state().await;
    assert_eq!(on_main["state"], "merged");
    assert_eq!(on_main["shipped_in"], json!([]));

    github.tag("v1.1.0", &merged);
    let out = state().await;
    assert_eq!(out["state"], "released");
    assert_eq!(
        out["shipped_in"],
        json!([{"track_id": "production", "version": "1.1.0", "tag": "v1.1.0"}])
    );

    // More work on it: it is not all out any more.
    let more = store_run(&fixture, "implement", Some(11)).await;
    fixture.attach(key, &more.spec.run_id, StatusCode::OK).await;
    github.with(|repository| repository.open.push(11));
    let again = state().await;
    assert_eq!(again["state"], "in_review");
    assert_eq!(again["shipped_in"], json!([]));
    // That work was dropped.
    github.with(|repository| repository.open.clear());
    fixture.end(&more.spec.run_id.to_string(), false).await;
    let dropped = state().await;
    assert_eq!(dropped["state"], "released");
    assert_eq!(dropped["runs"][0]["pull_request"]["state"], "closed");
}

#[tokio::test]
async fn items_are_listed_when_github_cannot_be_read() {
    let fixture = fixture().await;
    let item = fixture.item(json!({"title": "Saved carts"})).await;
    let run = store_run(&fixture, "implement", Some(10)).await;
    fixture
        .attach(text(&item["key"]), &run.spec.run_id, StatusCode::OK)
        .await;
    fixture
        .github
        .with(|repository| repository.refused.push("/tags"));
    fixture.pushed().await;
    let items = fixture.get("/planned-items").await;
    assert!(items["delivery_error"].is_string(), "{items}");
    let item = &items["data"][0];
    assert_eq!(item["state"], "in_review");
    assert_eq!(item["runs"][0]["pull_request"]["state"], "unknown");
}

// -- Runs of items ----------------------------------------------------------

#[tokio::test]
async fn a_run_started_from_an_item_is_linked_and_told_about_it() {
    let fixture = fixture().await;
    let item = fixture
        .item(json!({"title": "Saved carts", "slug": "saved-carts", "issue_number": 7}))
        .await;
    let key = text(&item["key"]);
    let start = async |body: Value| {
        fixture
            .send(
                "POST",
                "/projects/app/runs",
                Some(body),
                None,
                StatusCode::CREATED,
            )
            .await
    };
    let reference = json!({"provider": "fabro", "key": key});
    let run = start(json!({"workflow": "implement", "planned_item": reference})).await;
    let inputs = async |run: &Value| {
        let path = format!("/runs/{}/settings", text(&run["id"]));
        fixture.send("GET", &path, None, None, StatusCode::OK).await["run"]["inputs"].clone()
    };
    assert_eq!(
        inputs(&run).await,
        json!({
            "slug": "saved-carts",
            "request": "Saved carts\n\nhttps://github.com/acme/app/issues/7",
        })
    );
    let given = start(json!({
        "workflow": "implement", "planned_item": reference, "inputs": {"request": "In my words"},
    }))
    .await;
    assert_eq!(inputs(&given).await["request"], "In my words");
    // Started without the item, and with its slug.
    let elsewhere = start(json!({
        "workflow": "implement", "inputs": {"slug": "saved-carts", "request": "x"},
    }))
    .await;

    let links = |item: &Value| {
        let mut links = item["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| (text(&run["id"]).to_string(), text(&run["link"]).to_string()))
            .collect::<Vec<_>>();
        links.sort();
        links
    };
    let expected = |runs: &[(&Value, &str)]| {
        let mut links = runs
            .iter()
            .map(|(run, link)| (text(&run["id"]).to_string(), (*link).to_string()))
            .collect::<Vec<_>>();
        links.sort();
        links
    };
    let item = fixture.get(&format!("/planned-items/{key}")).await;
    assert_eq!(item["state"], "building");
    assert_eq!(
        links(&item),
        expected(&[
            (&run, "started"),
            (&given, "started"),
            (&elsewhere, "matched")
        ])
    );

    // Taking a matched run off holds, and attaching it again is explicit.
    let path = format!("{ITEMS}/{key}/runs/{}", text(&elsewhere["id"]));
    let left = fixture
        .send("DELETE", &path, None, None, StatusCode::OK)
        .await;
    assert_eq!(
        links(&left),
        expected(&[(&run, "started"), (&given, "started")])
    );
    let back = fixture
        .attach(
            key,
            &text(&elsewhere["id"]).parse().unwrap(),
            StatusCode::OK,
        )
        .await;
    assert_eq!(back["runs"].as_array().unwrap().len(), 3);

    for (reference, status) in [
        (
            json!({"provider": "fabro", "key": "nothing"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"provider": "elsewhere", "key": key}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let body = json!({"workflow": "implement", "planned_item": reference});
        let refused = fixture
            .send("POST", "/projects/app/runs", Some(body), None, status)
            .await;
        assert_eq!(code(&refused), "planned_item_not_found");
    }
    assert_eq!(fixture.materializer.captured_inputs().len(), 3);
}

#[tokio::test]
async fn a_run_of_another_repository_is_not_attached() {
    let fixture = fixture().await;
    let item = fixture.item(json!({"title": "Saved carts"})).await;
    let key = text(&item["key"]);
    let mut run = projection("Elsewhere");
    run.spec.git.as_mut().unwrap().origin_url = "https://github.com/acme/web".to_string();
    fixture.store_run(&run).await;
    let refused = fixture
        .attach(key, &run.spec.run_id, StatusCode::UNPROCESSABLE_ENTITY)
        .await;
    assert_eq!(code(&refused), "run_of_another_repository");
    let refused = fixture
        .attach(key, &RunId::new(), StatusCode::NOT_FOUND)
        .await;
    assert_eq!(code(&refused), "run_not_found");
}

// -- What a release has of its plan -----------------------------------------

#[tokio::test]
async fn a_release_is_held_against_its_plan_and_what_it_misses_moves_on() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    let release = fixture.plan(json!({"version": "1.1.0"})).await;
    let next = fixture.plan(json!({"version": "1.2.0"})).await;
    let later = fixture.plan(json!({"version": "1.3.0"})).await;
    let id = text(&release["id"]);
    let carts = fixture.item_with_pull("Saved carts", id, 10).await;
    let tax = fixture.item_with_pull("Tax", id, 11).await;
    let idea = fixture
        .item(json!({"title": "Idea", "release_id": id}))
        .await;
    let fees = fixture
        .item(json!({"title": "Fees", "release_id": id}))
        .await;
    github.with(|repository| repository.open.push(11));
    let saved = github.commit("Save carts (#10)");
    let typo = github.commit("Fix typo");
    fixture.pushed().await;

    let cut = fixture.cut(id, StatusCode::CREATED).await;
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured.len(), 1);
    let settings = fixture
        .send(
            "GET",
            &format!("/runs/{}/settings", text(&cut["run"]["id"])),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    let given: Value =
        serde_json::from_str(text(&settings["run"]["inputs"]["planned_items"])).unwrap();
    assert_eq!(
        given,
        json!([
            {"key": carts, "title": "Saved carts", "pull_requests": [10]},
            {"key": tax, "title": "Tax", "pull_requests": [11]},
            {"key": idea["key"], "title": "Idea", "pull_requests": []},
            {"key": fees["key"], "title": "Fees", "pull_requests": []},
        ])
    );

    let detail = fixture.release(id).await;
    let found = &detail["plan"]["reconciliation"];
    assert_eq!(titles(&found["included"]), ["Saved carts"]);
    assert_eq!(found["included"][0]["commits"], json!([saved]));
    assert_eq!(found["included"][0]["carry_over"], Value::Null);
    assert_eq!(titles(&found["missing"]), ["Tax", "Idea", "Fees"]);
    assert_eq!(
        found["missing"][0]["carry_over"],
        json!({
            "release_id": next["id"], "version": "1.2.0", "chosen": false, "moved_at": null,
        })
    );
    assert_eq!(found["unplanned"], json!([typo]));

    // A choice for one item, before the release is approved.
    let choose = async |key: &str, to: &Value, expected: StatusCode| {
        let path = format!("/projects/app/releases/{id}/carry-over/{key}");
        fixture
            .send(
                "PUT",
                &path,
                Some(json!({"release_id": to})),
                None,
                expected,
            )
            .await
    };
    let chosen = choose(text(&idea["key"]), &Value::Null, StatusCode::OK).await;
    assert_eq!(
        chosen["plan"]["reconciliation"]["missing"][1]["carry_over"],
        json!({"release_id": null, "version": null, "chosen": true, "moved_at": null})
    );
    choose(text(&fees["key"]), &later["id"], StatusCode::OK).await;
    let itself = choose(&tax, &json!(id), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(code(&itself), "invalid_carry_over");
    choose(&tax, &later["id"], StatusCode::OK).await;
    let cleared = fixture
        .send(
            "DELETE",
            &format!("/projects/app/releases/{id}/carry-over/{tax}"),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    let after = &cleared["plan"]["reconciliation"]["missing"][0]["carry_over"];
    assert_eq!(after["chosen"], false);
    assert_eq!(after["version"], "1.2.0");

    // Nothing moves until the release is out.
    schedule::run_round(Arc::clone(&fixture.state), Utc::now()).await;
    let unmoved = fixture.get(&format!("/planned-items/{tax}")).await;
    assert_eq!(unmoved["release_id"], id);

    fixture.publish(&cut).await;
    for _ in 0..2 {
        // The second round finds nothing to do.
        schedule::run_round(Arc::clone(&fixture.state), Utc::now()).await;
    }
    for (key, to) in [
        (carts.as_str(), &release["id"]),
        (tax.as_str(), &next["id"]),
        (text(&idea["key"]), &Value::Null),
        (text(&fees["key"]), &later["id"]),
    ] {
        let item = fixture.get(&format!("/planned-items/{key}")).await;
        assert_eq!(item["release_id"], *to, "{item}");
    }

    // The release still says what it did not have, and where that went.
    let published = fixture.release(id).await;
    assert_eq!(published["status"], "published");
    assert_eq!(titles(&published["plan"]["items"]), ["Saved carts"]);
    let found = &published["plan"]["reconciliation"];
    assert_eq!(titles(&found["included"]), ["Saved carts"]);
    assert_eq!(found["included"][0]["item"]["state"], "released");
    let moved = found["missing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|missing| missing["item"]["key"] == tax)
        .unwrap();
    assert_eq!(moved["carry_over"]["version"], "1.2.0");
    assert!(moved["carry_over"]["moved_at"].is_string());
    let late = choose(&tax, &Value::Null, StatusCode::CONFLICT).await;
    assert_eq!(code(&late), "release_published");
}

#[tokio::test]
async fn what_is_missing_with_no_release_planned_is_unscheduled() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let release = fixture.plan(json!({"version": "1.0.0"})).await;
    let id = text(&release["id"]);
    let item = fixture
        .item(json!({"title": "Tax", "release_id": id}))
        .await;
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    fixture.publish(&cut).await;
    schedule::run_round(Arc::clone(&fixture.state), Utc::now()).await;
    let item = fixture
        .get(&format!("/planned-items/{}", text(&item["key"])))
        .await;
    assert_eq!(item["release_id"], Value::Null);
}

#[tokio::test]
async fn an_item_that_was_out_before_is_included_without_commits() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let release = fixture.plan(json!({"version": "1.1.0"})).await;
    let id = text(&release["id"]);
    fixture.item_with_pull("Saved carts", id, 10).await;
    let first = github.commit("Save carts (#10)");
    github.tag("v1.0.0", &first);
    github.commit("Second (#11)");
    fixture.pushed().await;
    fixture.cut(id, StatusCode::CREATED).await;
    let detail = fixture.release(id).await;
    let included = &detail["plan"]["reconciliation"]["included"][0];
    assert_eq!(included["commits"], json!([]));
    assert_eq!(included["earlier_release"], "v1.0.0");
}

// -- Other providers --------------------------------------------------------

#[tokio::test]
async fn a_provider_that_can_only_be_read_is_shown_and_never_written_to() {
    let fixture = fixture().await;
    let github = &fixture.github;
    github.commit("First (#1)");
    let release = fixture.plan(json!({"version": "1.0.0"})).await;
    fixture.plan(json!({"version": "1.1.0"})).await;
    let id = text(&release["id"]);
    use_provider(&fixture, ReadOnlyPlanningProvider {
        items: vec![PlannedItem {
            key:      "SHOP-12".parse().unwrap(),
            title:    "Tax".to_string(),
            slug:     Some("tax".to_string()),
            url:      Some("https://tracker.test/SHOP-12".to_string()),
            release:  Some(id.parse().unwrap()),
            position: 0,
        }],
    });

    let items = fixture.get("/planned-items").await;
    assert_eq!(items["provider"], "tracker");
    assert_eq!(items["capabilities"]["assign"], false);
    assert_eq!(items["data"][0]["key"], "SHOP-12");
    for (method, path, body) in [
        ("POST", ITEMS.to_string(), Some(json!({"title": "New"}))),
        (
            "PATCH",
            format!("{ITEMS}/SHOP-12"),
            Some(json!({"release_id": null})),
        ),
        ("DELETE", format!("{ITEMS}/SHOP-12"), None),
        (
            "PUT",
            format!("/projects/app/releases/{id}/carry-over/SHOP-12"),
            Some(json!({"release_id": null})),
        ),
    ] {
        let refused = fixture
            .send(method, &path, body, None, StatusCode::UNPROCESSABLE_ENTITY)
            .await;
        assert_eq!(code(&refused), "planning_unsupported", "{method} {path}");
    }
    // Its runs are Fabro's to keep.
    let run = store_run(&fixture, "implement", None).await;
    let attached = fixture
        .attach("SHOP-12", &run.spec.run_id, StatusCode::OK)
        .await;
    assert_eq!(attached["state"], "building");

    let cut = fixture.cut(id, StatusCode::CREATED).await;
    fixture.publish(&cut).await;
    schedule::run_round(Arc::clone(&fixture.state), Utc::now()).await;
    let detail = fixture.release(id).await;
    assert_eq!(detail["status"], "published");
    let missing = &detail["plan"]["reconciliation"]["missing"];
    assert_eq!(titles(missing), ["Tax"]);
    assert_eq!(missing[0]["carry_over"], Value::Null);
    let record = fixture
        .state
        .release_store()
        .unsettled_cuts()
        .await
        .unwrap();
    assert!(record.is_empty(), "there is nothing left to do for it");
}

#[tokio::test]
async fn a_provider_that_is_down_costs_a_release_its_items_and_nothing_else() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    use_provider(&fixture, FailingPlanningProvider);
    let release = fixture.plan(json!({"version": "1.0.0"})).await;
    let id = text(&release["id"]);
    let detail = fixture.release(id).await;
    assert_eq!(detail["status"], "planned");
    assert!(detail["plan"]["unavailable"].is_string(), "{detail}");
    assert_eq!(detail["plan"]["items"], json!([]));
    let refused = fixture
        .send("GET", ITEMS, None, None, StatusCode::BAD_GATEWAY)
        .await;
    assert_eq!(code(&refused), "planning_unavailable");

    let cut = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(cut["status"], "in_progress");
    let settings = fixture
        .send(
            "GET",
            &format!("/runs/{}/settings", text(&cut["run"]["id"])),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(settings["run"]["inputs"]["planned_items"], "");
    let detail = fixture.release(id).await;
    assert_eq!(detail["changes"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(detail["plan"]["reconciliation"], Value::Null);

    // The items move once the provider answers again.
    fixture.publish(&cut).await;
    let now = Utc::now();
    schedule::run_round(Arc::clone(&fixture.state), now).await;
    let store = fixture.state.release_store();
    assert_eq!(store.unsettled_cuts().await.unwrap().len(), 1);
    use_provider(&fixture, ReadOnlyPlanningProvider::default());
    schedule::run_round(Arc::clone(&fixture.state), now).await;
    assert_eq!(
        store.unsettled_cuts().await.unwrap().len(),
        1,
        "it is left alone for a while"
    );
    schedule::run_round(Arc::clone(&fixture.state), now + chrono::Duration::hours(2)).await;
    assert!(store.unsettled_cuts().await.unwrap().is_empty());
}

// -- Integration branches ---------------------------------------------------

/// Have the production track cut from `next`, made from `main`.
async fn cut_from_next(fixture: &Fixture) {
    let track = fixture.get("/release-tracks/production").await;
    fixture
        .send(
            "PUT",
            "/projects/app/release-tracks/production",
            Some(json!({
                "name": "Production", "tag_prefix": "v", "version_scheme": "semver",
                "workflow": "release", "branch": "next",
            })),
            Some(text(&track["revision"])),
            StatusCode::OK,
        )
        .await;
}

#[tokio::test]
async fn a_run_for_an_item_works_on_its_release_s_integration_branch() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    cut_from_next(&fixture).await;
    let release = fixture.plan(json!({})).await;
    let planned = fixture
        .item(json!({"title": "Saved carts", "release_id": release["id"]}))
        .await;
    let unscheduled = fixture.item(json!({"title": "Idea"})).await;
    let start = async |item: &Value, branch: Option<&str>| {
        let mut body = json!({
            "workflow": "implement",
            "planned_item": {"provider": "fabro", "key": item["key"]},
        });
        if let Some(branch) = branch {
            body["branch"] = json!(branch);
        }
        fixture
            .send(
                "POST",
                "/projects/app/runs",
                Some(body),
                None,
                StatusCode::CREATED,
            )
            .await;
    };
    // The branch comes from the release's track, whatever the caller asks.
    start(&planned, None).await;
    start(&planned, Some("feature/mine")).await;
    // An item in no release, and a run with no item, go where they are sent.
    start(&unscheduled, None).await;
    fixture
        .send(
            "POST",
            "/projects/app/runs",
            Some(json!({"workflow": "implement", "branch": "feature/mine"})),
            None,
            StatusCode::CREATED,
        )
        .await;
    let branches = fixture
        .materializer
        .captured_inputs()
        .into_iter()
        .map(|input| input.target.branch)
        .collect::<Vec<_>>();
    assert_eq!(branches, ["next", "next", "main", "feature/mine"]);
}

#[tokio::test]
async fn an_item_merged_into_the_wrong_branch_is_said() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.0.0", &first);
    cut_from_next(&fixture).await;
    let release = fixture.plan(json!({})).await;
    let id = text(&release["id"]);
    let carts = fixture.item_with_pull("Saved carts", id, 10).await;
    let tax = fixture.item_with_pull("Tax", id, 11).await;
    // Saved carts merged into next; Tax into main by mistake.
    github.commit_on("next", "Save carts (#10)");
    github.propose(10, &sha(990));
    github.with(|repository| {
        let pull = repository.proposed.get_mut(&10).unwrap();
        pull["base"]["ref"] = json!("next");
    });
    github.close(10, Some(&sha(990)));
    let tax_commit = github.commit("Tax (#11)");
    github.propose(11, &tax_commit);
    github.close(11, Some(&tax_commit));
    fixture.state.releases.forget("acme/app");

    let cut = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(cut["status"], "in_progress");
    let found = &fixture.release(id).await["plan"]["reconciliation"];
    assert_eq!(titles(&found["included"]), ["Saved carts"]);
    assert_eq!(found["included"][0]["item"]["key"], carts.as_str());
    assert_eq!(titles(&found["missing"]), ["Tax"]);
    assert_eq!(
        found["wrong_branch"],
        json!([{
            "key": tax,
            "pull_request": {"number": 11, "url": "https://github.com/acme/app/pull/11"},
            "merged_into": "main",
            "expected": "next",
        }])
    );
}
