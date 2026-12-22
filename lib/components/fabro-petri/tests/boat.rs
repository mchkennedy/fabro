//! Fabro's Boat selection reaches the Boat driver through Petri's linked
//! backend and real executor, against the in-process fake of Boat.

mod support;

use std::sync::Arc;
use std::time::Duration;

use fabro_petri::check::Launch;
use fabro_petri::engine::{self, RunStatus};
use fabro_petri::providers::{BoatCredentials, SandboxProviderConfig};
use fabro_petri::prune::{self, PruneRequest};
use fabro_petri::runtime::RuntimeSpec;
use fabro_types::SandboxProviderKind;
use fabro_types::settings::run::{EnvironmentImageSettings, EnvironmentResourcesSettings};
use petri_store::MemoryRunStore;
use sandbox_driver_boat::fake_boat::{FAKE_API_KEY, FakeBoat, InjectedFailure};

async fn run_on_boat(
    fake: &FakeBoat,
    image: EnvironmentImageSettings,
    resources: EnvironmentResourcesSettings,
) -> engine::RunOutcome {
    run_on_boat_with(fake, image, resources, None).await
}

async fn run_on_boat_with(
    fake: &FakeBoat,
    image: EnvironmentImageSettings,
    resources: EnvironmentResourcesSettings,
    auto_stop: Option<Duration>,
) -> engine::RunOutcome {
    let run = BoatRun::start(fake, image, resources, auto_stop).await;
    run.outcome
}

fn boat_config(fake: &FakeBoat) -> SandboxProviderConfig {
    let url = fake.api_url();
    let credentials = BoatCredentials::from_api_key(FAKE_API_KEY.to_string(), |name| {
        (name == "BOAT_API_URL").then(|| url.clone())
    })
    .with_http_client(Some(fabro_test::test_http_client()));
    SandboxProviderConfig::from_lookup(None, |_| None).with_boat(Some(credentials))
}

/// A finished run on the fake, with what deleting it needs.
struct BoatRun {
    outcome: engine::RunOutcome,
    store:   Arc<MemoryRunStore>,
    root:    tempfile::TempDir,
}

impl BoatRun {
    async fn start(
        fake: &FakeBoat,
        image: EnvironmentImageSettings,
        resources: EnvironmentResourcesSettings,
        auto_stop: Option<Duration>,
    ) -> Self {
        let runtime = RuntimeSpec {
            sandbox: boat_config(fake),
            ..RuntimeSpec::default()
        };
        let graphs = support::admit(
            &[
                ("workflow.toml", support::SETTINGS),
                (
                    "workflow.fabro",
                    r#"digraph Smoke {
                        start [shape=Mdiamond]
                        work [shape=parallelogram, script="echo smoke > smoke.txt && pwd"]
                        exit [shape=Msquare]
                        start -> work -> exit
                    }"#,
                ),
            ],
            Launch::default(),
            &runtime,
        );
        let root = tempfile::tempdir().expect("a temporary run directory");
        let store = Arc::new(MemoryRunStore::new());
        let mut request = support::run_request(
            "boat-smoke",
            root.path(),
            graphs,
            Arc::clone(&store) as Arc<dyn petri_store::RunStore>,
            runtime,
            support::no_questions(Arc::new(support::Silent)),
        );
        request.provider = SandboxProviderKind::BOAT;
        request.image = image;
        request.resources = resources;
        request.auto_stop = auto_stop;
        let outcome = engine::run(request).await.expect("the run finishes");
        Self {
            outcome,
            store,
            root,
        }
    }
}

fn create_bodies(fake: &FakeBoat) -> Vec<serde_json::Value> {
    fake.requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/sandboxes"))
        .map(|request| request.body)
        .collect()
}

#[tokio::test]
async fn a_boat_run_creates_one_bounded_machine_without_account_secrets() {
    let fake = FakeBoat::start().await;
    let outcome = run_on_boat(
        &fake,
        EnvironmentImageSettings::default(),
        EnvironmentResourcesSettings {
            size: Some("large".to_string()),
            ..EnvironmentResourcesSettings::default()
        },
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Success, "{outcome:?}");

    let creates: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/sandboxes"))
        .collect();
    assert_eq!(creates.len(), 1, "one sandbox per run: {creates:?}");
    let create = &creates[0];
    let body = &create.body;
    assert_eq!(body["type"], "large");
    assert_eq!(body["noEnv"], true);
    assert!(body.get("environment").is_none(), "{body}");
    assert!(
        body.get("network").is_none(),
        "allow-all sends no network: {body}"
    );
    assert!(body.get("from").is_none(), "Boat's base image: {body}");
    assert_eq!(
        body["ttlSeconds"], 3600,
        "Boat's hour without an auto-stop: {body}"
    );
    assert!(
        body["labels"]["petri.run"]
            .as_str()
            .is_some_and(|run| !run.is_empty()),
        "{body}"
    );
    assert!(create.idempotency_key.is_some(), "{create:?}");

    let ids = fake.sandbox_ids();
    assert_eq!(ids.len(), 1);
    let home = fake.home(&ids[0]).expect("the machine's home");
    let smoke = std::fs::read_to_string(home.join("workspace/smoke.txt"))
        .expect("the stage ran in $HOME/workspace");
    assert_eq!(smoke.trim(), "smoke");
}

#[tokio::test]
async fn a_boat_run_starts_from_the_environments_snapshot() {
    let fake = FakeBoat::start().await;
    let outcome = run_on_boat(
        &fake,
        EnvironmentImageSettings {
            snapshot: Some("team-snapshot".to_string()),
            ..EnvironmentImageSettings::default()
        },
        EnvironmentResourcesSettings::default(),
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Success, "{outcome:?}");
    let creates = create_bodies(&fake);
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0]["from"], "team-snapshot");
    assert_eq!(
        creates[0]["type"], "default",
        "Boat's default size without resources"
    );
}

#[tokio::test]
async fn the_environments_auto_stop_bounds_the_machine() {
    let fake = FakeBoat::start().await;
    let outcome = run_on_boat_with(
        &fake,
        EnvironmentImageSettings::default(),
        EnvironmentResourcesSettings::default(),
        Some(Duration::from_secs(20 * 60)),
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Success, "{outcome:?}");
    assert_eq!(create_bodies(&fake)[0]["ttlSeconds"], 1200);
}

#[tokio::test]
async fn deleting_a_boat_run_deletes_its_machine_with_the_vaults_key() {
    let fake = FakeBoat::start().await;
    let run = BoatRun::start(
        &fake,
        EnvironmentImageSettings::default(),
        EnvironmentResourcesSettings::default(),
        None,
    )
    .await;
    assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);
    let ids = fake.sandbox_ids();
    assert_eq!(ids.len(), 1);

    let report = prune::prune(PruneRequest {
        sandbox:  boat_config(&fake),
        run_id:   "boat-smoke".to_string(),
        run_dir:  run.root.path().to_path_buf(),
        store:    run.store,
        provider: SandboxProviderKind::BOAT,
    })
    .await
    .expect("the prune runs");
    assert!(report.is_clean(), "{report:?}");
    let deletes = fake.requests_to("DELETE", &ids[0]);
    assert_eq!(deletes.len(), 1, "{:?}", fake.requests());
    assert!(deletes[0].confirm_delete.is_some(), "{:?}", deletes[0]);
}

#[tokio::test]
async fn a_create_whose_answer_is_lost_makes_one_machine() {
    let fake = FakeBoat::start().await;
    fake.inject(InjectedFailure::new("POST", "/sandboxes", 503, "unavailable").times(1));
    let outcome = run_on_boat(
        &fake,
        EnvironmentImageSettings::default(),
        EnvironmentResourcesSettings::default(),
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Success, "{outcome:?}");
    let keys: Vec<_> = fake
        .requests_to("POST", "/sandboxes")
        .into_iter()
        .map(|request| request.idempotency_key)
        .collect();
    assert_eq!(keys.len(), 2, "the create is retried: {keys:?}");
    assert_eq!(keys[0], keys[1], "with the same idempotency key");
    assert_eq!(fake.sandbox_ids().len(), 1);
}

#[tokio::test]
async fn a_boat_run_without_a_key_fails_with_a_hint() {
    let runtime = RuntimeSpec {
        sandbox: SandboxProviderConfig::from_lookup(None, |_| None),
        ..RuntimeSpec::default()
    };
    let graphs = support::admit(
        &[
            ("workflow.toml", support::SETTINGS),
            (
                "workflow.fabro",
                r#"digraph Smoke {
                    start [shape=Mdiamond]
                    work [shape=parallelogram, script="true"]
                    exit [shape=Msquare]
                    start -> work -> exit
                }"#,
            ),
        ],
        Launch::default(),
        &runtime,
    );
    let root = tempfile::tempdir().expect("a temporary run directory");
    let mut request = support::run_request(
        "boat-no-key",
        root.path(),
        graphs,
        Arc::new(MemoryRunStore::new()),
        runtime,
        support::no_questions(Arc::new(support::Silent)),
    );
    request.provider = SandboxProviderKind::BOAT;
    let outcome = engine::run(request)
        .await
        .expect("the run records its failure");
    assert_eq!(outcome.status, RunStatus::Failed);
    let failure = outcome.failure.unwrap_or_default();
    assert!(failure.contains("BOAT_API_KEY"), "{failure}");
}
