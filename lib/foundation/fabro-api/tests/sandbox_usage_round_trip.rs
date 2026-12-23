use std::any::{TypeId, type_name};

use chrono::{DateTime, Utc};
use fabro_api::types::SandboxUsage as ApiSandboxUsage;
use fabro_types::{SandboxProviderKind, SandboxUsage};
use lithos_llm::types::{Cost, CostSource};
use serde_json::{Value, json};

#[test]
fn sandbox_usage_reuses_the_fabro_type() {
    assert_eq!(
        TypeId::of::<ApiSandboxUsage>(),
        TypeId::of::<SandboxUsage>(),
        "{} should be the same type as {}",
        type_name::<ApiSandboxUsage>(),
        type_name::<SandboxUsage>()
    );
}

fn captured_at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-22T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

#[test]
fn a_full_sandbox_usage_matches_the_openapi_shape() {
    let usage = SandboxUsage {
        provider:          SandboxProviderKind::BOAT,
        sandbox_id:        "bx_23456789".to_owned(),
        size:              Some("small".to_owned()),
        billed_seconds:    4980,
        machine_seconds:   Some(9960),
        cost:              Some(Cost {
            usd_micros: 49_800,
            source:     CostSource::Provider,
        }),
        peak_cpu:          Some(97.5),
        peak_memory_bytes: Some(3_221_225_472),
        oom_kills:         Some(0),
        running:           false,
        captured_at:       captured_at(),
    };
    let json = serde_json::to_value(&usage).unwrap();
    assert_eq!(
        json,
        json!({
            "provider": "boat",
            "sandbox_id": "bx_23456789",
            "size": "small",
            "billed_seconds": 4980,
            "machine_seconds": 9960,
            "cost": {"usd_micros": 49800, "source": "provider"},
            "peak_cpu": 97.5,
            "peak_memory_bytes": 3_221_225_472_u64,
            "oom_kills": 0,
            "running": false,
            "captured_at": "2026-12-22T10:00:00Z",
        })
    );
    assert_valid("SandboxUsage", &json);
    assert_eq!(serde_json::from_value::<SandboxUsage>(json).unwrap(), usage);
}

#[test]
fn a_sandbox_usage_without_the_optional_fields_leaves_them_out() {
    let usage = SandboxUsage {
        provider:          SandboxProviderKind::BOAT,
        sandbox_id:        "bx_23456789".to_owned(),
        size:              None,
        billed_seconds:    0,
        machine_seconds:   None,
        cost:              None,
        peak_cpu:          None,
        peak_memory_bytes: None,
        oom_kills:         None,
        running:           true,
        captured_at:       captured_at(),
    };
    let json = serde_json::to_value(&usage).unwrap();
    assert_eq!(
        json,
        json!({
            "provider": "boat",
            "sandbox_id": "bx_23456789",
            "billed_seconds": 0,
            "running": true,
            "captured_at": "2026-12-22T10:00:00Z",
        })
    );
    assert_valid("SandboxUsage", &json);
    assert_eq!(serde_json::from_value::<SandboxUsage>(json).unwrap(), usage);
}

#[expect(
    clippy::disallowed_methods,
    reason = "a synchronous test reads the spec from the repository once"
)]
fn spec() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/public/api-reference/fabro-api.yaml"
    ))
    .expect("the OpenAPI spec is in the repository");
    let yaml: serde_yaml::Value = serde_yaml::from_str(&text).expect("the spec parses");
    serde_json::to_value(yaml).expect("the spec is JSON-compatible")
}

fn assert_valid(schema_name: &str, value: &Value) {
    let mut root = spec();
    root["$ref"] = json!(format!("#/components/schemas/{schema_name}"));
    let validator = jsonschema::validator_for(&root).expect("the spec compiles as a JSON schema");
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|error| format!("{error} at {}", error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{schema_name} rejects {value:#}:\n{}",
        errors.join("\n")
    );
}
