use fabro_api::types::{
    CreateProjectRequest as ApiCreateProjectRequest, GithubTriggerOutcome as ApiTriggerOutcome,
    PlanningProjectSettings as ApiPlanningProjectSettings,
    PlanningProviderKind as ApiPlanningProviderKind, Project as ApiProject,
    ProjectListResponse as ApiProjectListResponse, ProjectSettings as ApiProjectSettings,
    ReleaseProjectSettings as ApiReleaseProjectSettings,
    ReplaceProjectRequest as ApiReplaceProjectRequest,
};
use fabro_project::{
    PlanningProjectSettings, PlanningProviderKind, Project, ProjectDraft, ProjectReplace,
    ProjectSettings, ReleaseProjectSettings, TriggerOutcome,
};
use serde_json::json;

// Compile-time witnesses that the generated API types resolve to the
// `fabro-project` domain types via `with_replacement(...)`.
const _: fn(ApiProject) -> Project = |value| value;
const _: fn(ApiProjectSettings) -> ProjectSettings = |value| value;
const _: fn(ApiReleaseProjectSettings) -> ReleaseProjectSettings = |value| value;
const _: fn(ApiPlanningProjectSettings) -> PlanningProjectSettings = |value| value;
const _: fn(ApiPlanningProviderKind) -> PlanningProviderKind = |value| value;
const _: fn(ApiCreateProjectRequest) -> ProjectDraft = |value| value;
const _: fn(ApiReplaceProjectRequest) -> ProjectReplace = |value| value;
const _: fn(ApiTriggerOutcome) -> TriggerOutcome = |value| value;

fn settings_json() -> serde_json::Value {
    json!({
        "version": 1,
        "trigger_workflows": ["brief", "explore"],
        "github": {
            "comment_commands": true,
            "label_triggers": false,
            "max_active_triggered_runs": 3
        },
        "slack": {
            "channel_id": "C0123ABCD",
            "channel_name": "web-app",
            "allow_start": true,
            "notify": ["run.completed", "run.failed"]
        },
        "release": { "planning": { "provider": "fabro" } }
    })
}

#[test]
fn project_round_trips_public_json_shape() {
    let value = json!({
        "id": "web-app",
        "revision": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "name": "Web app",
        "repository": "acme/web-app",
        "default_branch": "main",
        "environment_id": "default",
        "settings": settings_json(),
        "created_by": {
            "kind": "system",
            "system_kind": "engine"
        },
        "created_at": "2026-12-15T10:00:00Z",
        "updated_at": "2026-12-15T10:00:00Z"
    });
    let api: ApiProject = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&api).unwrap(), value);

    let list = json!({ "data": [value] });
    let api: ApiProjectListResponse = serde_json::from_value(list.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), list);
}

#[test]
fn a_projects_run_as_user_round_trips_public_json_shape() {
    let value = json!({
        "id": "web-app",
        "revision": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "name": "Web app",
        "repository": "acme/web-app",
        "default_branch": "main",
        "environment_id": "default",
        "settings": settings_json(),
        "run_as": {
            "identity": { "issuer": "https://github.com", "subject": "1001" },
            "login": "alice"
        },
        "created_by": { "kind": "system", "system_kind": "engine" },
        "created_at": "2026-12-15T10:00:00Z",
        "updated_at": "2026-12-15T10:00:00Z"
    });
    let api: ApiProject = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        api.run_as.as_ref().map(|user| user.login.as_str()),
        Some("alice")
    );
    assert_eq!(serde_json::to_value(&api).unwrap(), value);
}

#[test]
fn create_and_replace_requests_round_trip_public_json_shape() {
    let create = json!({
        "repository": "acme/web-app",
        "default_branch": "main",
        "environment_id": "default"
    });
    let api: ApiCreateProjectRequest = serde_json::from_value(create.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), create);

    let replace = json!({
        "name": "Web app",
        "default_branch": "main",
        "environment_id": "default",
        "settings": settings_json()
    });
    let api: ApiReplaceProjectRequest = serde_json::from_value(replace.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), replace);
}

#[test]
fn trigger_outcome_round_trips_the_schema_values() {
    for value in ["received", "started", "ignored", "refused"] {
        let outcome: ApiTriggerOutcome = serde_json::from_value(json!(value)).unwrap();
        assert_eq!(serde_json::to_value(outcome).unwrap(), json!(value));
    }
}
