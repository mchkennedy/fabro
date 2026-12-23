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
use fabro_types::{ActingUser, IdpIdentity, Principal, RunId, UserPrincipal};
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

/// The issuer of a GitHub sign-in's identity; its subject is the numeric
/// GitHub user id.
const GITHUB_ISSUER: &str = "https://github.com";

/// The user a GitHub event acts for: the sender, when their numeric id is a
/// Fabro user's (a GitHub sign-in's identity is that id); else the project's
/// run-as user; else nobody.
pub(crate) async fn github_sender(
    state: &AppState,
    sender_id: Option<u64>,
    project_run_as: Option<&ActingUser>,
) -> Option<ActingUser> {
    if let Some(sender_id) = sender_id {
        if let Ok(identity) = IdpIdentity::new(GITHUB_ISSUER, sender_id.to_string()) {
            match state.stores.users.get(&identity).await {
                Ok(Some(user)) => return Some(ActingUser::new(user.identity, user.login)),
                Ok(None) => {}
                Err(err) => warn!(
                    error = %err,
                    "Could not look up a GitHub sender among Fabro users; using the project's run-as user"
                ),
            }
        }
    }
    project_run_as.cloned()
}

/// The user a release cut on its date acts for: whoever planned it, when a
/// user did. A release the cadence planned acts for nobody.
pub(crate) fn release_planner(created_by: &Principal) -> Option<ActingUser> {
    match created_by {
        Principal::User(user) => Some(ActingUser::new(user.identity.clone(), user.login.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use fabro_types::{AuthMethod, SystemActorKind};

    use super::*;

    #[test]
    fn a_release_acts_for_the_user_who_planned_it_and_for_nobody_when_the_cadence_did() {
        let alice = UserPrincipal {
            identity:    IdpIdentity::new(GITHUB_ISSUER, "1001").unwrap(),
            login:       "alice".to_string(),
            auth_method: AuthMethod::Github,
            avatar_url:  None,
        };
        assert_eq!(
            release_planner(&Principal::User(alice.clone())),
            Some(ActingUser::new(alice.identity, "alice"))
        );
        assert_eq!(
            release_planner(&Principal::System {
                system_kind: SystemActorKind::Engine,
            }),
            None
        );
    }
}
