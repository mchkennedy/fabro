//! Slack's runtime configuration: save its settings and tokens and restart
//! the service, list the bot's channels, give the app manifest, and post a
//! test message to a project's channel.

use std::sync::Arc;

use axum::routing::put;
use chrono::Utc;
use fabro_api::types::{
    SlackAppManifest, SlackChannel, SlackChannelListResponse, SlackTestMessageResult,
    UpdateSlackIntegrationRequest,
};
use fabro_slack::client::SlackApiError;
use fabro_slack::{connection as slack_connection, manifest as slack_manifest};
use fabro_static::EnvVars;
use fabro_vault::SecretType;
use serde_json::json;

use super::super::slack_supervisor::SlackSupervisor;
use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get, post,
};
use super::projects::load_project;
use super::system::slack_integration_status;
use crate::integration_settings::SlackRuntimeSettings;

/// The name the manifest gives the app.
const APP_NAME: &str = "Fabro";

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/system/integrations/slack", put(update_slack_integration))
        .route(
            "/system/integrations/slack/channels",
            get(list_slack_channels),
        )
        .route(
            "/system/integrations/slack/manifest",
            get(get_slack_app_manifest),
        )
        .route(
            "/projects/{id}/integrations/slack/test",
            post(test_project_slack_channel),
        )
}

async fn update_slack_integration(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(body): Json<UpdateSlackIntegrationRequest>,
) -> Result<Response, ApiError> {
    let default_channel_id = body
        .default_channel_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    if let Some(channel) = &default_channel_id {
        if !fabro_project::is_slack_channel_id(channel) {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                format!("{channel:?} is not a Slack channel id, such as C0123ABCD"),
                "invalid_channel",
            ));
        }
    }
    let bot_token = non_empty(body.bot_token);
    let app_token = non_empty(body.app_token);

    if let Some(token) = &bot_token {
        if let Err(err) = state.slack_client(token.clone()).auth_test().await {
            return Err(ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Slack refused the bot token: {}", slack_reason(&err)),
                "invalid_bot_token",
            ));
        }
    }
    if let Some(token) = &app_token {
        let http = state
            .http_client()
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
        if let Err(err) =
            slack_connection::open_socket_url(&http, &state.slack_api_base(), token).await
        {
            return Err(ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Slack refused the app-level token: {err}"),
                "invalid_app_token",
            ));
        }
    }
    if body.enabled {
        let bot_set = bot_token.is_some() || stored(&state, EnvVars::FABRO_SLACK_BOT_TOKEN).await?;
        let app_set = app_token.is_some() || stored(&state, EnvVars::FABRO_SLACK_APP_TOKEN).await?;
        if !bot_set || !app_set {
            return Err(ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Slack needs both a bot token and an app-level token",
                "missing_credentials",
            ));
        }
    }

    for (name, token) in [
        (EnvVars::FABRO_SLACK_BOT_TOKEN, &bot_token),
        (EnvVars::FABRO_SLACK_APP_TOKEN, &app_token),
    ] {
        if let Some(token) = token {
            state
                .stores
                .vault
                .set(name, token, SecretType::Token, Some("Slack"))
                .await
                .map_err(|err| {
                    tracing::error!(error = %err, "Saving a Slack token failed");
                    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "saving the token failed")
                })?;
        }
    }
    let settings = SlackRuntimeSettings {
        enabled: body.enabled,
        default_channel_id,
    };
    state
        .integration_settings_store()
        .put_slack(&settings, Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "Saving Slack settings failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "saving Slack settings failed",
            )
        })?;
    if let Err(err) = SlackSupervisor::apply(&state, &settings).await {
        tracing::error!(error = %err, "Restarting Slack failed");
    }

    let vault = state.stores.vault.snapshot().await.map_err(|err| {
        tracing::error!(error = %err, "Loading integration secrets failed");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "secret store operation failed",
        )
    })?;
    let status = slack_integration_status(&state, &vault, &settings);
    Ok(Json(status).into_response())
}

async fn list_slack_channels(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    let Some(bot_token) = state
        .vault_secret(EnvVars::FABRO_SLACK_BOT_TOKEN)
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
        .filter(|token| !token.trim().is_empty())
    else {
        return Err(not_configured("No Slack bot token is configured"));
    };
    let channels = state
        .slack_client(bot_token)
        .member_channels()
        .await
        .map_err(|err| slack_error(&err))?;
    Ok(Json(SlackChannelListResponse {
        data: channels
            .into_iter()
            .map(|channel| SlackChannel {
                id:         channel.id,
                name:       channel.name,
                is_private: channel.is_private,
            })
            .collect(),
    })
    .into_response())
}

async fn get_slack_app_manifest(_auth: RequiredUser) -> Response {
    Json(app_manifest_response()).into_response()
}

pub(in crate::server) fn app_manifest_response() -> SlackAppManifest {
    let manifest = slack_manifest::app_manifest(APP_NAME);
    let create_url = slack_manifest::create_app_url(&manifest);
    let manifest = match manifest {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    SlackAppManifest {
        manifest,
        create_url,
    }
}

async fn test_project_slack_channel(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let Some(channel) = project.settings.slack.channel_id.clone() else {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the project has no Slack channel",
            "no_project_channel",
        ));
    };
    let Some(service) = state.slack_service() else {
        return Err(not_configured("Slack is not running"));
    };
    let blocks = [json!({
        "type": "section",
        "text": {
            "type": "mrkdwn",
            "text": format!(
                "Fabro can post here. Runs of *{}* will notify this channel.",
                project.name
            ),
        },
    })];
    match service.client.post_message(&channel, &blocks, None).await {
        Ok(posted) => Ok(Json(SlackTestMessageResult {
            channel_id: posted.channel_id,
            message_ts: posted.ts,
        })
        .into_response()),
        Err(SlackApiError::Api(reason)) if reason == "not_in_channel" => Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the Fabro bot is not a member of the channel; invite it with /invite @Fabro",
            "not_in_channel",
        )),
        Err(err) => Err(slack_error(&err)),
    }
}

async fn stored(state: &AppState, name: &str) -> Result<bool, ApiError> {
    let value = state
        .vault_secret(name)
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    Ok(value.is_some_and(|value| !value.trim().is_empty()))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn slack_reason(err: &SlackApiError) -> String {
    match err {
        SlackApiError::Api(reason) => reason.clone(),
        SlackApiError::Http(_) => "Slack could not be reached".to_string(),
    }
}

fn not_configured(detail: &str) -> ApiError {
    ApiError::with_code(StatusCode::CONFLICT, detail, "slack_not_configured")
}

fn slack_error(err: &SlackApiError) -> ApiError {
    ApiError::with_code(
        StatusCode::BAD_GATEWAY,
        format!("Slack refused the call: {}", slack_reason(err)),
        "slack_error",
    )
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use fabro_types::Principal;
    use httpmock::Method::{GET, POST};
    use httpmock::MockServer;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::test_support::{TestAppStateBuilder, build_test_router};

    const BOT: &str = "xoxb-test-bot-token";
    const APP: &str = "xapp-test-app-token";

    struct Fixture {
        state:  Arc<AppState>,
        router: Router,
        slack:  MockServer,
        _dir:   tempfile::TempDir,
    }

    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let state = TestAppStateBuilder::new()
            .active_config_path(dir.path().join("settings.toml"))
            .vault_path(dir.path().join("secrets.json"))
            .build();
        let slack = MockServer::start_async().await;
        state.set_test_slack_api_base(slack.base_url());
        let router = build_test_router(Arc::clone(&state));
        Fixture {
            state,
            router,
            slack,
            _dir: dir,
        }
    }

    impl Fixture {
        async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
            let mut builder = Request::builder()
                .method(method)
                .uri(format!("/api/v1{path}"));
            let body = match body {
                Some(body) => {
                    builder = builder.header("content-type", "application/json");
                    Body::from(body.to_string())
                }
                None => Body::empty(),
            };
            let response = self
                .router
                .clone()
                .oneshot(builder.body(body).unwrap())
                .await
                .unwrap();
            let status = response.status().as_u16();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(
                !text.contains(BOT) && !text.contains(APP),
                "a response must never carry a Slack token: {text}"
            );
            (status, serde_json::from_str(&text).unwrap_or(Value::Null))
        }

        async fn accept_tokens(&self) {
            self.slack
                .mock_async(|when, then| {
                    when.method(POST).path("/auth.test");
                    then.status(200).json_body(json!({
                        "ok": true, "team_id": "T1", "team": "Acme", "user_id": "U1"
                    }));
                })
                .await;
            self.slack
                .mock_async(|when, then| {
                    when.method(POST).path("/apps.connections.open");
                    // A socket nobody listens on: the service keeps retrying.
                    then.status(200)
                        .json_body(json!({ "ok": true, "url": "ws://127.0.0.1:9/socket" }));
                })
                .await;
        }

        async fn vault(&self, name: &str) -> Option<String> {
            self.state.vault_secret(name).await.unwrap()
        }
    }

    fn code(body: &Value) -> &str {
        body["errors"][0]["code"].as_str().unwrap_or_default()
    }

    #[tokio::test]
    async fn saving_checks_new_tokens_stores_them_and_restarts_slack() {
        let fixture = fixture().await;
        fixture.accept_tokens().await;

        let (status, body) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({
                    "enabled": true,
                    "bot_token": BOT,
                    "app_token": APP,
                    "default_channel_id": "C0123ABCD"
                })),
            )
            .await;

        assert_eq!(status, 200, "{body}");
        assert_eq!(body["provider"], "slack");
        assert_eq!(body["enabled"], true);
        assert_eq!(body["metadata"]["default_channel"], "C0123ABCD");
        assert_eq!(
            fixture
                .vault(EnvVars::FABRO_SLACK_BOT_TOKEN)
                .await
                .as_deref(),
            Some(BOT)
        );
        assert_eq!(
            fixture
                .vault(EnvVars::FABRO_SLACK_APP_TOKEN)
                .await
                .as_deref(),
            Some(APP)
        );
        let service = fixture.state.slack_service().expect("Slack restarted");
        assert_eq!(service.default_channel.as_deref(), Some("C0123ABCD"));

        // The status endpoint reads the saved settings, not settings.toml.
        let (status, body) = fixture
            .send(Method::GET, "/system/integrations", None)
            .await;
        assert_eq!(status, 200);
        let slack = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|integration| integration["provider"] == "slack")
            .unwrap();
        assert_eq!(slack["enabled"], true);
        assert_eq!(slack["configured"], true);

        // Turning Slack off stops the service and keeps the tokens.
        let (status, body) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({ "enabled": false })),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["status"], "disabled");
        assert!(fixture.state.slack_service().is_none());
        assert!(
            fixture
                .vault(EnvVars::FABRO_SLACK_BOT_TOKEN)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_token_slack_refuses_is_not_stored() {
        let fixture = fixture().await;
        fixture
            .slack
            .mock_async(|when, then| {
                when.method(POST).path("/auth.test");
                then.status(200)
                    .json_body(json!({ "ok": false, "error": "invalid_auth" }));
            })
            .await;

        let (status, body) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({ "enabled": true, "bot_token": BOT, "app_token": APP })),
            )
            .await;

        assert_eq!(status, 422);
        assert_eq!(code(&body), "invalid_bot_token");
        assert!(
            fixture
                .vault(EnvVars::FABRO_SLACK_BOT_TOKEN)
                .await
                .is_none()
        );
        assert!(
            fixture
                .state
                .integration_settings_store()
                .slack()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn enabling_without_tokens_or_with_a_bad_channel_is_refused() {
        let fixture = fixture().await;

        let (status, body) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({ "enabled": true })),
            )
            .await;
        assert_eq!(status, 422);
        assert_eq!(code(&body), "missing_credentials");

        let (status, body) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({ "enabled": false, "default_channel_id": "#general" })),
            )
            .await;
        assert_eq!(status, 400);
        assert_eq!(code(&body), "invalid_channel");
    }

    #[tokio::test]
    async fn channels_are_listed_with_the_stored_bot_token() {
        let fixture = fixture().await;
        let (status, body) = fixture
            .send(Method::GET, "/system/integrations/slack/channels", None)
            .await;
        assert_eq!(status, 409);
        assert_eq!(code(&body), "slack_not_configured");

        fixture
            .state
            .stores
            .vault
            .set(EnvVars::FABRO_SLACK_BOT_TOKEN, BOT, SecretType::Token, None)
            .await
            .unwrap();
        fixture
            .slack
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/users.conversations")
                    .header("authorization", format!("Bearer {BOT}"));
                then.status(200).json_body(json!({
                    "ok": true,
                    "channels": [
                        { "id": "C2", "name": "web", "is_private": false },
                        { "id": "G1", "name": "ops", "is_private": true }
                    ],
                    "response_metadata": { "next_cursor": "" }
                }));
            })
            .await;

        let (status, body) = fixture
            .send(Method::GET, "/system/integrations/slack/channels", None)
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"][0]["name"], "ops");
        assert_eq!(body["data"][0]["is_private"], true);
        assert_eq!(body["data"][1]["id"], "C2");
    }

    #[tokio::test]
    async fn the_manifest_comes_with_a_create_link() {
        let fixture = fixture().await;
        let (status, body) = fixture
            .send(Method::GET, "/system/integrations/slack/manifest", None)
            .await;
        assert_eq!(status, 200);
        assert_eq!(body["manifest"]["settings"]["socket_mode_enabled"], true);
        assert!(
            body["create_url"]
                .as_str()
                .unwrap()
                .starts_with("https://api.slack.com/apps?new_app=1&manifest_yaml=")
        );
    }

    #[tokio::test]
    async fn the_project_test_message_reports_a_missing_membership() {
        let fixture = fixture().await;
        let mut settings = fabro_project::ProjectSettings::default();
        settings.slack.channel_id = Some("C0SHIP".to_string());
        fixture
            .state
            .project_store()
            .create(
                fabro_project::ProjectDraft {
                    id:             None,
                    name:           None,
                    repository:     "acme/app".to_string(),
                    default_branch: "main".to_string(),
                    environment_id: "default".to_string(),
                    settings:       Some(settings),
                },
                Principal::System {
                    system_kind: fabro_types::SystemActorKind::Engine,
                },
                Utc::now(),
            )
            .await
            .unwrap();

        // Slack is not running yet.
        let (status, body) = fixture
            .send(Method::POST, "/projects/app/integrations/slack/test", None)
            .await;
        assert_eq!(status, 409);
        assert_eq!(code(&body), "slack_not_configured");

        fixture.accept_tokens().await;
        let (status, _) = fixture
            .send(
                Method::PUT,
                "/system/integrations/slack",
                Some(json!({ "enabled": true, "bot_token": BOT, "app_token": APP })),
            )
            .await;
        assert_eq!(status, 200);

        let refused = fixture
            .slack
            .mock_async(|when, then| {
                when.method(POST).path("/chat.postMessage");
                then.status(200)
                    .json_body(json!({ "ok": false, "error": "not_in_channel" }));
            })
            .await;
        let (status, body) = fixture
            .send(Method::POST, "/projects/app/integrations/slack/test", None)
            .await;
        assert_eq!(status, 422);
        assert_eq!(code(&body), "not_in_channel");
        refused.delete_async().await;

        fixture
            .slack
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/chat.postMessage")
                    .json_body_includes(r#"{"channel":"C0SHIP"}"#);
                then.status(200)
                    .json_body(json!({ "ok": true, "channel": "C0SHIP", "ts": "1.2" }));
            })
            .await;
        let (status, body) = fixture
            .send(Method::POST, "/projects/app/integrations/slack/test", None)
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["message_ts"], "1.2");
    }
}
