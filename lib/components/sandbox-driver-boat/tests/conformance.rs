//! The sandbox-driver conformance battery against `fake_boat`: Boat's API
//! as documented, and a local SSH and SFTP server for the machine.

use std::sync::Arc;

use sandbox_driver::{SandboxSource, SandboxSpec, SnapshotId};
use sandbox_driver_boat::BASE_SNAPSHOT;
use sandbox_driver_boat::fake_boat::FakeBoat;
use sandbox_driver_conformance::{Conformance, SpecFactory};

fn specs() -> SpecFactory {
    SpecFactory::new(|| {
        SandboxSpec::new(SandboxSource::Snapshot {
            id: SnapshotId::try_new(BASE_SNAPSHOT.to_owned()).expect("valid snapshot id"),
        })
    })
}

#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::print_stderr,
    reason = "the per-check report is the test's evidence"
)]
async fn boat_provider_passes_conformance_against_the_fake() {
    let fake = FakeBoat::start().await;
    let report = Conformance::new(Arc::new(fake.provider()), specs())
        .run()
        .await;
    eprintln!("{report}");
    report.assert_pass();
    assert!(
        fake.sandbox_ids().is_empty(),
        "conformance left sandboxes behind: {:?}",
        fake.sandbox_ids()
    );
}
