use std::sync::Arc;
use std::time::SystemTime;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use fabro_api::types::{
    SandboxProviderAccount, SandboxSize, SandboxSizeListResponse, SandboxSpend, SandboxStartLimits,
};
use fabro_types::{SandboxInfo, SandboxListResponse, SandboxProviderKind};
use lithos_llm::types::{Cost, CostSource};
use sandbox_driver_boat::client::{LONGEST_USAGE_WINDOW, Limits as BoatLimits, UsageByLabel};
use sandbox_driver_boat::sizes::SizeOffer;

use super::super::AppState;
use crate::error::ApiError;
use crate::principal_middleware::RequiredRunManagementActor;
use crate::sandbox_access::{self, SandboxLookupError};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/sandboxes", get(list_sandboxes))
        .route("/sandboxes/{id}", get(retrieve_sandbox))
        .route(
            "/sandbox-providers/{kind}/sizes",
            get(list_sandbox_provider_sizes),
        )
        .route(
            "/sandbox-providers/{kind}/account",
            get(retrieve_sandbox_provider_account),
        )
}

/// The state of the Boat account the server's key belongs to, and Boat's
/// own total for the sandboxes labelled with a Fabro run in the last 31
/// days, deleted ones included.
async fn retrieve_sandbox_provider_account(
    State(state): State<Arc<AppState>>,
    Path(kind): Path<String>,
    _auth: RequiredRunManagementActor,
) -> Result<Json<SandboxProviderAccount>, ApiError> {
    if kind != SandboxProviderKind::BOAT.as_str() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("The {kind} sandbox provider has no account."),
        ));
    }
    let access = state
        .provider_access()
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let Some(credentials) = access.boat else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Boat's account needs its API key: add BOAT_API_KEY in Settings > Sandboxes.",
        ));
    };
    let bad_gateway =
        |err: anyhow::Error| ApiError::new(StatusCode::BAD_GATEWAY, format!("{err:#}"));
    let client = credentials
        .client()
        .map_err(|err| bad_gateway(anyhow::Error::new(err).context("failed to connect to Boat")))?;
    let since = SystemTime::now() - LONGEST_USAGE_WINDOW;
    let (limits, usage) = tokio::try_join!(
        client.limits(),
        client.usage_by_label("petri.run", Some(since))
    )
    .map_err(|err| bad_gateway(err.into()))?;
    Ok(Json(boat_account(&limits, &usage)))
}

/// Boat's limits and per-run usage as the API's account view. The spend
/// counts only the groups with a run label: Boat puts unlabelled sandboxes,
/// and the ones whose labels it erased, in a group without a value.
fn boat_account(limits: &BoatLimits, usage: &UsageByLabel) -> SandboxProviderAccount {
    let (billed_seconds, dollars) = usage
        .groups
        .iter()
        .filter(|group| group.value.is_some())
        .fold((0_u64, 0.0_f64), |(seconds, dollars), group| {
            (
                seconds.saturating_add(group.seconds),
                dollars + group.dollars,
            )
        });
    SandboxProviderAccount {
        can_start:             limits.can_start,
        start_blocked_reason:  limits.start_blocked_reason.clone(),
        plan:                  limits.sandbox_plan_key.clone(),
        active:                limits.active_sandboxes,
        max_active:            limits.max_active_sandboxes,
        plan_hours_remaining:  limits
            .plan_included
            .as_ref()
            .and_then(|plan| plan.vm_hours_remaining),
        wallet_usd_micros:     limits
            .wallet
            .as_ref()
            .and_then(|wallet| wallet.balance_dollars)
            .map(usd_micros),
        start_limits:          limits
            .start_limits
            .as_ref()
            .map(|start| SandboxStartLimits {
                per_minute: start.per_minute,
                per_hour:   start.per_hour,
                per_day:    start.per_day,
            }),
        next_start_usd_micros: limits.next_start_dollars.map(usd_micros),
        spend_31d:             SandboxSpend {
            billed_seconds,
            cost: Cost {
                usd_micros: usd_micros(dollars),
                source:     CostSource::Provider,
            },
        },
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a dollar amount in micros is far inside u64, and negatives clamp to zero"
)]
fn usd_micros(dollars: f64) -> u64 {
    (dollars.max(0.0) * 1_000_000.0).round() as u64
}

/// The named sizes of a provider. Only Boat has them; it answers from the
/// account's `/limits`, with each size's price and whether it may start.
async fn list_sandbox_provider_sizes(
    State(state): State<Arc<AppState>>,
    Path(kind): Path<String>,
    _auth: RequiredRunManagementActor,
) -> Result<Json<SandboxSizeListResponse>, ApiError> {
    if kind != SandboxProviderKind::BOAT.as_str() {
        return Ok(Json(SandboxSizeListResponse { data: Vec::new() }));
    }
    let access = state
        .provider_access()
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let Some(credentials) = access.boat else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Boat's sizes need its API key: add BOAT_API_KEY in Settings > Sandboxes.",
        ));
    };
    let offers = sandbox_access::boat_size_offers(&credentials)
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, format!("{err:#}")))?;
    Ok(Json(SandboxSizeListResponse {
        data: offers.into_iter().map(api_size).collect(),
    }))
}

/// The API's provider-neutral view of a Boat size offer.
fn api_size(offer: SizeOffer) -> SandboxSize {
    SandboxSize {
        name:              offer.name,
        label:             offer.label,
        cpu:               offer.cpu,
        memory_gb:         offer.memory_gb,
        disk_gb:           offer.disk_gb,
        hourly_usd_micros: offer.hourly_usd_micros,
        available:         offer.available,
        reason:            offer.reason,
    }
}

async fn list_sandboxes(
    State(state): State<Arc<AppState>>,
    _auth: RequiredRunManagementActor,
) -> Json<SandboxListResponse> {
    Json(state.sandbox_inventory().list_managed().await)
}

async fn retrieve_sandbox(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    _auth: RequiredRunManagementActor,
) -> Result<Json<SandboxInfo>, ApiError> {
    state
        .sandbox_inventory()
        .get_managed_by_native_id(&id)
        .await
        .map(Json)
        .map_err(sandbox_lookup_error)
}

fn sandbox_lookup_error(err: SandboxLookupError) -> ApiError {
    match err {
        SandboxLookupError::NotFound { id } => ApiError::new(
            StatusCode::NOT_FOUND,
            format!("No provider found a Fabro-managed sandbox with id '{id}'."),
        ),
        SandboxLookupError::Conflict { id, providers } => ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "More than one provider matched sandbox id '{id}': {}.",
                provider_list(&providers)
            ),
        ),
        SandboxLookupError::ProviderUnavailable {
            id,
            provider_errors,
        } => ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!(
                "Provider lookup for sandbox id '{id}' failed before a definitive result could be determined: {}.",
                provider_errors
                    .iter()
                    .map(|error| format!("{}: {}", error.provider, error.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        ),
    }
}

fn provider_list(providers: &[SandboxProviderKind]) -> String {
    providers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use fabro_types::SandboxProviderKind;
    use fabro_types::settings::server::{
        SandboxPluginSettings, ServerSandboxProviderSettings, ServerSandboxProvidersSettings,
    };
    use sandbox_driver::SandboxProvider;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::sandbox_access::test_support::{petri_scripted_sandbox, scripted_provider};
    use crate::sandbox_access::{ProviderAccess, SandboxInventory};
    use crate::test_support::{TestAppStateBuilder, build_test_router};

    fn app_with_inventory(inventory: SandboxInventory) -> axum::Router {
        let state = TestAppStateBuilder::new()
            .sandbox_inventory(inventory)
            .build();
        build_test_router(state)
    }

    /// A provider of `kind` holding the sandboxes Petri created for a run,
    /// `ids`.
    fn provider(kind: &SandboxProviderKind, ids: &[&str]) -> Arc<dyn SandboxProvider> {
        scripted_provider(
            kind.as_str(),
            ids.iter()
                .map(|id| petri_scripted_sandbox(id, "01HY0000000000000000000000"))
                .collect(),
        )
    }

    /// A plugin kind whose executable does not exist, so every lookup fails
    /// to connect.
    fn with_unreachable_plugin(inventory: SandboxInventory, name: &str) -> SandboxInventory {
        let kind = SandboxProviderKind::try_new(name).expect("valid kind");
        let mut providers = ServerSandboxProvidersSettings::default();
        providers
            .entries
            .insert(kind.clone(), ServerSandboxProviderSettings {
                enabled: true,
                plugin:  Some(SandboxPluginSettings {
                    path: Some(format!("/nonexistent/sandbox-driver-{name}")),
                    dev: true,
                    ..SandboxPluginSettings::default()
                }),
            });
        inventory.with_lazy(kind, ProviderAccess {
            providers,
            daytona: None,
            boat: None,
            storage_root: None,
        })
    }

    fn req_get(uri: &str) -> Request<Body> {
        Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .expect("sandbox inventory GET request should build")
    }

    async fn body_json(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body should fit in memory");
        serde_json::from_slice(&bytes).expect("response body should be valid JSON")
    }

    #[tokio::test]
    async fn list_returns_provider_backed_data_without_run_projection_state() {
        let app = app_with_inventory(SandboxInventory::empty().with_connected(
            SandboxProviderKind::DOCKER,
            provider(&SandboxProviderKind::DOCKER, &["docker-native-id"]),
        ));

        let response = app.oneshot(req_get("/api/v1/sandboxes")).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["data"][0]["status"]["id"], "docker-native-id");
        assert_eq!(body["data"][0]["provider"], "docker");
        assert_eq!(body["data"][0]["status"]["state"], "running");
        assert_eq!(body["meta"]["provider_errors"], json!([]));
    }

    #[tokio::test]
    async fn retrieve_searches_all_configured_providers() {
        let app = app_with_inventory(
            SandboxInventory::empty()
                .with_connected(
                    SandboxProviderKind::DOCKER,
                    provider(&SandboxProviderKind::DOCKER, &[]),
                )
                .with_connected(
                    SandboxProviderKind::DAYTONA,
                    provider(&SandboxProviderKind::DAYTONA, &["native-id"]),
                ),
        );

        let response = app
            .oneshot(req_get("/api/v1/sandboxes/native-id"))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["status"]["id"], "native-id");
        assert_eq!(body["provider"], "daytona");
    }

    #[tokio::test]
    async fn no_matching_sandbox_returns_404() {
        let app = app_with_inventory(
            SandboxInventory::empty()
                .with_connected(
                    SandboxProviderKind::DOCKER,
                    provider(&SandboxProviderKind::DOCKER, &[]),
                )
                .with_connected(
                    SandboxProviderKind::DAYTONA,
                    provider(&SandboxProviderKind::DAYTONA, &[]),
                ),
        );

        let response = app
            .oneshot(req_get("/api/v1/sandboxes/missing"))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn duplicate_native_ids_return_409() {
        let app = app_with_inventory(
            SandboxInventory::empty()
                .with_connected(
                    SandboxProviderKind::DOCKER,
                    provider(&SandboxProviderKind::DOCKER, &["same-id"]),
                )
                .with_connected(
                    SandboxProviderKind::DAYTONA,
                    provider(&SandboxProviderKind::DAYTONA, &["same-id"]),
                ),
        );

        let response = app
            .oneshot(req_get("/api/v1/sandboxes/same-id"))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = body_json(response).await;
        assert!(
            body["errors"][0]["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("More than one provider matched")
        );
    }

    #[tokio::test]
    async fn provider_lookup_uncertainty_returns_502() {
        let app = app_with_inventory(with_unreachable_plugin(
            SandboxInventory::empty().with_connected(
                SandboxProviderKind::DOCKER,
                provider(&SandboxProviderKind::DOCKER, &[]),
            ),
            "e2b",
        ));

        let response = app
            .oneshot(req_get("/api/v1/sandboxes/maybe-missing"))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = body_json(response).await;
        assert!(
            body["errors"][0]["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("e2b: Failed to connect to the e2b provider")
        );
    }
}
