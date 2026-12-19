//! Project setup reuses `fabro-scaffold`'s profile, gate, pack, stack and
//! override types through `with_replacement`. These tests prove the API
//! types are the scaffold's own and that the OpenAPI schemas describe their
//! serde shape exactly (the object schemas forbid extra properties), so a
//! field added to a scaffold type fails here until the spec is updated.

use std::any::{TypeId, type_name};

use fabro_api::types::{
    ProjectCommand as ApiProjectCommand, ProjectCommandConfidence as ApiProjectCommandConfidence,
    ProjectCommandOverride as ApiProjectCommandOverride,
    ProjectCommandSlot as ApiProjectCommandSlot, ProjectCommandSource as ApiProjectCommandSource,
    ProjectCommands as ApiProjectCommands, ProjectEcosystem as ApiProjectEcosystem,
    ProjectEcosystemKind as ApiProjectEcosystemKind, ProjectGatePolicy as ApiProjectGatePolicy,
    ProjectGates as ApiProjectGates, ProjectPack as ApiProjectPack,
    ProjectProfile as ApiProjectProfile, ProjectPullRequests as ApiProjectPullRequests,
    ProjectRepoFacts as ApiProjectRepoFacts, ProjectStack as ApiProjectStack,
};
use fabro_scaffold::{
    Command, CommandOverride, CommandSlot, CommandSource, Commands, Confidence, Ecosystem,
    EcosystemKind, GatePolicy, Gates, Pack, Profile, PullRequests, RepoFacts, Stack,
};
use serde_json::{Value, json};

#[test]
fn project_setup_types_reuse_the_scaffold_types() {
    assert_same_type::<ApiProjectProfile, Profile>();
    assert_same_type::<ApiProjectEcosystem, Ecosystem>();
    assert_same_type::<ApiProjectEcosystemKind, EcosystemKind>();
    assert_same_type::<ApiProjectCommands, Commands>();
    assert_same_type::<ApiProjectCommand, Command>();
    assert_same_type::<ApiProjectCommandSource, CommandSource>();
    assert_same_type::<ApiProjectCommandConfidence, Confidence>();
    assert_same_type::<ApiProjectRepoFacts, RepoFacts>();
    assert_same_type::<ApiProjectGates, Gates>();
    assert_same_type::<ApiProjectGatePolicy, GatePolicy>();
    assert_same_type::<ApiProjectPack, Pack>();
    assert_same_type::<ApiProjectPullRequests, PullRequests>();
    assert_same_type::<ApiProjectStack, Stack>();
    assert_same_type::<ApiProjectCommandSlot, CommandSlot>();
    assert_same_type::<ApiProjectCommandOverride, CommandOverride>();
}

#[test]
fn a_detected_profile_matches_the_openapi_schema_and_round_trips() {
    let mut ecosystem = Stack::Node.ecosystem().unwrap();
    ecosystem.root = "apps/web".to_string();
    ecosystem.commands.test = Some(
        Command::new(
            "bun run test",
            CommandSource::ManifestScript,
            Confidence::High,
        )
        .evidence("apps/web/package.json"),
    );
    ecosystem.commands.typecheck = None;
    let profile = Profile {
        ecosystems: vec![Stack::Rust.ecosystem().unwrap(), ecosystem],
        repo:       RepoFacts {
            github_remote:      true,
            default_branch:     "trunk".to_string(),
            agent_docs:         vec!["AGENTS.md".to_string()],
            private_registries: vec![".npmrc".to_string()],
        },
    };
    let value = serde_json::to_value(&profile).unwrap();
    assert_eq!(value["ecosystems"][1]["commands"]["typecheck"], Value::Null);
    assert_eq!(
        value["ecosystems"][1]["commands"]["test"]["source"],
        json!("manifest_script")
    );
    assert_valid("ProjectProfile", &value);
    let back: ApiProjectProfile = serde_json::from_value(value).unwrap();
    assert_eq!(back, profile);

    assert_valid(
        "ProjectProfile",
        &serde_json::to_value(Profile::default()).unwrap(),
    );
}

#[test]
fn every_enum_variant_is_in_the_spec() {
    for kind in [
        EcosystemKind::Rust,
        EcosystemKind::Node,
        EcosystemKind::Python,
        EcosystemKind::Go,
        EcosystemKind::TaskRunner,
    ] {
        assert_valid("ProjectEcosystemKind", &serde_json::to_value(kind).unwrap());
    }
    for source in [
        CommandSource::User,
        CommandSource::TaskRunner,
        CommandSource::ManifestScript,
        CommandSource::EcosystemDefault,
        CommandSource::Preset,
    ] {
        assert_valid(
            "ProjectCommandSource",
            &serde_json::to_value(source).unwrap(),
        );
    }
    for confidence in [Confidence::Low, Confidence::Medium, Confidence::High] {
        assert_valid(
            "ProjectCommandConfidence",
            &serde_json::to_value(confidence).unwrap(),
        );
    }
    for policy in [GatePolicy::Off, GatePolicy::Optional, GatePolicy::Required] {
        assert_valid("ProjectGatePolicy", &serde_json::to_value(policy).unwrap());
    }
    for pack in [Pack::Minimal, Pack::Sdlc] {
        assert_valid("ProjectPack", &serde_json::to_value(pack).unwrap());
    }
    for stack in [
        Stack::Rust,
        Stack::Node,
        Stack::Python,
        Stack::Go,
        Stack::Generic,
    ] {
        assert_valid("ProjectStack", &serde_json::to_value(stack).unwrap());
    }
    for slot in [
        CommandSlot::Setup,
        CommandSlot::FormatCheck,
        CommandSlot::Build,
        CommandSlot::Lint,
        CommandSlot::Typecheck,
        CommandSlot::Test,
    ] {
        assert_valid("ProjectCommandSlot", &serde_json::to_value(slot).unwrap());
    }
}

#[test]
fn pull_request_modes_match_the_openapi_schema_and_round_trip() {
    assert_eq!(
        serde_json::to_value(PullRequests::default()).unwrap(),
        json!("auto_merge")
    );
    for mode in [
        PullRequests::AutoMerge,
        PullRequests::Ready,
        PullRequests::Draft,
    ] {
        let value = serde_json::to_value(mode).unwrap();
        assert_valid("ProjectPullRequests", &value);
        assert_eq!(
            serde_json::from_value::<ApiProjectPullRequests>(value).unwrap(),
            mode
        );
    }
}

#[test]
fn gates_and_overrides_match_the_openapi_schema_and_round_trip() {
    let gates = Gates::default();
    let value = serde_json::to_value(gates).unwrap();
    assert_eq!(
        value,
        json!({"spec": "required", "architecture": "optional", "pre_pr": "off"})
    );
    assert_valid("ProjectGates", &value);
    assert_eq!(
        serde_json::from_value::<ApiProjectGates>(value).unwrap(),
        gates
    );

    let edit = CommandOverride {
        root: ".".to_string(),
        kind: EcosystemKind::Rust,
        slot: CommandSlot::FormatCheck,
        run:  "cargo fmt --check".to_string(),
    };
    let value = serde_json::to_value(&edit).unwrap();
    assert_eq!(
        value,
        json!({"root": ".", "kind": "rust", "slot": "format_check", "run": "cargo fmt --check"})
    );
    assert_valid("ProjectCommandOverride", &value);
    assert_eq!(
        serde_json::from_value::<ApiProjectCommandOverride>(value).unwrap(),
        edit
    );
}

#[test]
fn the_schemas_refuse_fields_the_scaffold_types_do_not_have() {
    let mut value = serde_json::to_value(Gates::default()).unwrap();
    value["extra"] = json!(true);
    assert_invalid("ProjectGates", &value);
}

fn assert_same_type<T: 'static, U: 'static>() {
    assert_eq!(
        TypeId::of::<T>(),
        TypeId::of::<U>(),
        "{} should be the same type as {}",
        type_name::<T>(),
        type_name::<U>()
    );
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

fn errors(schema_name: &str, value: &Value) -> Vec<String> {
    let mut root = spec();
    root["$ref"] = json!(format!("#/components/schemas/{schema_name}"));
    let validator = jsonschema::validator_for(&root).expect("the spec compiles as a JSON schema");
    validator
        .iter_errors(value)
        .map(|error| format!("{error} at {}", error.instance_path()))
        .collect()
}

fn assert_valid(schema_name: &str, value: &Value) {
    let errors = errors(schema_name, value);
    assert!(
        errors.is_empty(),
        "{schema_name} rejects {value:#}:\n{}",
        errors.join("\n")
    );
}

fn assert_invalid(schema_name: &str, value: &Value) {
    assert!(
        !errors(schema_name, value).is_empty(),
        "{schema_name} accepts {value:#}"
    );
}
