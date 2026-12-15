//! Demo integration configuration: saves are acknowledged but never stored,
//! and a project's integration status is fixed.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fabro_api::types::{SlackAppManifest, UpdateSlackIntegrationRequest};
use fabro_slack::manifest as slack_manifest;
use serde_json::json;

use super::projects;
use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::server::AppState;

pub(crate) async fn update_slack_integration(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Json(request): Json<UpdateSlackIntegrationRequest>,
) -> Response {
    let mut metadata = serde_json::Map::new();
    if let Some(channel) = request.default_channel_id {
        metadata.insert("default_channel".to_string(), json!(channel));
    }
    let (status, connection) = if request.enabled {
        (
            "connected",
            json!({
                "kind": "socket_mode",
                "status": "connected",
                "last_connected_at": "2026-05-20T15:42:10Z",
                "last_error": null
            }),
        )
    } else {
        ("disabled", serde_json::Value::Null)
    };
    Json(json!({
        "provider": "slack",
        "enabled": request.enabled,
        "configured": request.enabled,
        "status": status,
        "missing_credentials": [],
        "connection": connection,
        "metadata": metadata,
    }))
    .into_response()
}

pub(crate) async fn list_slack_channels(_auth: RequiredUser) -> Response {
    Json(json!({
        "data": [
            { "id": "C0DEMO0001", "name": "fabro-demo", "is_private": false },
            { "id": "C0DEMO0002", "name": "web-app", "is_private": false },
            { "id": "G0DEMO0003", "name": "platform-oncall", "is_private": true }
        ]
    }))
    .into_response()
}

pub(crate) async fn get_slack_app_manifest(_auth: RequiredUser) -> Response {
    let manifest = slack_manifest::app_manifest("Fabro");
    let create_url = slack_manifest::create_app_url(&manifest);
    let manifest = match manifest {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    Json(SlackAppManifest {
        manifest,
        create_url,
    })
    .into_response()
}

pub(crate) async fn test_project_slack_channel(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = projects::find(&id)?;
    let Some(channel) = project.settings.slack.channel_id else {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the project has no Slack channel",
            "no_project_channel",
        ));
    };
    Ok(Json(json!({
        "channel_id": channel,
        "message_ts": "1765000000.000100"
    }))
    .into_response())
}

/// A demo project's integration panels: GitHub delivers by webhook with
/// every permission and event, Slack is connected, and the channel is
/// reachable when the project names one.
pub(crate) async fn get_project_integrations(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = projects::find(&id)?;
    let channel_id = project.settings.slack.channel_id;
    let reachable = channel_id.is_some();
    Ok(Json(json!({
        "github": {
            "configured": true,
            "repository_access": true,
            "install_url": null,
            "missing_permissions": [],
            "delivery_mode": "webhook",
            "webhook_url": "https://fabro.example.com/api/v1/webhooks/github",
            "subscribed_events": ["issue_comment", "issues", "push"],
            "missing_events": [],
            "app_settings_url": "https://github.com/organizations/acme/settings/apps/fabro",
            "last_delivery": {
                "at": "2026-12-15T09:30:00Z",
                "event": "issue_comment",
                "outcome": "started",
                "detail": "Started a brief"
            }
        },
        "slack": {
            "status": "configured",
            "team": "Acme",
            "channel_id": channel_id,
            "channel_name": reachable.then_some("eng-fabro"),
            "channel_reachable": reachable.then_some(true)
        },
        "mcp": {
            "server_url": "https://fabro.example.com"
        }
    }))
    .into_response())
}
