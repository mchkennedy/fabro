//! What the worker reads once, when it starts, to decide at each ACP start
//! whether the agent can start for the run's acting user: that user's stored
//! ACP credentials and the server's agent catalog, from the server's storage
//! as the vault is. A value added or removed while the worker runs takes
//! effect at the run's next start.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use fabro_acp::{AcpError, Launch, LaunchFor};
use fabro_acp_agent_store::{AcpAgentStore, UserAcpCredentialStore, UserCredentialValues};
use fabro_config::Storage;
use fabro_db::Database;
use fabro_types::settings::run::AcpAgentSettings;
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

impl AcpSnapshot {
    /// Whether the run's own ACP agent (`settings`) starts for
    /// `acting_user` outside a stage, as for the pull request text: the
    /// decision [`fabro_acp::acp_launch`] makes, over this snapshot.
    pub(super) fn launch(
        &self,
        settings: &AcpAgentSettings,
        acting_user: Option<&ActingUser>,
        dev_token_only: bool,
    ) -> Result<Launch, AcpError> {
        let agent = settings
            .catalog_id
            .as_deref()
            .and_then(|id| AcpAgentId::new(id).ok());
        let values = agent.as_ref().and_then(|id| self.credentials.get(id));
        fabro_acp::acp_launch(settings, LaunchFor {
            agent: agent.as_ref().and_then(|id| self.agents.get(id)),
            user: acting_user,
            values,
            dev_token_only,
        })
    }
}
