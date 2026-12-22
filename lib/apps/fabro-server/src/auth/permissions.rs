//! Who may do what on this server: the one place that answers it.
//!
//! One permission today, [`Permission::ServerConfigure`]: changing what an
//! ACP agent is or what surrounds it (the agents, the default agent for
//! runs, environments, the MCP server catalog and server secrets). It is
//! held by an admin, and an admin is a user for whom any of these holds:
//!
//! - they signed in with the dev token, and `dev-token` is an enabled sign-in
//!   method (`docs/internal/user-flags-plan.md`, rule 1);
//! - their login is in `[server.auth] admins`;
//! - their `users` row has `is_admin` (the first GitHub user to sign in while
//!   nothing else names an admin gets it, `UserStore::record_sign_in`).
//!
//! Nothing that is not a user holds a permission.

use chrono::Utc;
use fabro_store::UserRecord;
use fabro_types::settings::server::{ServerAuthMethod, ServerAuthSettings};
use fabro_types::{AuthMethod, Principal, UserPrincipal};
use tracing::warn;

use crate::error::{ApiError, Error};
use crate::server::AppState;

/// What a principal may be allowed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Permission {
    /// Change the agents, the default agent for runs, environments, the MCP
    /// server catalog or server secrets.
    ServerConfigure,
}

/// Whether `user` is an admin by the sign-in method or the settings alone,
/// without reading the `users` table.
fn admin_without_row(user: &UserPrincipal, auth: &ServerAuthSettings) -> bool {
    (user.auth_method == AuthMethod::DevToken && auth.methods.contains(&ServerAuthMethod::DevToken))
        || (user.auth_method == AuthMethod::Github
            && auth.admins.iter().any(|login| login == &user.login))
}

/// Whether `user` is an admin of the server.
pub(crate) async fn is_admin(state: &AppState, user: &UserPrincipal) -> Result<bool, ApiError> {
    if admin_without_row(user, &state.server_settings().server.auth) {
        return Ok(true);
    }
    if user.auth_method == AuthMethod::DevToken {
        return Ok(false);
    }
    let row = state
        .stores
        .users
        .get(&user.identity)
        .await
        .map_err(|err| ApiError::from(Error::from(err)))?;
    Ok(row.is_some_and(|row| row.is_admin))
}

/// Whether `principal` holds `permission`.
pub(crate) async fn permits(
    state: &AppState,
    principal: &Principal,
    permission: Permission,
) -> Result<bool, ApiError> {
    let Principal::User(user) = principal else {
        return Ok(false);
    };
    match permission {
        Permission::ServerConfigure => is_admin(state, user).await,
    }
}

/// Refuse with 403 unless `user` holds `permission`.
pub(crate) async fn require(
    state: &AppState,
    user: &UserPrincipal,
    permission: Permission,
) -> Result<(), ApiError> {
    if permits(state, &Principal::User(user.clone()), permission).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden_with_code(
            "Only an admin of this server may change this.",
            "admin_required",
        ))
    }
}

/// Record that `user` signed in: write their `users` row the first time,
/// and make them the first admin when they may be. A failure is logged and
/// does not stop the sign-in; the row is written at the next one.
pub(crate) async fn record_sign_in(state: &AppState, user: &UserPrincipal) -> Option<UserRecord> {
    let auth = &state.server_settings().server.auth;
    let may_become_first_admin = user.auth_method == AuthMethod::Github && auth.admins.is_empty();
    match state
        .stores
        .users
        .record_sign_in(
            &user.identity,
            &user.login,
            Utc::now(),
            may_become_first_admin,
        )
        .await
    {
        Ok(record) => Some(record),
        Err(err) => {
            warn!(error = %err, login = %user.login, "Failed to record the user's sign-in");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use fabro_types::settings::server::{ServerAuthMethod, ServerAuthSettings};
    use fabro_types::{AuthMethod, IdpIdentity, UserPrincipal};

    use super::admin_without_row;

    fn user(login: &str, method: AuthMethod) -> UserPrincipal {
        UserPrincipal {
            identity:    IdpIdentity::new("https://github.com", "7").unwrap(),
            login:       login.to_string(),
            auth_method: method,
            avatar_url:  None,
        }
    }

    #[test]
    fn the_dev_token_is_admin_only_while_it_is_enabled() {
        let mut auth = ServerAuthSettings {
            methods: vec![ServerAuthMethod::DevToken, ServerAuthMethod::Github],
            ..ServerAuthSettings::default()
        };
        assert!(admin_without_row(&user("dev", AuthMethod::DevToken), &auth));
        auth.methods = vec![ServerAuthMethod::Github];
        assert!(!admin_without_row(
            &user("dev", AuthMethod::DevToken),
            &auth
        ));
    }

    #[test]
    fn a_login_named_in_admins_is_admin_without_a_row() {
        let auth = ServerAuthSettings {
            methods: vec![ServerAuthMethod::Github],
            admins: vec!["alice".into()],
            ..ServerAuthSettings::default()
        };
        assert!(admin_without_row(&user("alice", AuthMethod::Github), &auth));
        assert!(!admin_without_row(&user("bob", AuthMethod::Github), &auth));
    }
}
