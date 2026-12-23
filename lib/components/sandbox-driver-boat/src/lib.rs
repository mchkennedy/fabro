//! A sandbox-driver provider for Boat (`https://boat.dev`) virtual machines.
//!
//! Lifecycle goes through Boat's HTTP API; commands, files and terminals go
//! over SSH and SFTP to the machine, with a key derived per sandbox from the
//! API key and registered through `POST /sandboxes/{id}/sshkey`.

#![expect(
    clippy::result_large_err,
    reason = "the driver returns sandbox-driver's typed error, as every provider must"
)]

pub mod client;
mod error;
mod exec;
mod fs;
mod provider;
mod pty;
mod sandbox;
pub mod sizes;
mod ssh;

#[cfg(feature = "test-support")]
pub mod fake_boat;

pub use client::{BoatClient, BoatConfig, BoatError, DEFAULT_API_URL};
pub use provider::{
    BASE_SNAPSHOT, BoatProvider, BoatProviderConfig, DEFAULT_WORKING_DIRECTORY,
    WORKING_DIRECTORY_LABEL,
};
pub use sandbox::{BoatSandboxHandle, Timing};
