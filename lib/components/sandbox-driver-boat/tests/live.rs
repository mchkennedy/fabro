//! The conformance battery against Boat's live API. Ignored by default: it
//! creates real sandboxes, which bill the account behind `BOAT_API_KEY`.
//! Run with `cargo nextest run -p sandbox-driver-boat --profile e2e
//! --run-ignored only`.

use std::sync::Arc;

use sandbox_driver::{SandboxSource, SandboxSpec, SnapshotId};
use sandbox_driver_boat::{BASE_SNAPSHOT, BoatConfig, BoatProvider};
use sandbox_driver_conformance::{Conformance, SpecFactory};

#[fabro_macros::e2e_test(live("BOAT_API_KEY"))]
#[expect(
    clippy::print_stderr,
    reason = "the per-check report is the test's evidence"
)]
async fn boat_provider_passes_conformance_live() {
    let key = fabro_test::require_env("BOAT_API_KEY").expect("guard checked the credential");
    let provider = BoatProvider::new(BoatConfig::new(key)).expect("Boat client");
    let specs = SpecFactory::new(|| {
        SandboxSpec::new(SandboxSource::Snapshot {
            id: SnapshotId::try_new(BASE_SNAPSHOT.to_owned()).expect("valid snapshot id"),
        })
        .label("fabro.test", "sandbox-driver-boat")
        .provider_config(serde_json::json!({"type": "small"}))
    });
    let report = Conformance::new(Arc::new(provider), specs).run().await;
    eprintln!("{report}");
    report.assert_pass();
}
