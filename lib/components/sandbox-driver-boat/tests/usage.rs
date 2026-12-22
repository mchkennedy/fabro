//! Usage, metrics and usage by label, read through the client against the
//! fake Boat API.

use std::time::{Duration, UNIX_EPOCH};

use sandbox_driver::{SandboxProvider, SandboxSource, SandboxSpec, SnapshotId};
use sandbox_driver_boat::BASE_SNAPSHOT;
use sandbox_driver_boat::client::MetricsRange;
use sandbox_driver_boat::fake_boat::{FakeBoat, InjectedFailure};

fn spec(run: &str) -> SandboxSpec {
    SandboxSpec::new(SandboxSource::Snapshot {
        id: SnapshotId::try_new(BASE_SNAPSHOT.to_owned()).expect("valid snapshot id"),
    })
    .label("petri.run", run)
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_asks_for_the_peaks_and_outlives_the_sandbox() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec("run-1"), None).await.unwrap();
    let id = sandbox.id().as_str().to_owned();
    fake.set_billed_seconds(&id, 4980);

    let since = UNIX_EPOCH + Duration::from_secs(1_756_684_800);
    let usage = fake.client().usage(&id, Some(since)).await.unwrap();
    assert_eq!(usage.sandbox_id, id);
    assert_eq!(usage.seconds, 4980);
    assert!((usage.dollars - 0.0498).abs() < 1e-9);
    assert!(usage.running);
    assert_eq!(usage.peak_memory_bytes, Some(1_073_741_824));
    assert_eq!(usage.oom_kills, Some(0));
    let request = fake.requests_to("GET", "/usage").remove(0);
    assert!(
        request
            .query
            .contains("include=peakMemoryBytes%2CpeakCpu%2CoomKills%2CdeletedAt"),
        "{}",
        request.query
    );
    assert!(
        request.query.contains("since=1756684800"),
        "{}",
        request.query
    );

    sandbox.delete().await.unwrap();
    let usage = fake.client().usage(&id, None).await.unwrap();
    assert!(!usage.running);
    assert!(usage.deleted_at.is_some());
    assert_eq!(usage.seconds, 4980);
}

#[tokio::test(flavor = "multi_thread")]
async fn metrics_send_the_range_and_monitoring_off_is_a_409() {
    let fake = FakeBoat::start().await;
    let sandbox = fake.provider().create(&spec("run-1"), None).await.unwrap();
    let id = sandbox.id().as_str().to_owned();

    let metrics = fake
        .client()
        .metrics(&id, MetricsRange::Hour)
        .await
        .unwrap();
    assert_eq!(metrics.series.len(), 2);
    assert_eq!(metrics.current.as_ref(), metrics.series.last());
    assert_eq!(fake.requests_to("GET", "/metrics")[0].query, "range=1h");

    fake.inject(InjectedFailure::new(
        "GET",
        "/metrics",
        409,
        "monitoring_off",
    ));
    let error = fake
        .client()
        .metrics(&id, MetricsRange::Week)
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(409));
    assert_eq!(error.code(), Some("monitoring_off"));
    sandbox.delete().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_by_label_counts_deleted_sandboxes() {
    let fake = FakeBoat::start().await;
    let provider = fake.provider();
    let first = provider.create(&spec("run-1"), None).await.unwrap();
    let second = provider.create(&spec("run-1"), None).await.unwrap();
    let other = provider.create(&spec("run-2"), None).await.unwrap();
    fake.set_billed_seconds(first.id().as_str(), 600);
    fake.set_billed_seconds(second.id().as_str(), 300);
    fake.set_billed_seconds(other.id().as_str(), 100);
    first.delete().await.unwrap();

    let usage = fake
        .client()
        .usage_by_label("petri.run", None)
        .await
        .unwrap();
    assert_eq!(usage.groups[0].value.as_deref(), Some("run-1"));
    assert_eq!(usage.groups[0].sandboxes, 2);
    assert_eq!(usage.groups[0].seconds, 900);
    assert_eq!(usage.groups[1].value.as_deref(), Some("run-2"));
    assert_eq!(usage.total.as_ref().map(|total| total.seconds), Some(1000));
    assert!(!usage.has_more);
    assert_eq!(
        fake.requests_to("GET", "/api/v1/usage")[0].query,
        "groupBy=label%3Apetri.run"
    );
    second.delete().await.unwrap();
    other.delete().await.unwrap();
}
