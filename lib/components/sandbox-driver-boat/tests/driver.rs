//! Driver behaviour against `fake_boat`: what reaches Boat's API, and what
//! the SSH transport does across stops, resumes and load.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use sandbox_driver::{
    ExecSpec, HealthStatus, LifecycleTimers, NetworkPolicy, Sandbox, SandboxProvider,
    SandboxSource, SandboxSpec, SnapshotId, SpawnSpec,
};
use sandbox_driver_boat::fake_boat::{FakeBoat, FakeOptions, InjectedFailure, KeyMode};
use sandbox_driver_boat::{BASE_SNAPSHOT, BoatProvider, Timing, WORKING_DIRECTORY_LABEL};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time;

fn spec() -> SandboxSpec {
    SandboxSpec::new(SandboxSource::Snapshot {
        id: SnapshotId::try_new(BASE_SNAPSHOT.to_owned()).expect("valid snapshot id"),
    })
    .label("petri.run", "run-1")
}

async fn run(sandbox: &dyn Sandbox, script: &str) -> String {
    let result = sandbox
        .exec()
        .run(&ExecSpec::bash(script))
        .await
        .expect("exec runs");
    assert!(
        result.success(),
        "{script}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).expect("utf-8 output")
}

#[tokio::test(flavor = "multi_thread")]
async fn create_sends_a_bounded_closed_off_request_with_an_idempotency_key() {
    let fake = FakeBoat::start().await;
    let provider = fake.provider();
    let sandbox = provider.create(&spec(), None).await.unwrap();

    let creates = fake.requests_to("POST", "/sandboxes");
    assert_eq!(creates.len(), 1);
    let body = &creates[0].body;
    assert_eq!(body["type"], "default");
    assert_eq!(body["labels"]["petri.run"], "run-1");
    assert_eq!(body["noEnv"], true);
    // Boat's own default, not the account's cap: a lost sandbox bills for
    // an hour at most.
    assert_eq!(body["ttlSeconds"], 3600);
    assert!(body.get("network").is_none(), "{body}");
    assert!(
        body.get("env").is_none() && body.get("environment").is_none(),
        "{body}"
    );
    assert!(
        creates[0]
            .idempotency_key
            .as_deref()
            .is_some_and(|key| !key.is_empty())
    );

    // The working directory is made under $HOME and recorded for attach.
    let home = fake.home(sandbox.id().as_str()).unwrap();
    let expected = format!("{}/workspace", home.display());
    assert_eq!(sandbox.working_directory(), expected);
    assert_eq!(run(sandbox.as_ref(), "pwd").await.trim(), expected);
    let status = sandbox.describe().await.unwrap();
    assert_eq!(status.labels.get(WORKING_DIRECTORY_LABEL), Some(&expected));
    sandbox.delete().await.unwrap();
}

fn extensions(fake: &FakeBoat, id: &str) -> usize {
    fake.requests_to("PATCH", id)
        .iter()
        .filter(|request| request.body["extendOnly"] == true)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_keep_alive_extends_the_auto_stop_until_the_sandbox_is_deleted() {
    let fake = FakeBoat::start().await;
    let mut timers = LifecycleTimers::default();
    timers.ttl = Some(Duration::from_secs(1));
    let sandbox = fake
        .provider()
        .create(&spec().timers(timers), None)
        .await
        .unwrap();
    let id = sandbox.id().as_str().to_owned();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        extensions(&fake, &id) >= 2,
        "{:?}",
        fake.requests_to("PATCH", &id)
    );

    sandbox.delete().await.unwrap();
    let after_delete = extensions(&fake, &id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(extensions(&fake, &id), after_delete);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_handle_stops_extending_so_the_deadline_stops_the_machine() {
    let fake = FakeBoat::start().await;
    let mut timers = LifecycleTimers::default();
    timers.ttl = Some(Duration::from_secs(1));
    let sandbox = fake
        .provider()
        .create(&spec().timers(timers), None)
        .await
        .unwrap();
    let sandbox_id = sandbox.id().clone();
    let id = sandbox_id.as_str().to_owned();
    drop(sandbox);
    let dropped = extensions(&fake, &id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(extensions(&fake, &id), dropped);
    fake.provider().delete(&sandbox_id, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn ttl_is_capped_by_the_trial_plan() {
    let mut options = FakeOptions::default();
    options.limits["sandboxPlanKey"] = json!("trial");
    let fake = FakeBoat::start_with(options).await;
    let mut timers = LifecycleTimers::default();
    timers.ttl = Some(Duration::from_hours(10));
    let sandbox = fake
        .provider()
        .create(&spec().timers(timers), None)
        .await
        .unwrap();
    let body = &fake.requests_to("POST", "/sandboxes")[0].body;
    assert_eq!(body["ttlSeconds"], 7200);

    // The keep-alive only ever moves the auto-stop later.
    sandbox.refresh_activity().await.unwrap();
    let patch = fake.requests_to("PATCH", sandbox.id().as_str());
    let last = &patch.last().unwrap().body;
    assert_eq!(last["extendOnly"], true);
    assert_eq!(last["ttlSeconds"], 7200);
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retried_create_makes_one_sandbox() {
    let fake = FakeBoat::start().await;
    let provider = fake.provider();
    let spec = spec().provider_config(json!({"idempotency_key": "run-1/scope-1"}));
    // A start window that clears with time is waited out inside the call.
    fake.inject(InjectedFailure::new("POST", "/sandboxes", 503, "no_ready_machine").retry_after(0));
    let first = provider.create(&spec, None).await.unwrap();
    // The caller retries after a lost answer: same key, same sandbox.
    let second = provider.create(&spec, None).await.unwrap();
    assert_eq!(first.id(), second.id());
    assert_eq!(fake.sandbox_ids().len(), 1);
    let keys: Vec<_> = fake
        .requests_to("POST", "/sandboxes")
        .into_iter()
        .map(|request| request.idempotency_key)
        .collect();
    assert_eq!(keys.len(), 3);
    assert!(
        keys.iter()
            .all(|key| key.as_deref() == Some("run-1/scope-1"))
    );
    first.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trial_compute_cap_is_not_retried() {
    let fake = FakeBoat::start().await;
    fake.inject(
        InjectedFailure::new("POST", "/sandboxes", 429, "trial_compute_limit_reached")
            .retry_after(1),
    );
    let error = fake.provider().create(&spec(), None).await.err().unwrap();
    assert!(
        error.to_string().contains("trial_compute_limit_reached"),
        "{error}"
    );
    assert_eq!(fake.requests_to("POST", "/sandboxes").len(), 1);
    assert!(fake.sandbox_ids().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_at_its_ceiling_is_not_retried() {
    let fake = FakeBoat::start().await;
    fake.inject(
        InjectedFailure::new("POST", "/sandboxes", 429, "rate_limited")
            .retry_after(0)
            .details(json!({"cause": "ceiling"})),
    );
    assert!(fake.provider().create(&spec(), None).await.is_err());
    assert_eq!(fake.requests_to("POST", "/sandboxes").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_sends_the_confirm_header_and_waits_for_the_operation() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let id = sandbox.id().as_str().to_owned();
    sandbox.delete().await.unwrap();
    let deletes = fake.requests_to("DELETE", &id);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].confirm_delete.as_deref(), Some(id.as_str()));
    // The fake completes an operation on its second read.
    assert_eq!(
        fake.requests_to("GET", "/deletion-operations/bdop_fake1")
            .len(),
        2
    );
    assert!(fake.sandbox_ids().is_empty());
    // Deleting again, or by id, succeeds.
    sandbox.delete().await.unwrap();
    fake.provider().delete(sandbox.id(), None).await.unwrap();
}

async fn stop_start_cycle(options: FakeOptions) {
    let rotates = options.rotate_host_key_on_resume;
    let fake = FakeBoat::start_with(options).await;
    let sandbox = fake
        .provider()
        .create(&spec(), None)
        .await
        .expect("stop/start cycle step");
    let id = sandbox.id().as_str().to_owned();
    run(sandbox.as_ref(), "echo one > note").await;
    let first_key = fake.host_key(&id).expect("stop/start cycle step");
    let registrations = fake.requests_to("POST", "/sshkey").len();

    sandbox.stop().await.expect("stop/start cycle step");
    assert_eq!(fake.state_of(&id).as_deref(), Some("archived"));
    sandbox.start().await.expect("stop/start cycle step");
    assert_eq!(run(sandbox.as_ref(), "cat note").await, "one\n");

    let second_key = fake.host_key(&id).expect("stop/start cycle step");
    assert_eq!(first_key != second_key, rotates);
    assert_eq!(fake.requests_to("POST", "/sshkey").len(), registrations + 1);
    sandbox.delete().await.expect("stop/start cycle step");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_after_stop_registers_again_and_pins_a_new_host_key() {
    stop_start_cycle(FakeOptions::default()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_after_stop_works_when_the_host_key_is_kept() {
    stop_start_cycle(FakeOptions {
        rotate_host_key_on_resume: false,
        ..FakeOptions::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_registration_works_whether_keys_accumulate_or_replace() {
    for mode in [KeyMode::Append, KeyMode::Replace] {
        let fake = FakeBoat::start_with(FakeOptions {
            key_mode: mode,
            ..FakeOptions::default()
        })
        .await;
        let provider = fake.provider();
        let sandbox = provider.create(&spec(), None).await.unwrap();
        run(sandbox.as_ref(), "true").await;
        // A second process (the server, say) attaches and registers the same
        // derived key; both keep working.
        let attached = provider.attach(sandbox.id(), None).await.unwrap();
        run(attached.as_ref(), "true").await;
        run(sandbox.as_ref(), "true").await;
        assert_eq!(
            fake.authorized_key_count(sandbox.id().as_str()),
            1,
            "{mode:?}"
        );
        assert_eq!(attached.working_directory(), sandbox.working_directory());
        sandbox.delete().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_replaced_behind_the_handle_is_reached_again() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let id = sandbox.id().as_str().to_owned();
    run(sandbox.as_ref(), "true").await;
    // Boat's own auto-stop, then another process resumes it: the old
    // connection is dead and the host key changed.
    fake.expire(&id);
    let other = fake.provider().attach(sandbox.id(), None).await.unwrap();
    other.start().await.unwrap();
    assert_eq!(run(sandbox.as_ref(), "echo back").await, "back\n");
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn twelve_channels_at_once_succeed_on_two_connections() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    run(sandbox.as_ref(), "true").await;
    let before = fake.ssh_connections(sandbox.id().as_str());
    let commands = (0..12).map(|index| {
        let sandbox = Arc::clone(&sandbox);
        tokio::spawn(async move { run(sandbox.as_ref(), &format!("sleep 1; echo {index}")).await })
    });
    let outputs = join_all(commands).await;
    for (index, output) in outputs.into_iter().enumerate() {
        assert_eq!(output.unwrap(), format!("{index}\n"));
    }
    let opened = fake.ssh_connections(sandbox.id().as_str()) - before;
    assert!(opened <= 2, "opened {opened} connections for 12 channels");
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn spawn_stdio_round_trips_binary_lines_with_its_environment() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let mut spawn = SpawnSpec::bash("printf '%s\\n' \"$GREETING\"; exec cat");
    spawn
        .env
        .insert("GREETING".to_owned(), "hello there".to_owned());
    let mut process = sandbox.exec().spawn_stdio(&spawn).await.unwrap();
    let mut stdout = BufReader::new(process.stdout);
    let mut line = Vec::new();
    stdout.read_until(b'\n', &mut line).await.unwrap();
    assert_eq!(line, b"hello there\n");
    let payload = [0_u8, 159, 146, 150, b'\n'];
    process.stdin.write_all(&payload).await.unwrap();
    process.stdin.flush().await.unwrap();
    line.clear();
    stdout.read_until(b'\n', &mut line).await.unwrap();
    assert_eq!(line, payload);
    process.stdin.shutdown().await.unwrap();
    let (_, code) = process.handle.wait().await;
    assert_eq!(code, Some(0));
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn an_idle_stdio_stream_survives_past_the_keepalive_interval() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let mut process = sandbox
        .exec()
        .spawn_stdio(&SpawnSpec::new("cat"))
        .await
        .unwrap();
    let mut stdout = BufReader::new(process.stdout);
    let mut line = String::new();
    process.stdin.write_all(b"first\n").await.unwrap();
    stdout.read_line(&mut line).await.unwrap();
    assert_eq!(line, "first\n");

    // Fifteen idle minutes: far past Boat's ten-minute idle cut and many
    // keep-alive intervals.
    time::pause();
    time::sleep(Duration::from_mins(15)).await;
    time::resume();

    line.clear();
    process.stdin.write_all(b"second\n").await.unwrap();
    stdout.read_line(&mut line).await.unwrap();
    assert_eq!(line, "second\n");
    process.handle.terminate().await;
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sandbox_environment_reaches_every_command_and_survives_attach() {
    let fake = FakeBoat::start().await;
    let provider = fake.provider();
    let spec = spec().env_var("FABRO_TOKEN_FOR_TEST", "not-a-secret value");
    let sandbox = provider.create(&spec, None).await.unwrap();
    assert_eq!(
        run(sandbox.as_ref(), "printf %s \"$FABRO_TOKEN_FOR_TEST\"").await,
        "not-a-secret value"
    );
    let attached = provider.attach(sandbox.id(), None).await.unwrap();
    let env = attached.environment().await.unwrap();
    assert_eq!(
        env.get("FABRO_TOKEN_FOR_TEST").map(String::as_str),
        Some("not-a-secret value")
    );
    // Boat never saw it.
    let body = &fake.requests_to("POST", "/sandboxes")[0].body;
    assert!(!body.to_string().contains("not-a-secret"));
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn block_sends_deny_and_describe_reports_blocked() {
    let fake = FakeBoat::start().await;
    let sandbox = fake
        .provider()
        .create(&spec().network(NetworkPolicy::Block), None)
        .await
        .unwrap();
    let body = &fake.requests_to("POST", "/sandboxes")[0].body;
    assert_eq!(body["network"]["mode"], "deny");
    assert_eq!(
        sandbox.describe().await.unwrap().network,
        Some(NetworkPolicy::Block)
    );

    sandbox
        .update_network(&NetworkPolicy::DomainAllowList {
            domains: vec!["github.com".to_owned()],
        })
        .await
        .unwrap();
    let put = fake.requests_to("PUT", "/network");
    assert_eq!(
        put[0].body,
        json!({"mode": "allow", "allow": ["github.com"]})
    );
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restricted_network_without_network_controls_fails_with_boats_reason() {
    let fake = FakeBoat::start_with(FakeOptions {
        network_controls: false,
        ..FakeOptions::default()
    })
    .await;
    let error = fake
        .provider()
        .create(&spec().network(NetworkPolicy::Block), None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("plan"), "{error}");
    // An open sandbox still works on that plan.
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_keep_the_working_directory() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let labels = BTreeMap::from([("petri.run".to_owned(), "run-2".to_owned())]);
    sandbox.set_labels(&labels).await.unwrap();
    let status = sandbox.describe().await.unwrap();
    assert_eq!(
        status.labels.get("petri.run").map(String::as_str),
        Some("run-2")
    );
    assert!(status.labels.contains_key(WORKING_DIRECTORY_LABEL));
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn preview_urls_are_boats_own_with_their_token() {
    let fake = FakeBoat::start_with(FakeOptions {
        token_in_preview_urls: true,
        ..FakeOptions::default()
    })
    .await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let preview = sandbox.preview_urls().unwrap();
    let url = preview.preview_url(3000).await.unwrap();
    assert!(url.url.contains("_token="), "{}", url.url);
    assert!(url.headers.is_empty());
    let host = fake.requests_to("POST", "/host");
    assert_eq!(host[0].body, json!({"port": 3000, "localhost": true}));
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn vnc_asks_again_while_the_desktop_is_provisioning() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec(), None).await.unwrap();
    let vnc = sandbox.vnc().unwrap().vnc_connection().await.unwrap();
    assert!(vnc.url.starts_with("https://"));
    assert_eq!(fake.requests_to("POST", "/desktop").len(), 2);
    assert!(
        fake.requests_to("POST", "/desktop")[0]
            .query
            .contains("vnc=1")
    );
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn health_reports_identity_and_a_refused_key() {
    let fake = FakeBoat::start().await;
    let health = fake.provider().health().await.unwrap();
    assert_eq!(health.status, HealthStatus::Ok);
    assert_eq!(health.identity.as_deref(), Some("user:fake-user"));

    let mut options = FakeOptions::default();
    options.limits["teamId"] = json!("team_fake");
    let team = FakeBoat::start_with(options).await;
    let health = team.provider().health().await.unwrap();
    assert_eq!(health.identity.as_deref(), Some("team:team_fake"));
    assert!(team.requests_to("GET", "/me").is_empty());

    let refused = BoatProvider::with_client(fake.client_with_key("boat_fake_wrong_key"))
        .with_timing(Timing::fast());
    let health = refused.health().await.unwrap();
    assert_eq!(health.status, HealthStatus::Unauthorized);
    // Health never starts anything.
    assert!(fake.requests_to("POST", "/sandboxes").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn list_filters_by_label_and_hides_deleted_sandboxes() {
    let fake = FakeBoat::start().await;
    let provider = fake.provider();
    let one = provider.create(&spec(), None).await.unwrap();
    let two = provider
        .create(&spec().label("petri.run", "run-2"), None)
        .await
        .unwrap();
    let mut filter = sandbox_driver::SandboxFilter::default();
    filter
        .labels
        .insert("petri.run".to_owned(), "run-2".to_owned());
    let listed = provider.list(&filter).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(&listed[0].id, two.id());
    two.delete().await.unwrap();
    assert!(provider.list(&filter).await.unwrap().is_empty());
    one.delete().await.unwrap();
}
