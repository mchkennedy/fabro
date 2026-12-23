//! The Boat provider for the workflow scenarios: a `small` Boat machine on an
//! isolated server, live only.
//!
//! Every Boat sandbox bills its owner, so these variants run only with
//! `BOAT_API_KEY` set (`--profile e2e --run-ignored only`), each machine is
//! `small` with a 20-minute auto-stop, and every run the scenario made is
//! deleted afterwards, passing or failing, and Boat is asked whether any of
//! their machines is left.

#![expect(
    clippy::disallowed_methods,
    reason = "a live test reads the operator's Boat credentials from its environment"
)]
#![expect(
    clippy::print_stderr,
    reason = "a failed setup prints the server log tail on the test's stderr"
)]

use std::path::Path;

use fabro_test::{TestContext, expect_reqwest_status};
use sandbox_driver::{SandboxFilter, SandboxProvider as _};
use sandbox_driver_boat::{BoatConfig, BoatProvider};
use serde_json::json;

use crate::cmd::support::server_endpoint;
use crate::workflow::docker::server_log_tail;

/// The environment id the scenario selects with `--environment`.
pub(crate) const ENVIRONMENT: &str = "boat";

fn api_key() -> String {
    std::env::var(fabro_static::EnvVars::BOAT_API_KEY).expect("BOAT_API_KEY must be set")
}

/// Point `context` at an isolated server holding the Boat key in its vault
/// and a `small` Boat environment. Returns the environment id.
pub(crate) fn configure(context: &mut TestContext) -> &'static str {
    let storage_dir = context.temp_dir.join("boat-server-storage");
    let settings = format!(
        r#"[server.storage]
root = "{storage}"

[server.auth]
methods = ["dev-token"]
"#,
        storage = storage_dir.display().to_string().replace('\\', "/"),
    );
    context.write_home(".fabro/settings.toml", settings);
    context.isolated_server();
    block_on(async {
        post(
            &context.storage_dir,
            "/api/v1/secrets",
            &json!({
                "name": fabro_static::EnvVars::BOAT_API_KEY,
                "value": api_key(),
                "type": "token"
            }),
        )
        .await;
        post(
            &context.storage_dir,
            "/api/v1/environments",
            &json!({
                "id": ENVIRONMENT,
                "provider": "boat",
                "image": { "docker": null, "dockerfile": null },
                "resources": { "cpu": null, "memory": null, "disk": null, "size": "small" },
                "network": { "mode": "allow_all", "allow": [] },
                "lifecycle": { "preserve": false, "stop_on_terminal": true, "auto_stop": "20m" },
                "labels": {},
                "env": {}
            }),
        )
        .await;
    });
    ENVIRONMENT
}

/// Runs `scenario`, then deletes every run on the isolated server and checks
/// that Boat holds no machine for any of them. The cleanup runs when the
/// scenario fails too, before its panic is resumed.
pub(crate) fn run_and_delete(context: &TestContext, scenario: impl FnOnce()) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(scenario));
    if outcome.is_err() {
        eprintln!(
            "server log tail:\n{}",
            server_log_tail(&context.storage_dir)
        );
    }
    let leftovers = block_on(delete_runs(&context.storage_dir));
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(
        leftovers.is_empty(),
        "deleting the runs left Boat sandboxes: {leftovers:?}"
    );
}

/// Deletes every run and returns the ids of Boat sandboxes still labelled
/// with one of them.
async fn delete_runs(storage_dir: &Path) -> Vec<String> {
    let (client, base_url) =
        server_endpoint(storage_dir).expect("isolated server endpoint should exist");
    let response = client
        .get(format!("{base_url}/api/v1/runs?limit=100"))
        .send()
        .await
        .expect("listing runs should send");
    let runs: serde_json::Value =
        expect_reqwest_status(response, fabro_http::StatusCode::OK, "GET /api/v1/runs")
            .await
            .json()
            .await
            .expect("the run list should parse");
    let ids: Vec<String> = runs["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| run["id"].as_str().map(str::to_owned))
        .collect();

    let mut config = BoatConfig::new(api_key());
    if let Ok(url) = std::env::var(fabro_static::EnvVars::BOAT_API_URL) {
        config = config.api_url(url);
    }
    config = config.org(std::env::var(fabro_static::EnvVars::BOAT_ORG).ok());
    let boat = BoatProvider::new(config).expect("a Boat client");

    let mut leftovers = Vec::new();
    for id in ids {
        let response = client
            .delete(format!("{base_url}/api/v1/runs/{id}?force=true"))
            .send()
            .await
            .expect("deleting a run should send");
        if !response.status().is_success() {
            eprintln!("DELETE run {id} answered {}", response.status());
        }
        let mut filter = SandboxFilter::default();
        filter.labels.insert("petri.run".to_owned(), id.clone());
        match boat.list(&filter).await {
            Ok(statuses) => leftovers.extend(
                statuses
                    .into_iter()
                    .filter(|status| status.state != sandbox_driver::SandboxState::Deleted)
                    .map(|status| status.id.as_str().to_owned()),
            ),
            Err(error) => eprintln!("could not list Boat sandboxes for run {id}: {error}"),
        }
    }
    leftovers
}

async fn post(storage_dir: &Path, path: &str, body: &serde_json::Value) {
    let (client, base_url) =
        server_endpoint(storage_dir).expect("isolated server endpoint should exist");
    let response = client
        .post(format!("{base_url}{path}"))
        .json(body)
        .send()
        .await
        .unwrap_or_else(|error| panic!("POST {path} should send: {error}"));
    if !response.status().is_success() {
        eprintln!("server log tail:\n{}", server_log_tail(storage_dir));
    }
    let status = response.status();
    assert!(status.is_success(), "POST {path} answered {status}");
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime should build")
        .block_on(future)
}
