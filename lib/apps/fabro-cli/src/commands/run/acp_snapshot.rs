//! What the worker reads once, when it starts, to decide at each ACP start
//! whether the agent can start for the run's acting user: that user's stored
//! ACP credentials and the server's agent catalog, from the server's storage
//! as the vault is. A value added or removed while the worker runs takes
//! effect at the run's next start.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use fabro_acp_agent_store::{AcpAgentStore, UserAcpCredentialStore, UserCredentialValues};
use fabro_config::Storage;
use fabro_db::Database;
use fabro_types::{AcpAgentFields, AcpAgentId, ActingUser};

/// The acting user's credentials and the agent catalog, as they were when
/// the worker started.
pub(super) struct AcpSnapshot {
    pub(super) credentials: UserCredentialValues,
    pub(super) agents:      HashMap<AcpAgentId, AcpAgentFields>,
}

/// Read the snapshot from the server storage at `storage_dir`. A run that
/// acts for nobody gets no credentials.
pub(super) async fn load(
    storage_dir: &Path,
    acting_user: Option<&ActingUser>,
) -> Result<AcpSnapshot> {
    let storage = Storage::new(storage_dir);
    let database = Database::connect(storage.sqlite_path())
        .await
        .with_context(|| format!("opening {}", storage.sqlite_path().display()))?;
    let agents = AcpAgentStore::load(database.clone_pool())
        .await
        .context("reading the ACP agent catalog")?
        .list()
        .into_iter()
        .map(|definition| (definition.id, definition.fields))
        .collect();
    let credentials = match acting_user {
        Some(user) => UserAcpCredentialStore::new(database.clone_pool())
            .values(&user.identity)
            .await
            .context("reading the acting user's ACP credentials")?,
        None => UserCredentialValues::new(),
    };
    Ok(AcpSnapshot {
        credentials,
        agents,
    })
}
