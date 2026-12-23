//! Each user's own ACP credentials (`/user/acp-credentials`), and an admin's
//! delete of someone else's (`/users/acp-credentials`).
//!
//! Every route here acts on the caller's own identity, except the admin's
//! delete, which deletes without reading. No response carries a value.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::routing::{delete, put};
use chrono::Utc;
use fabro_api::types::{
    SetUserAcpCredentialsRequest, UserAcpCredentialAgent, UserAcpCredentialListResponse,
    UserAcpCredentialSlot, UserIdentityRequest,
};
use fabro_types::{
    AcpAgentDefinition, AcpAgentId, AcpCredentialStatus, IdpIdentity, acp_availability,
};
use tracing::info;

use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get,
};
use crate::auth::permissions::{self, Permission};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/user/acp-credentials", get(list_user_acp_credentials))
        .route(
            "/user/acp-credentials/{id}",
            put(set_user_acp_credentials).delete(delete_user_acp_credentials),
        )
        .route(
            "/users/acp-credentials",
            delete(delete_user_acp_credentials_for_user),
        )
}

fn parse_agent_id(id: String) -> Result<AcpAgentId, ApiError> {
    AcpAgentId::new(id).map_err(|err| ApiError::bad_request(format!("invalid acp agent id: {err}")))
}

/// What `identity` sees for `agent`: its slots, which they set, and whether
/// the agent can start for them.
async fn credential_entry(
    state: &AppState,
    identity: &IdpIdentity,
    agent: &AcpAgentDefinition,
    values: Option<&BTreeMap<String, String>>,
    discarded: &BTreeSet<AcpAgentId>,
) -> Result<UserAcpCredentialAgent, ApiError> {
    let stored = state
        .stores
        .user_acp_credentials
        .slots(identity, &agent.id)
        .await?;
    let slots = agent
        .fields
        .credential_env
        .iter()
        .map(|name| {
            let found = stored.iter().find(|slot| &slot.env_name == name);
            UserAcpCredentialSlot {
                name:       name.clone(),
                set:        found.is_some(),
                updated_at: found.map(|slot| slot.updated_at),
            }
        })
        .collect();
    let dev_token_only = state.server_settings().server.auth.dev_token_only();
    let availability =
        acp_availability(Some(&agent.fields), Some(identity), values, dev_token_only);
    Ok(UserAcpCredentialAgent {
        agent_id: agent.id.to_string(),
        display_name: agent.fields.display_name.clone(),
        credentials: agent.fields.credentials,
        slots,
        status: AcpCredentialStatus::from(&availability),
        shared_value_discarded: discarded.contains(&agent.id),
    })
}

async fn list_user_acp_credentials(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    let values = state
        .stores
        .user_acp_credentials
        .values(&user.identity)
        .await?;
    let discarded = state
        .stores
        .user_acp_credentials
        .shared_value_discarded()
        .await?;
    let mut data = Vec::new();
    for agent in state.acp_agent_store().list() {
        data.push(
            credential_entry(
                &state,
                &user.identity,
                &agent,
                values.get(&agent.id),
                &discarded,
            )
            .await?,
        );
    }
    Ok((StatusCode::OK, Json(UserAcpCredentialListResponse { data })).into_response())
}

async fn set_user_acp_credentials(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<SetUserAcpCredentialsRequest>,
) -> Result<Response, ApiError> {
    let id = parse_agent_id(id)?;
    let agent = state
        .acp_agent_store()
        .get(&id)
        .ok_or_else(|| ApiError::not_found(format!("acp agent not found: {id}")))?;
    let values: BTreeMap<String, String> = body.values.into_iter().collect();
    for (name, value) in &values {
        if !agent.fields.credential_env.contains(name) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("{name} is not a credential slot of acp agent {id}"),
            ));
        }
        if value.trim().is_empty() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("the value for {name} is empty"),
            ));
        }
    }
    let store = &state.stores.user_acp_credentials;
    store.set(&user.identity, &id, &values, Utc::now()).await?;
    info!(
        acp_agent = %id,
        login = %user.login,
        keys = %values.keys().cloned().collect::<Vec<_>>().join(", "),
        "Stored a user's ACP credentials"
    );
    let all = store.values(&user.identity).await?;
    let discarded = store.shared_value_discarded().await?;
    let entry = credential_entry(&state, &user.identity, &agent, all.get(&id), &discarded).await?;
    Ok((StatusCode::OK, Json(entry)).into_response())
}

async fn delete_user_acp_credentials(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_agent_id(id)?;
    let deleted = state
        .stores
        .user_acp_credentials
        .delete_agent(&user.identity, &id)
        .await?;
    info!(acp_agent = %id, login = %user.login, deleted, "Deleted a user's ACP credentials");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_user_acp_credentials_for_user(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(body): Json<UserIdentityRequest>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    let identity = IdpIdentity::new(body.issuer, body.subject)
        .map_err(|err| ApiError::bad_request(format!("invalid identity: {err}")))?;
    let deleted = state
        .stores
        .user_acp_credentials
        .delete_all(&identity)
        .await?;
    info!(
        actor = %user.login,
        issuer = identity.issuer(),
        subject = identity.subject(),
        deleted,
        "An admin deleted a user's ACP credentials"
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}
