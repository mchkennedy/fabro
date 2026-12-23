//! Fabro's Boat selection reaches the Boat driver through Petri's linked
//! backend and real executor, against the in-process fake of Boat.

mod support;

use std::sync::Arc;
use std::time::Duration;

use fabro_acp::test_support::ScriptedAcpAgent;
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
    #[expect(
        clippy::disallowed_methods,
        reason = "reads the fake machine's home on the test's own disk"
    )]
    let smoke = std::fs::read_to_string(home.join("workspace/smoke.txt"))
        .expect("the stage ran in $HOME/workspace");
    assert_eq!(smoke.trim(), "smoke");
}

#[tokio::test]
async fn a_boat_run_starts_from_the_environments_snapshot() {
    let fake = FakeBoat::start().await;
    fake.save_snapshot("team-snapshot", &[]);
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
        Some(Duration::from_mins(20)),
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

/// The bootstrap tests: a run on the fake with Fabro's hooks installed and
/// the repository's script in the snapshot the machine starts from (a run
/// with no GitHub source has no checkout to bring it).
mod bootstrap {
    use fabro_petri::artifacts::StoreArtifactWriter;
    use fabro_petri::bootstrap::BootstrapSpec;
    use fabro_petri::checkpoint::RunGitSettings;
    use fabro_petri::hooks::HooksSpec;
    use fabro_petri::test_support::MemoryPlatformRecords;
    use fabro_store::platform_records::SandboxBootstrapFinishedRecord;
    use fabro_store::{ArtifactStore, PlatformRecord};
    use fabro_types::RunId;
    use object_store::memory::InMemory;
    use sha2::{Digest, Sha256};

    use super::*;

    const SCRIPT_PATH: &str = "workspace/.fabro/sandbox/bootstrap.sh";

    fn sha(script: &str) -> String {
        hex::encode(Sha256::digest(script.as_bytes()))
    }

    struct Bootstrapped {
        outcome: engine::RunOutcome,
        /// The run's `sandbox.bootstrap.*` records.
        records: Vec<PlatformRecord>,
        /// The run's `run.notice` records, as `(code, message)`.
        notices: Vec<(String, String)>,
    }

    async fn run(fake: &FakeBoat, snapshot: Option<&str>, timeout: Duration) -> Bootstrapped {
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
                        work [shape=parallelogram, script="test -f $HOME/prepared && echo ready > ready.txt"]
                        exit [shape=Msquare]
                        start -> work -> exit
                    }"#,
                ),
            ],
            Launch::default(),
            &runtime,
        );
        let root = tempfile::tempdir().expect("a temporary run directory");
        let run_id = RunId::new();
        let records = Arc::new(MemoryPlatformRecords::new());
        let mut request = support::run_request(
            &run_id.to_string(),
            root.path(),
            graphs,
            Arc::new(MemoryRunStore::new()),
            runtime,
            support::no_questions(Arc::new(support::Silent)),
        );
        request.provider = SandboxProviderKind::BOAT;
        request.image = EnvironmentImageSettings {
            snapshot: snapshot.map(str::to_owned),
            ..EnvironmentImageSettings::default()
        };
        request.hooks = Some(HooksSpec {
            records:         records.clone(),
            // A Boat run with no GitHub source: its workspace is in the
            // sandbox and takes no checkpoints.
            git:             RunGitSettings {
                host_workspaces: false,
                ..RunGitSettings::default()
            },
            artifacts:       Vec::new(),
            test_gates:      None,
            artifact_writer: Arc::new(StoreArtifactWriter::new(ArtifactStore::new(
                Arc::new(InMemory::new()),
                "bootstrap-test",
            ))),
            source:          None,
            publisher:       None,
            bootstrap:       Some(BootstrapSpec {
                path: ".fabro/sandbox/bootstrap.sh".to_owned(),
                timeout,
            }),
        });
        let outcome = engine::run(request).await.expect("the run finishes");
        let all: Vec<PlatformRecord> = records
            .records(&run_id)
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        let notices = all
            .iter()
            .filter_map(|record| match record {
                PlatformRecord::RunNotice(notice) => {
                    Some((notice.code.clone(), notice.message.clone()))
                }
                _ => None,
            })
            .collect();
        let records = all
            .into_iter()
            .filter(|record| record.kind().to_string().starts_with("sandbox.bootstrap."))
            .collect();
        Bootstrapped {
            outcome,
            records,
            notices,
        }
    }

    fn finished(records: &[PlatformRecord]) -> &SandboxBootstrapFinishedRecord {
        match records.last() {
            Some(PlatformRecord::SandboxBootstrapFinished(record)) => record,
            other => panic!("the last bootstrap record is not a finish: {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_script_prepares_a_new_machine_and_leaves_its_stamp() {
        let fake = FakeBoat::start().await;
        let script = "set -euo pipefail\necho preparing\ntouch \"$HOME/prepared\"\n";
        fake.save_snapshot("with-script", &[(SCRIPT_PATH, script.as_bytes())]);

        let run = run(&fake, Some("with-script"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);

        let PlatformRecord::SandboxBootstrapStarted(started) = &run.records[0] else {
            panic!("{:?}", run.records);
        };
        assert_eq!(started.script_sha, sha(script));
        assert_eq!(started.path, ".fabro/sandbox/bootstrap.sh");
        assert!(
            run.records.iter().any(|record| matches!(
                record,
                PlatformRecord::SandboxBootstrapOutput(output) if output.chunk.contains("preparing")
            )),
            "{:?}",
            run.records
        );
        let finish = finished(&run.records);
        assert!(finish.succeeded() && !finish.skipped, "{finish:?}");
        assert_eq!(finish.exit_code, Some(0));

        let home = fake
            .home(&fake.sandbox_ids()[0])
            .expect("the machine's home");
        assert!(
            home.join(format!(".cache/fabro/bootstrap/{}", sha(script)))
                .exists()
        );
        assert!(
            home.join("workspace/ready.txt").exists(),
            "the stage ran after it"
        );
    }

    #[tokio::test]
    async fn a_machine_with_the_scripts_stamp_skips_it() {
        let fake = FakeBoat::start().await;
        let script = "touch \"$HOME/ran-again\"\n";
        let stamp = format!(".cache/fabro/bootstrap/{}", sha(script));
        fake.save_snapshot("bootstrapped", &[
            (SCRIPT_PATH, script.as_bytes()),
            (stamp.as_str(), b""),
            ("prepared", b""),
        ]);

        let run = run(&fake, Some("bootstrapped"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);
        assert_eq!(run.records.len(), 2, "{:?}", run.records);
        assert!(finished(&run.records).skipped);
        let home = fake
            .home(&fake.sandbox_ids()[0])
            .expect("the machine's home");
        assert!(!home.join("ran-again").exists());
    }

    #[tokio::test]
    async fn an_edited_script_runs_again_on_a_stamped_machine() {
        let fake = FakeBoat::start().await;
        let old = "touch \"$HOME/prepared\"\n";
        let new = "touch \"$HOME/prepared\" \"$HOME/edited\"\n";
        let stamp = format!(".cache/fabro/bootstrap/{}", sha(old));
        fake.save_snapshot("old-stamp", &[
            (SCRIPT_PATH, new.as_bytes()),
            (stamp.as_str(), b""),
        ]);

        let run = run(&fake, Some("old-stamp"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);
        assert!(!finished(&run.records).skipped);
        let home = fake
            .home(&fake.sandbox_ids()[0])
            .expect("the machine's home");
        assert!(home.join("edited").exists());
    }

    #[tokio::test]
    async fn no_script_runs_nothing_and_says_so_in_a_notice() {
        let fake = FakeBoat::start().await;
        fake.save_snapshot("prepared-by-hand", &[("prepared", b"")]);
        let run = run(&fake, Some("prepared-by-hand"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);
        assert!(run.records.is_empty(), "{:?}", run.records);
        let [(code, message)] = run.notices.as_slice() else {
            panic!("one notice: {:?}", run.notices);
        };
        assert_eq!(code, "sandbox_bootstrap_script_missing");
        assert!(
            message.contains(".fabro/sandbox/bootstrap.sh") && message.contains("not bootstrapped"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn a_script_that_runs_leaves_no_missing_notice() {
        let fake = FakeBoat::start().await;
        fake.save_snapshot("with-script", &[(
            SCRIPT_PATH,
            b"touch \"$HOME/prepared\"\n".as_slice(),
        )]);
        let run = run(&fake, Some("with-script"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Success, "{:?}", run.outcome);
        assert!(run.notices.is_empty(), "{:?}", run.notices);
    }

    #[tokio::test]
    async fn a_failing_script_fails_the_run_with_its_last_output() {
        let fake = FakeBoat::start().await;
        let script = "echo installing\necho 'E: Unable to locate package nope' >&2\nexit 3\n";
        fake.save_snapshot("broken", &[(SCRIPT_PATH, script.as_bytes())]);

        let run = run(&fake, Some("broken"), Duration::from_mins(1)).await;
        assert_eq!(run.outcome.status, RunStatus::Failed, "{:?}", run.outcome);
        let finish = finished(&run.records);
        assert_eq!(finish.exit_code, Some(3));
        let failure = finish.failure.as_deref().unwrap_or_default();
        assert!(failure.contains("exited with 3"), "{failure}");
        assert!(
            failure.contains("Unable to locate package nope"),
            "{failure}"
        );
        let home = fake
            .home(&fake.sandbox_ids()[0])
            .expect("the machine's home");
        assert!(
            !home
                .join(format!(".cache/fabro/bootstrap/{}", sha(script)))
                .exists(),
            "a failed script leaves no stamp"
        );
        assert!(!home.join("workspace/ready.txt").exists(), "no stage ran");
    }

    #[tokio::test]
    async fn a_script_that_runs_too_long_is_stopped_and_fails_the_run() {
        let fake = FakeBoat::start().await;
        let script = "echo started\nsleep 30\n";
        fake.save_snapshot("slow", &[(SCRIPT_PATH, script.as_bytes())]);

        let run = run(&fake, Some("slow"), Duration::from_secs(2)).await;
        assert_eq!(run.outcome.status, RunStatus::Failed, "{:?}", run.outcome);
        let finish = finished(&run.records);
        assert!(finish.timed_out, "{finish:?}");
        let failure = finish.failure.as_deref().unwrap_or_default();
        assert!(failure.contains("did not finish within 2s"), "{failure}");
        assert!(failure.contains("started"), "{failure}");
    }
}

/// A workflow's ACP agent node on a Boat machine: the agent's program runs
/// over the machine's SSH, in its workspace, and answers the node's prompt.
#[tokio::test]
async fn an_acp_agent_stage_runs_on_a_boat_machine() {
    let fake = FakeBoat::start().await;
    let agent = ScriptedAcpAgent::new();
    let config = agent.settings().config.expect("a stdio config");
    let settings_toml = format!(
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp.config]\ncommand = {}\nargs = {}\n",
        serde_json::json!(config.command),
        serde_json::json!(config.args)
    );
    let runtime = RuntimeSpec {
        sandbox: boat_config(&fake),
        settings_toml: Some(settings_toml),
        ..RuntimeSpec::default()
    };
    let graphs = support::admit(
        &[
            ("workflow.toml", support::SETTINGS),
            (
                "workflow.fabro",
                r#"digraph Acp {
                    graph [goal="Check the machine"]
                    start [shape=Mdiamond]
                    check [shape=box, prompt="Check the machine."]
                    exit [shape=Msquare]
                    start -> check -> exit
                }"#,
            ),
        ],
        Launch::default(),
        &runtime,
    );
    let root = tempfile::tempdir().expect("a temporary run directory");
    let store = Arc::new(MemoryRunStore::new());
    let mut request = support::run_request(
        "boat-acp",
        root.path(),
        graphs,
        Arc::clone(&store) as Arc<dyn petri_store::RunStore>,
        runtime,
        support::no_questions(Arc::new(support::Silent)),
    );
    request.provider = SandboxProviderKind::BOAT;
    let outcome = engine::run(request).await.expect("the run finishes");
    assert_eq!(outcome.status, RunStatus::Success, "{outcome:?}");

    assert_eq!(
        agent.prompts().len(),
        1,
        "the node's prompt reached the agent"
    );
    let ids = fake.sandbox_ids();
    assert_eq!(ids.len(), 1, "one machine for the run");
    let home = fake.home(&ids[0]).expect("the machine's home");
    let cwd = agent.cwd().expect("the agent recorded where it ran");
    // `/var` is `/private/var` on macOS; compare what the paths name.
    let canonical = |path: &std::path::Path| {
        #[expect(
            clippy::disallowed_methods,
            reason = "resolves the fake machine's home on the test's own disk"
        )]
        std::fs::canonicalize(path).expect("the path exists")
    };
    assert!(
        canonical(&cwd).starts_with(canonical(&home.join("workspace"))),
        "the agent ran in the machine's workspace: {}",
        cwd.display()
    );
}

const SLOT: &str = "CLAUDE_CODE_OAUTH_TOKEN";
const ALICE_TOKEN: &str = "alice-oauth-token-value-on-boat";

/// What an ACP stage on a Boat machine did for one acting user.
struct AcpOnBoat {
    outcome: engine::RunOutcome,
    agent:   ScriptedAcpAgent,
    records: Vec<serde_json::Value>,
    fake:    FakeBoat,
}

/// One agent stage on the catalog agent `claude`, whose credential slot is
/// a reference to the acting user's value, run on a Boat machine through
/// Fabro's check and the run's secrets, as the worker runs it. `alice` has
/// stored a value; `bob` has not.
async fn acp_on_boat_as(login: &str) -> AcpOnBoat {
    use std::collections::{BTreeMap, HashMap};

    use fabro_petri::acp_admission::AcpCheck;
    use fabro_petri::secrets::VaultSecrets;
    use fabro_types::auth::IdpIdentity;
    use fabro_types::{AcpAgentFields, AcpAgentId, AcpCredentialMode, ActingUser};
    use pebble_coding_agent::test_support::{ScriptedCall, scripted_client, text_response};

    let fake = FakeBoat::start().await;
    let agent = ScriptedAcpAgent::new();
    let config = agent.settings().config.expect("a stdio config");
    let claude = AcpAgentId::new("claude").expect("an agent id");
    let catalog = format!(
        "[agents.claude]\nconfig = {{ command = {}, args = {}, env = {{ {SLOT} = {{ \"$secret\" \
         = \"acp-user:claude:{SLOT}\" }} }} }}\n",
        serde_json::json!(config.command),
        serde_json::json!(config.args),
    );
    let user = ActingUser {
        identity: IdpIdentity::new(
            "https://github.com",
            if login == "alice" { "1001" } else { "1002" },
        )
        .expect("an identity"),
        login:    login.into(),
    };
    let credentials = if login == "alice" {
        BTreeMap::from([(
            claude.clone(),
            BTreeMap::from([(SLOT.to_owned(), ALICE_TOKEN.to_owned())]),
        )])
    } else {
        BTreeMap::new()
    };
    let root = tempfile::tempdir().expect("a temporary run directory");
    let check = AcpCheck {
        agents:         HashMap::from([(claude, AcpAgentFields {
            command: vec![config.command.clone()],
            credentials: AcpCredentialMode::PerUser,
            credential_env: vec![SLOT.into()],
            ..AcpAgentFields::default()
        })]),
        acting_user:    Some(user),
        credentials:    credentials.clone(),
        dev_token_only: false,
        empty_home:     root.path().join("acp-home"),
    };
    let (client, _provider) = scripted_client(vec![ScriptedCall::response(text_response(
        "hello from the api",
    ))]);
    let runtime = RuntimeSpec {
        sandbox: boat_config(&fake),
        acp_agent_catalog_toml: Some(catalog),
        acp_check: Some(check),
        model_client: Some(client),
        ..RuntimeSpec::default()
    };
    let graphs = support::admit(
        &[
            (
                "workflow.toml",
                "_version = 1\n\n[workflow]\ngraph = \"workflow.fabro\"\n\n[run.agent]\nbackend = \
                 \"acp\"\n\n[run.agent.acp]\nid = \"claude\"\n",
            ),
            (
                "workflow.fabro",
                r#"digraph Credentials {
                    graph [goal="Say hello", default_max_retries=0, default_model="model", default_provider="test"]
                    start [shape=Mdiamond]
                    work [shape=box, prompt="Say hello"]
                    exit [shape=Msquare]
                    start -> work -> exit
                }"#,
            ),
        ],
        Launch::default(),
        &runtime,
    );
    let store = Arc::new(MemoryRunStore::new());
    let mut request = support::run_request(
        "boat-acp-credentials",
        root.path(),
        graphs,
        Arc::clone(&store) as Arc<dyn petri_store::RunStore>,
        runtime,
        support::no_questions(Arc::new(support::Silent)),
    );
    request.provider = SandboxProviderKind::BOAT;
    request.secrets = Some(Arc::new(VaultSecrets::for_run(
        &fabro_vault::Vault::from_entries(HashMap::new()),
        &credentials,
    )));
    let outcome = engine::run(request).await.expect("the run finishes");
    let records = support::all_records(store.as_ref(), "boat-acp-credentials").await;
    AcpOnBoat {
        outcome,
        agent,
        records,
        fake,
    }
}

/// The acting user's stored value reaches the agent's process on the Boat
/// machine through the check, as on Docker, and no record of the run, no
/// Boat API request and no sandbox environment carries it.
#[tokio::test]
async fn an_acp_agent_on_boat_starts_with_the_acting_users_credentials() {
    let ran = acp_on_boat_as("alice").await;
    assert_eq!(ran.outcome.status, RunStatus::Success, "{:?}", ran.outcome);
    assert_eq!(ran.agent.prompts().len(), 1, "the agent answered the stage");
    let seen = ran.agent.environment();
    assert_eq!(seen.get(SLOT).map(String::as_str), Some(ALICE_TOKEN));
    assert!(
        !seen
            .get("HOME")
            .is_some_and(|home| home.ends_with("acp-home")),
        "a sandbox run's agent keeps the machine's HOME: {seen:?}"
    );

    let records = serde_json::to_string(&ran.records).expect("records serialize");
    assert!(
        records.contains("attractor.acp.account"),
        "the account is recorded"
    );
    assert!(
        !records.contains(ALICE_TOKEN),
        "no record carries the value"
    );
    for request in ran.fake.requests() {
        let text = format!("{} {} {}", request.path, request.query, request.body);
        assert!(!text.contains(ALICE_TOKEN), "{text}");
    }
    let ids = ran.fake.sandbox_ids();
    let home = ran.fake.home(&ids[0]).expect("the machine's home");
    #[expect(
        clippy::disallowed_methods,
        reason = "reads the fake machine's sandbox environment file on the test's own disk"
    )]
    let sandbox_env = std::fs::read(home.join(".sandbox-driver-boat/env")).unwrap_or_default();
    assert!(
        !String::from_utf8_lossy(&sandbox_env).contains(ALICE_TOKEN),
        "the machine's own environment does not hold the value"
    );
}

/// A user with no stored value: the agent never starts on the machine and
/// the stage runs on the API agent, as on Docker.
#[tokio::test]
async fn an_acp_agent_on_boat_falls_back_to_the_api_without_credentials() {
    let ran = acp_on_boat_as("bob").await;
    assert_eq!(ran.outcome.status, RunStatus::Success, "{:?}", ran.outcome);
    assert!(ran.agent.prompts().is_empty(), "the agent never started");
    let fallback = ran
        .records
        .iter()
        .find(|record| record.to_string().contains("agent.backend.fallback"))
        .expect("the stage fell back");
    assert!(
        fallback.to_string().contains("no_credentials"),
        "{fallback}"
    );
}
