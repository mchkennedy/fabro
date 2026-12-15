//! Demo Slack configuration: saves are acknowledged but never stored.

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
