//! Who a run acts for: the one place that answers it
//! (`docs/plans/acp-user-credentials.md`, section 4).
//!
//! The acting user is who asked for the run's current start, so a resume by
//! someone else changes it. Each caller says what it knows: a signed-in
//! user, the parent run of a child run, or nothing. [`resolve_acting_user`]
//! turns that into the user, and the start request records it
//! ([`ActingUserChange::Set`]); a start no one asked for records
//! [`ActingUserChange::Unchanged`].

use fabro_store::platform_records::ActingUserChange;
use fabro_types::{ActingUser, Principal, RunId, UserPrincipal};
use tracing::warn;

use super::{AppState, run_records};

/// What the caller of a start knows about who asked for it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ActingUserInput<'a> {
    /// A signed-in user, through GitHub or the dev token.
    User(&'a UserPrincipal),
    /// A child run started by its parent's run tools: the parent's acting
    /// user at this moment.
    ParentRun(RunId),
    /// An agent, the engine, or a caller that names nobody.
    Nobody,
}

impl<'a> ActingUserInput<'a> {
    /// What a principal says on its own. A webhook or a Slack user names no
    /// Fabro user without a lookup their callers make (sections 5 and 6).
    pub(crate) fn from_principal(principal: &'a Principal) -> Self {
        match principal {
            Principal::User(user) => Self::User(user),
            Principal::Worker { run_id } => Self::ParentRun(*run_id),
            Principal::Webhook { .. }
            | Principal::Slack { .. }
            | Principal::Agent { .. }
            | Principal::System { .. } => Self::Nobody,
        }
    }
}

/// The user a start acts for.
pub(crate) async fn resolve_acting_user(
    state: &AppState,
    input: ActingUserInput<'_>,
) -> Option<ActingUser> {
    match input {
        ActingUserInput::User(user) => {
            Some(ActingUser::new(user.identity.clone(), user.login.clone()))
        }
        ActingUserInput::ParentRun(parent) => match run_records::projection(state, parent).await {
            Ok(Some(projection)) => projection.acting_user.clone(),
            Ok(None) => None,
            Err(err) => {
                warn!(
                    parent_run_id = %parent,
                    error = %err,
                    "Could not read the parent run's acting user; the child run acts for nobody"
                );
                None
            }
        },
        ActingUserInput::Nobody => None,
    }
}

/// The change a start request records for `principal`.
pub(crate) async fn start_change(state: &AppState, principal: &Principal) -> ActingUserChange {
    let user = resolve_acting_user(state, ActingUserInput::from_principal(principal)).await;
    ActingUserChange::Set { user }
}
