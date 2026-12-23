//! The caller's own Slack links (`/user/slack-link`): which Slack users act
//! as them, confirming the one-time link `@fabro link` handed out, and
//! removing them (`docs/plans/acp-user-credentials.md`, section 5).

use std::sync::Arc;

use axum::routing::post;
use chrono::Utc;
use fabro_api::types::{ConfirmSlackLinkRequest, SlackLink, SlackLinkListResponse};
use fabro_types::ActingUser;

use super::super::{
    ApiError, AppState, IntoResponse, Json, RequiredUser, Response, Router, State, StatusCode, get,
};
use crate::slack_links::{self, SlackLinkStore};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/user/slack-link",
            get(list_slack_links).delete(delete_slack_links),
        )
        .route("/user/slack-link/confirm", post(confirm_slack_link))
}

fn store(state: &AppState) -> SlackLinkStore {
    SlackLinkStore::new(state.db_pool.clone())
}

fn store_error(err: &sqlx::Error) -> ApiError {
    tracing::error!(error = %err, "Slack link store operation failed");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "slack link store operation failed",
    )
}

fn to_api(link: slack_links::SlackLink) -> SlackLink {
    SlackLink {
        team_id:         link.team_id,
        slack_user_id:   link.slack_user_id,
        slack_user_name: link.slack_user_name,
        linked_at:       link.linked_at,
    }
}

async fn list_slack_links(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    let links = store(&state)
        .links_of(&user.identity)
        .await
        .map_err(|err| store_error(&err))?;
    Ok(Json(SlackLinkListResponse {
        data: links.into_iter().map(to_api).collect(),
    })
    .into_response())
}

/// Link the Slack user a one-time link was made for to the caller.
async fn confirm_slack_link(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(request): Json<ConfirmSlackLinkRequest>,
) -> Result<Response, ApiError> {
    let acting = ActingUser::new(user.identity.clone(), user.login.clone());
    let linked = store(&state)
        .confirm(request.token.trim(), &acting, Utc::now())
        .await
        .map_err(|err| store_error(&err))?;
    let Some(link) = linked else {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "this link was used, has expired or is not one Fabro made. Write `@fabro link` in \
             Slack for a new one.",
            "slack_link_invalid",
        ));
    };
    tracing::info!(login = %user.login, "Linked a Slack user to a Fabro user");
    Ok(Json(to_api(link)).into_response())
}

async fn delete_slack_links(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    store(&state)
        .unlink_user(&user.identity)
        .await
        .map_err(|err| store_error(&err))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
