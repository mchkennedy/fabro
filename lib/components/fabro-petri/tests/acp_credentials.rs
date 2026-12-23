//! An ACP stage on a catalog agent with a credential slot, run for two
//! users through Fabro's check (`fabro_petri::acp_admission`) and the
//! run's secrets (`VaultSecrets::for_run`), then projected: a user who
//! stored a value runs the agent with it, masked in every record, and the
//! stage names their login; a user who stored none runs the stage on the API
//! agent, and the stage says why.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fabro_petri::acp_admission::AcpCheck;
use fabro_petri::projection::{Item, RunView};
use fabro_petri::runtime::RuntimeSpec;
use fabro_petri::secrets::VaultSecrets;
use fabro_store::platform_records::{PlatformRecord, RunCreatedRecord, StoredPlatformRecord};
use fabro_types::auth::IdpIdentity;
use fabro_types::{
    AcpAgentFields, AcpAgentId, AcpCredentialMode, ActingUser, RunId, StageId, StageProjection,
    test_support as types_support,
};
use fabro_vault::Vault;
use pebble_coding_agent::test_support::{ScriptedCall, scripted_client, text_response};
use petri_execution::events::replay_run;
use petri_execution::host::{self, HostRun};
use petri_runtime::RunOptions;
use petri_runtime::executor::Retention;
use petri_runtime::frontend::CompileInputs;
use petri_runtime::ir::RunStatus;
use petri_store::{Access, MemoryRunStore, RunKey, RunStore};
use serde_json::Value;
use tokio::fs;

const SLOT: &str = "CLAUDE_CODE_OAUTH_TOKEN";
const ALICE_TOKEN: &str = "alice-oauth-token-value";

fn agent_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata/scripted_acp_agent.py")
}

fn alice() -> ActingUser {
    ActingUser {
        identity: IdpIdentity::new("https://github.com", "1001").expect("an identity"),
        login:    "alice".into(),
    }
}

fn bob() -> ActingUser {
    ActingUser {
        identity: IdpIdentity::new("https://github.com", "1002").expect("an identity"),
        login:    "bob".into(),
    }
}

fn claude() -> AcpAgentId {
    AcpAgentId::new("claude").expect("an agent id")
}

/// One agent stage on the run's default agent, the catalog's `claude`; the
/// graph's default model is the API route it falls back to.
async fn install_bundle(root: &Path) -> PathBuf {
    let bundle = root.join(".fabro").join("workflows").join("acp");
    fs::create_dir_all(&bundle)
        .await
        .expect("the bundle directory is creatable");
    fs::write(
        bundle.join("workflow.fabro"),
        r#"digraph Credentials {
    graph [goal="Say hello", default_max_retries=0, default_model="model", default_provider="test"]
    start [shape=Mdiamond]
    exit [shape=Msquare]
    work [shape=box, prompt="Say hello"]
    start -> work -> exit
}"#,
    )
    .await
    .expect("the workflow is writable");
    fs::write(
        bundle.join("workflow.toml"),
        "_version = 1\n\n[workflow]\ngraph = \"workflow.fabro\"\n\n[run.agent]\nbackend = \
         \"acp\"\n\n[run.agent.acp]\nid = \"claude\"\n",
    )
    .await
    .expect("the settings are writable");
    bundle.join("workflow.fabro")
}

/// The server's catalog as Fabro hands it to Petri: the slot is a reference
/// to the acting user's value.
fn catalog_toml(record: &Path) -> String {
    let quote = |text: &str| serde_json::to_string(text).expect("a string serializes");
    format!(
        "[agents.claude]\nconfig = {{ command = \"python3\", args = [{script}], env = {{ \
         ACP_ENV_RECORD = {record}, ACP_ENV_RECORD_KEYS = \"{SLOT}\", {SLOT} = {{ \"$secret\" = \
         \"acp-user:claude:{SLOT}\" }} }} }}\n",
        script = quote(&agent_script().display().to_string()),
        record = quote(&record.display().to_string()),
    )
}

struct Ran {
    stage:  StageProjection,
    events: Vec<Value>,
    seen:   Option<Value>,
}

async fn run_as(user: ActingUser) -> Ran {
    let root = tempfile::tempdir().expect("a temp dir");
    let workflow = install_bundle(root.path()).await;
    let record = root.path().join("env.json");
    let run_id = RunId::new();
    let store = Arc::new(MemoryRunStore::new());
    let credentials = if user.login == "alice" {
        BTreeMap::from([(
            claude(),
            BTreeMap::from([(SLOT.to_owned(), ALICE_TOKEN.to_owned())]),
        )])
    } else {
        BTreeMap::new()
    };
    let check = AcpCheck {
        agents:         HashMap::from([(claude(), AcpAgentFields {
            command: vec!["python3".into()],
            credentials: AcpCredentialMode::PerUser,
            credential_env: vec![SLOT.into()],
            ..AcpAgentFields::default()
        })]),
        acting_user:    Some(user),
        credentials:    credentials.clone(),
        dev_token_only: false,
        empty_home:     root.path().join("run").join("acp-home"),
    };
    let (client, _provider) = scripted_client(vec![ScriptedCall::response(text_response(
        "hello from the api",
    ))]);
    let mut options = RunOptions::new(root.path().join("run"));
    options.grace = Duration::from_secs(2);
    options.retention = Retention::Never;
    options.echo = false;
    options.run_key = Some(RunKey::new(run_id.to_string()));
    let rt = RuntimeSpec {
        acp_agent_catalog_toml: Some(catalog_toml(&record)),
        model_client: Some(client),
        acp_check: Some(check),
        ..RuntimeSpec::default()
    }
    .runtime(true)
    .secrets(VaultSecrets::for_run(
        &Vault::from_entries(HashMap::new()),
        &credentials,
    ))
    .store(Arc::clone(&store) as Arc<dyn RunStore>)
    .options(options);
    let lowered = rt
        .check(&workflow, None, None, &CompileInputs::new())
        .expect("the workflow file loads");
    let graph = lowered
        .graph
        .unwrap_or_else(|| panic!("the workflow lowers: {:?}", lowered.diagnostics));
    let report = host::run_configured(&rt, HostRun::new(graph), |_, _| {})
        .await
        .expect("the run completes");
    assert_eq!(
        report.status,
        RunStatus::Success,
        "errors: {:?}",
        report.state.errors()
    );

    let logs = store
        .open(&RunKey::new(run_id.to_string()), Access::Read)
        .await
        .expect("the run opens");
    let replayed = replay_run(&*logs).await.expect("the record replays");
    let mut spec = types_support::test_run_spec();
    spec.run_id = run_id;
    let created = StoredPlatformRecord {
        seq:         1,
        recorded_at: 0,
        record:      PlatformRecord::RunCreated(RunCreatedRecord {
            spec,
            title: Some("Say hello".to_string()),
            parent_id: None,
            retried_from: None,
            web_url: None,
        }),
        position:    None,
    };
    let mut view = RunView::new();
    view.fold(&Item::Platform(&created), 1);
    for (index, event) in replayed.iter().enumerate() {
        view.fold(&Item::Petri(event), index as u64 + 2);
    }
    let stage = view
        .projection()
        .expect("the run has a projection")
        .stage(&StageId::new("work", 1))
        .expect("the stage is projected")
        .clone();
    let events = replayed
        .iter()
        .map(|event| serde_json::to_value(event).expect("an event serializes"))
        .collect();
    let seen = fs::read_to_string(&record)
        .await
        .ok()
        .map(|text| serde_json::from_str(&text).expect("the record is JSON"));
    Ran {
        stage,
        events,
        seen,
    }
}

#[tokio::test]
async fn a_user_with_a_stored_value_runs_the_agent_with_it_and_the_stage_names_them() {
    let ran = run_as(alice()).await;
    let seen = ran.seen.expect("the agent started");
    assert_eq!(
        seen[SLOT], ALICE_TOKEN,
        "the slot resolved to alice's value"
    );
    let home = seen["HOME"].as_str().expect("HOME is set");
    assert!(
        home.ends_with("acp-home"),
        "a host run's agent gets the empty per-run HOME: {home}"
    );
    assert_eq!(ran.stage.credential_login.as_deref(), Some("alice"));
    assert_eq!(ran.stage.backend_fallback, None);
    let model = ran
        .stage
        .usage_model()
        .expect("the stage has a usage identity");
    assert!(
        model.is_acp(),
        "an admitted stage goes under acp:<model>: {model:?}"
    );
    let text = serde_json::to_string(&ran.events).expect("events serialize");
    assert!(
        !text.contains(ALICE_TOKEN),
        "no record carries the value, though the agent printed it"
    );
}

#[tokio::test]
async fn a_user_with_no_stored_value_runs_the_stage_on_the_api_and_the_stage_says_why() {
    let ran = run_as(bob()).await;
    assert!(ran.seen.is_none(), "the agent never started");
    let fallback = ran
        .stage
        .backend_fallback
        .clone()
        .expect("the stage fell back");
    assert_eq!(fallback.agent.as_deref(), Some("claude"));
    assert_eq!(fallback.reason, "no_credentials");
    assert_eq!(fallback.model.as_deref(), Some("model"));
    assert_eq!(ran.stage.credential_login, None);
    assert!(
        ran.stage.usage_model().is_none_or(|model| !model.is_acp()),
        "a stage that fell back is not under acp: {:?}",
        ran.stage.usage_model()
    );
}
