//! The Boat provider served as a sandbox-driver plugin.
//!
//! Speaks the JSON-RPC plugin protocol on stdin/stdout. Reads the API key
//! from `BOAT_API_KEY`, and optionally `BOAT_API_URL` and `BOAT_ORG`. A key
//! Boat refuses is reported through `provider/health`, not at launch.
//! Stdout belongs to the protocol; logs go to stderr.

use std::io::stderr;
use std::sync::Arc;

use anyhow::Context as _;
use sandbox_driver_boat::{BoatConfig, BoatProvider};
use sandbox_driver_protocol::serve_stdio;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt};

#[expect(
    clippy::disallowed_methods,
    reason = "the standalone plugin binary is configured by its own process environment"
)]
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[tokio::main]
#[expect(
    clippy::disallowed_methods,
    reason = "the plugin's diagnostics go to stderr; stdout belongs to the protocol"
)]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(stderr))
        .try_init()
        .context("configuring boat plugin diagnostics")?;

    let api_key = env("BOAT_API_KEY").context("BOAT_API_KEY is not set")?;
    let mut config = BoatConfig::new(api_key).org(env("BOAT_ORG"));
    if let Some(url) = env("BOAT_API_URL") {
        config = config.api_url(url);
    }
    tracing::info!(provider_kind = "boat", "boat plugin starting");
    let provider = BoatProvider::new(config).context("configuring the Boat client")?;
    serve_stdio(Arc::new(provider))
        .await
        .context("serving the boat provider plugin")
}
