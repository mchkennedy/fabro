//! A sandbox-driver provider for Boat (`https://boat.dev`) virtual machines.
//!
//! Lifecycle goes through Boat's HTTP API; commands, files and terminals go
//! over SSH and SFTP to the machine, with a key derived per sandbox from the
//! API key and registered through `POST /sandboxes/{id}/sshkey`.

pub mod client;
#[expect(
    dead_code,
    reason = "the provider that uses the transport lands with step 4"
)]
mod error;
#[expect(
    dead_code,
    reason = "the provider that uses the transport lands with step 4"
)]
mod exec;
#[expect(
    dead_code,
    reason = "the provider that uses the transport lands with step 4"
)]
mod fs;
#[expect(
    dead_code,
    reason = "the provider that uses the transport lands with step 4"
)]
mod pty;
#[expect(
    dead_code,
    reason = "the provider that uses the transport lands with step 4"
)]
mod ssh;

pub use client::{BoatClient, BoatConfig, BoatError, DEFAULT_API_URL};
