use fabro_api::types::{
    AcpAgent as ApiAcpAgent, AcpAgentListResponse, AcpAgentOptionValue as ApiAcpAgentOptionValue,
    AcpAgentOptions as ApiAcpAgentOptions, AcpCredentialMode as ApiAcpCredentialMode,
    AcpCredentialStatus as ApiAcpCredentialStatus,
    CreateAcpAgentRequest as ApiCreateAcpAgentRequest, DetectAcpAgentOptionsRequest,
    ReplaceAcpAgentRequest as ApiReplaceAcpAgentRequest, RunAgentBackend as ApiRunAgentBackend,
    RunAgentDefault, UpdateRunAgentDefaultRequest,
};
use fabro_types::{
    AcpAgentDraft, AcpAgentOptionValue, AcpAgentOptions, AcpAgentReplace, AcpAgentView,
    AcpCredentialMode, AcpCredentialStatus, AgentBackend,
};
use serde_json::json;

// Compile-time witnesses that the generated API types resolve to the same
// types as the `fabro-types` domain types via `with_replacement(...)`. If
// progenitor stops reusing the domain type, these functions stop
// type-checking and the build fails.
//
// Read responses (`AcpAgent`) reuse the value-omitting `AcpAgentView`; write
// requests reuse the draft/replace types, which carry the environment.
const _: fn(ApiAcpAgent) -> AcpAgentView = |value| value;
const _: fn(ApiAcpAgentOptions) -> AcpAgentOptions = |value| value;
const _: fn(ApiAcpAgentOptionValue) -> AcpAgentOptionValue = |value| value;
const _: fn(ApiCreateAcpAgentRequest) -> AcpAgentDraft = |value| value;
const _: fn(ApiReplaceAcpAgentRequest) -> AcpAgentReplace = |value| value;
const _: fn(ApiRunAgentBackend) -> AgentBackend = |value| value;
const _: fn(ApiAcpCredentialMode) -> AcpCredentialMode = |value| value;
const _: fn(ApiAcpCredentialStatus) -> AcpCredentialStatus = |value| value;

const REVISION: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

// The response JSON below is the exact shape the spec's `AcpAgent` schema
// declares: every property required, the nullable ones present as `null`,
// and `env_keys` in place of the environment's values.
#[test]
fn acp_agent_response_round_trips_with_detected_options() {
    let value = json!({
        "id": "claude",
        "revision": REVISION,
        "display_name": "Claude",
        "description": "Claude Code through claude-agent-acp.",
        "command": ["claude-agent-acp"],
        "model": "opus",
        "reasoning_effort": "high",
        "read_only_mode": "plan",
        "env_keys": ["ANTHROPIC_BASE_URL"],
        "credential_env": ["ANTHROPIC_API_KEY"],
        "credentials": "per_user",
        "detected": {
            "detected_at": "2026-12-18T10:00:00Z",
            "environment_id": "default",
            "protocol_version": 1,
            "models": [
                { "value": "opus", "name": "Opus 5.5", "description": "Most capable", "group": "Claude" },
                { "value": "sonnet", "name": "Sonnet 5.5" }
            ],
            "current_model": "sonnet",
            "reasoning_efforts": [{ "value": "high", "name": "High" }],
            "current_reasoning_effort": null,
            "modes": [{ "value": "plan", "name": "Plan" }]
        }
    });

    let api: ApiAcpAgent = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), value);
}

#[test]
fn acp_agent_response_round_trips_nulls() {
    let value = json!({
        "id": "gemini",
        "revision": REVISION,
        "display_name": "Gemini",
        "description": null,
        "command": ["gemini", "--acp"],
        "model": null,
        "reasoning_effort": null,
        "read_only_mode": null,
        "env_keys": [],
        "credential_env": [],
        "credentials": "none",
        "detected": null
    });

    let api: ApiAcpAgent = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&api).unwrap(), value);

    let list = json!({ "data": [value], "meta": { "total": 1 } });
    let api: AcpAgentListResponse = serde_json::from_value(list.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), list);
}

#[test]
fn acp_agent_response_refuses_environment_values_and_bad_ids() {
    let with_env = json!({
        "id": "claude", "revision": REVISION, "display_name": "Claude", "description": null,
        "command": ["agent"], "model": null, "reasoning_effort": null, "read_only_mode": null,
        "env_keys": [], "credential_env": [], "credentials": "per_user", "detected": null, "env": { "KEY": "secret" }
    });
    assert!(serde_json::from_value::<ApiAcpAgent>(with_env).is_err());
    let bad_id = json!({
        "id": "Not_An_Id", "revision": REVISION, "display_name": "Claude", "description": null,
        "command": ["agent"], "model": null, "reasoning_effort": null, "read_only_mode": null,
        "env_keys": [], "credential_env": [], "credentials": "per_user", "detected": null
    });
    assert!(serde_json::from_value::<ApiAcpAgent>(bad_id).is_err());
}

// Write requests carry the environment's values, and only the required
// properties need be present.
#[test]
fn create_acp_agent_request_round_trips_json_shape() {
    let value = json!({
        "id": "claude",
        "display_name": "Claude",
        "description": "Claude Code",
        "command": ["claude-agent-acp", "--stdio"],
        "model": "opus",
        "reasoning_effort": "high",
        "read_only_mode": "plan",
        "env": { "ANTHROPIC_BASE_URL": "https://proxy.example" },
        "credential_env": ["ANTHROPIC_API_KEY"],
        "credentials": "none"
    });
    let api: ApiCreateAcpAgentRequest = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), value);

    let minimal = json!({ "id": "claude", "display_name": "Claude", "command": ["agent"] });
    let api: ApiCreateAcpAgentRequest = serde_json::from_value(minimal.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), minimal);

    // The spec's nullable properties accept an explicit null.
    let nulls = json!({
        "id": "claude", "display_name": "Claude", "command": ["agent"],
        "description": null, "model": null, "reasoning_effort": null, "read_only_mode": null
    });
    let api: ApiCreateAcpAgentRequest = serde_json::from_value(nulls).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), minimal);
}

#[test]
fn replace_acp_agent_request_round_trips_json_shape() {
    let value = json!({
        "display_name": "Claude",
        "command": ["claude-agent-acp"],
        "model": "sonnet",
        "env": { "NEW": "value" },
        "preserve_env_keys": ["ANTHROPIC_API_KEY"]
    });
    let api: ApiReplaceAcpAgentRequest = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), value);
    assert!(
        serde_json::from_value::<ApiReplaceAcpAgentRequest>(
            json!({ "id": "claude", "display_name": "Claude", "command": ["agent"] })
        )
        .is_err(),
        "the path id is authoritative: a body id is an unknown property"
    );
}

#[test]
fn run_agent_default_and_its_update_use_the_agent_backend() {
    let value = json!({
        "backend": "acp",
        "acp_agent_id": "claude",
        "acp_command": null,
        "source": "web"
    });
    let api: RunAgentDefault = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(api.backend, AgentBackend::Acp);
    assert_eq!(serde_json::to_value(api).unwrap(), value);

    let file = json!({
        "backend": "api",
        "acp_agent_id": null,
        "acp_command": "claude-code-acp --verbose",
        "source": "settings_file"
    });
    let api: RunAgentDefault = serde_json::from_value(file.clone()).unwrap();
    assert_eq!(serde_json::to_value(api).unwrap(), file);

    let update: UpdateRunAgentDefaultRequest =
        serde_json::from_value(json!({ "backend": "api" })).unwrap();
    assert_eq!(update.backend, AgentBackend::Api);
    assert_eq!(update.acp_agent_id, None);
    assert!(
        serde_json::from_value::<UpdateRunAgentDefaultRequest>(json!({ "backend": "cli" }))
            .is_err()
    );

    let detect: DetectAcpAgentOptionsRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(detect.environment_id, None);
}

// The credential mode's wire values are the spec enum's, `per_user` the
// default a request may leave out.
#[test]
fn acp_credential_mode_matches_the_spec_enum() {
    for (mode, wire) in [
        (AcpCredentialMode::PerUser, "per_user"),
        (AcpCredentialMode::None, "none"),
    ] {
        assert_eq!(serde_json::to_value(mode).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<AcpCredentialMode>(json!(wire)).unwrap(),
            mode
        );
    }
    assert!(serde_json::from_value::<AcpCredentialMode>(json!("shared")).is_err());
    assert_eq!(AcpCredentialMode::default(), AcpCredentialMode::PerUser);
}

#[test]
fn acp_credential_status_matches_the_spec_enum() {
    let spec: serde_yaml::Value = serde_yaml::from_str(include_str!(
        "../../../../docs/public/api-reference/fabro-api.yaml"
    ))
    .unwrap();
    let values: Vec<String> = spec["components"]["schemas"]["AcpCredentialStatus"]["enum"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    for wire in &values {
        let status: AcpCredentialStatus = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(serde_json::to_value(status).unwrap(), json!(wire));
    }
    assert_eq!(values.len(), 5);
}
