//! [`fabro_acp::acp_launch`] over the server's stores: the server's ACP
//! callers outside a run's stages (Ask Fabro, the run title, pull request
//! text) ask here whether an agent starts for a user.
//!
//! It reads the live catalog and the user's stored values when asked, so a
//! credential a user adds is used by their next session or title.

use fabro_acp::{AcpError, Launch, LaunchFor};
use fabro_acp_agent_store::AcpAgentStoreError;
use fabro_types::settings::run::AcpAgentSettings;
use fabro_types::{AcpAgentId, ActingUser};

use super::AppState;

/// Why the server could not decide.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AcpLaunchError {
    /// The settings name a command nobody can start.
    #[error(transparent)]
    Agent(#[from] AcpError),
    /// The user's stored values could not be read.
    #[error("could not read the user's ACP credentials: {0}")]
    Store(#[from] AcpAgentStoreError),
}

/// Whether `settings`' agent starts for `user` on this server.
pub(crate) async fn for_user(
    state: &AppState,
    settings: &AcpAgentSettings,
    user: Option<&ActingUser>,
) -> Result<Launch, AcpLaunchError> {
    let catalog_id = settings
        .catalog_id
        .as_deref()
        .and_then(|id| AcpAgentId::new(id).ok());
    let agent = catalog_id
        .as_ref()
        .and_then(|id| state.acp_agent_store().get(id));
    let values = match (user, &catalog_id) {
        (Some(user), Some(id)) => state
            .stores
            .user_acp_credentials
            .values(&user.identity)
            .await?
            .remove(id),
        _ => None,
    };
    Ok(fabro_acp::acp_launch(settings, LaunchFor {
        agent: agent.as_ref().map(|definition| &definition.fields),
        user,
        values: values.as_ref(),
        dev_token_only: state.server_settings().server.auth.dev_token_only(),
    })?)
}
