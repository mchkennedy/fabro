//! The users of the server (`/users`) and who is an admin. Admin only.

use std::sync::Arc;

use axum::routing::put;
use fabro_api::types::{AdminSource, ServerUser, ServerUserListResponse, SetUserAdminRequest};
use fabro_store::{SetAdminOutcome, UserRecord};
use fabro_types::IdpIdentity;
use fabro_types::settings::server::ServerAuthSettings;
use tracing::info;

use super::super::{
    ApiError, AppState, IntoResponse, Json, RequiredUser, Response, Router, State, StatusCode, get,
};
use crate::auth::permissions::{self, Permission};
use crate::error::Error;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/users", get(list_users))
        .route("/users/admin", put(set_user_admin))
}

fn server_user(record: UserRecord, auth: &ServerAuthSettings) -> ServerUser {
    let named = record.identity.issuer() == "https://github.com"
        && auth.admins.iter().any(|login| login == &record.login);
    let admin_source = if named {
        AdminSource::Settings
    } else if record.is_admin {
        AdminSource::Row
    } else {
        AdminSource::None
    };
    ServerUser {
        issuer: record.identity.issuer().to_string(),
        subject: record.identity.subject().to_string(),
        login: record.login,
        is_admin: !matches!(admin_source, AdminSource::None),
        admin_source,
        first_seen_at: record.first_seen_at,
    }
}

async fn list_users(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    let auth = state.server_settings().server.auth.clone();
    let data = state
        .stores
        .users
        .list()
        .await
        .map_err(|err| ApiError::from(Error::from(err)))?
        .into_iter()
        .map(|record| server_user(record, &auth))
        .collect();
    Ok((StatusCode::OK, Json(ServerUserListResponse { data })).into_response())
}

async fn set_user_admin(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetUserAdminRequest>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    let identity = IdpIdentity::new(body.issuer, body.subject)
        .map_err(|err| ApiError::bad_request(format!("invalid identity: {err}")))?;
    let auth = state.server_settings().server.auth.clone();
    let outcome = state
        .stores
        .users
        .set_admin(&identity, body.admin, !auth.admins.is_empty())
        .await
        .map_err(|err| ApiError::from(Error::from(err)))?;
    match outcome {
        SetAdminOutcome::Updated => {}
        SetAdminOutcome::NotFound => return Err(ApiError::not_found("No user has that identity.")),
        SetAdminOutcome::LastAdmin => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "This is the last admin. Grant admin to someone else first, or name an admin in \
                 `[server.auth] admins`.",
            ));
        }
    }
    let record = state
        .stores
        .users
        .get(&identity)
        .await
        .map_err(|err| ApiError::from(Error::from(err)))?
        .ok_or_else(|| ApiError::not_found("No user has that identity."))?;
    info!(
        actor = %user.login,
        login = %record.login,
        admin = body.admin,
        "Changed a user's admin row"
    );
    Ok((StatusCode::OK, Json(server_user(record, &auth))).into_response())
}
