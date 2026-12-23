use fabro_types::boat_size::choose_boat_size;
use fabro_types::settings::InterpString;
use fabro_types::settings::run::{
    ApprovalMode, EnvironmentNetworkMode, FabroMcpMode, HookType, RunGoal, RunMode,
};
use fabro_types::{AgentBackend, SandboxProviderKind};

use crate::layers::Combine;
use crate::{MergeMap, SettingsLayer};

fn catalog(source: &str) -> MergeMap<crate::EnvironmentLayer> {
    source
        .parse::<SettingsLayer>()
        .expect("environment catalog should parse")
        .environments
}

fn workflow_settings_from_toml_with_catalog(
    source: &str,
    catalog: &str,
) -> crate::Result<fabro_types::WorkflowSettings> {
    super::workflow_settings_from_toml_with_catalog(source, self::catalog(catalog))
}

fn workflow_settings_from_toml(source: &str) -> crate::Result<fabro_types::WorkflowSettings> {
    super::workflow_settings_from_toml(source)
}

fn workflow_settings_from_layer(
    layer: SettingsLayer,
) -> std::result::Result<fabro_types::WorkflowSettings, crate::ResolveErrors> {
    super::workflow_settings_from_layer(layer)
}

#[test]
fn run_model_controls_round_trip_through_resolve() {
    let settings = super::workflow_settings_from_toml(
        r#"
_version = 1

[run.model.controls]
reasoning_effort = "high"
speed = "fast"
"#,
    )
    .expect("[run.model.controls] should resolve")
    .run;

    assert_eq!(
        settings.model.controls.reasoning_effort.as_deref(),
        Some("high")
    );
    assert_eq!(settings.model.controls.speed.as_deref(), Some("fast"));
}

#[test]
fn run_model_controls_default_to_none() {
    let settings = super::workflow_settings_from_layer(SettingsLayer::default())
        .expect("empty settings should resolve")
        .run;

    assert!(settings.model.controls.reasoning_effort.is_none());
    assert!(settings.model.controls.speed.is_none());
}

#[test]
fn run_artifact_globs_are_validated_during_resolve() {
    let error = workflow_settings_from_toml(
        r#"
_version = 1

[run.artifacts]
include = ["/tmp/*.md", "../reports/*.md", "src/[abc"]
"#,
    )
    .expect_err("invalid artifact workspace globs should not resolve");

    let errors = match error {
        crate::Error::Resolve { errors, .. } => errors,
        other => panic!("expected structured resolve errors, got {other:#}"),
    };
    let invalid = errors
        .into_iter()
        .map(|error| match error {
            crate::ResolveError::Invalid { path, reason } => (path, reason),
            other => panic!("expected invalid-value error, got {other}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        invalid
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>(),
        vec![
            "run.artifacts.include[0]",
            "run.artifacts.include[1]",
            "run.artifacts.include[2]",
        ]
    );
    assert!(invalid[0].1.contains("must be relative"));
    assert!(invalid[1].1.contains("parent directory"));
    assert!(invalid[2].1.contains("invalid workspace glob"));
}

#[test]
fn resolves_run_defaults_from_empty_settings() {
    let settings = super::workflow_settings_from_layer(SettingsLayer::default())
        .expect("empty settings should resolve")
        .run;

    assert_eq!(settings.execution.mode, RunMode::Normal);
    assert_eq!(settings.execution.approval, ApprovalMode::Prompt);
    assert_eq!(settings.environment.id, "default");
    assert_eq!(settings.environment.provider, SandboxProviderKind::DOCKER);
    assert_eq!(
        settings.environment.image.docker.as_deref(),
        Some("buildpack-deps:noble")
    );
    assert_eq!(settings.environment.resources.cpu, Some(2));
    assert_eq!(
        settings
            .environment
            .resources
            .memory
            .map(|size| size.as_bytes()),
        Some(4_000_000_000)
    );
    assert!(!settings.environment.lifecycle.preserve);
    assert!(settings.environment.lifecycle.stop_on_terminal);
    assert!(settings.clone.enabled);
    assert_eq!(settings.clone.depth, 100);
    assert!(settings.run_branch.enabled);
    assert!(settings.run_branch.push);
    assert!(settings.pull_request.is_none());
}

#[expect(
    clippy::disallowed_methods,
    reason = "test asserts the raw template source"
)]
#[test]
fn resolves_named_daytona_environment_from_injected_catalog() {
    let settings = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "fabro-dev"
"#,
        r#"
[environments.fabro-dev]
provider = "daytona"

[environments.fabro-dev.image]
dockerfile = "FROM ubuntu:24.04"

[environments.fabro-dev.resources]
cpu = 8
memory = "16GB"
disk = "20GB"

[environments.fabro-dev.network]
mode = "cidr_allow_list"
allow = ["10.0.0.0/8"]

[environments.fabro-dev.lifecycle]
preserve = false
stop_on_terminal = true
auto_stop = "30m"

[environments.fabro-dev.labels]
repo = "fabro-sh/fabro"

[environments.fabro-dev.env]
NODE_ENV = "development"
"#,
    )
    .expect("daytona environment should resolve");

    let environment = settings.run.environment;

    assert_eq!(environment.id, "fabro-dev");
    assert_eq!(environment.provider, SandboxProviderKind::DAYTONA);
    assert_eq!(environment.image.docker.as_deref(), None);
    assert!(environment.image.dockerfile.is_some());
    assert_eq!(environment.resources.cpu, Some(8));
    assert_eq!(
        environment.resources.memory.map(|size| size.as_bytes()),
        Some(16_000_000_000)
    );
    assert_eq!(
        environment.resources.disk.map(|size| size.as_bytes()),
        Some(20_000_000_000)
    );
    assert_eq!(
        environment.network.mode,
        EnvironmentNetworkMode::CidrAllowList
    );
    assert_eq!(environment.network.allow, vec!["10.0.0.0/8"]);
    assert!(!environment.lifecycle.preserve);
    assert_eq!(
        environment
            .lifecycle
            .auto_stop
            .map(|duration| duration.as_std().as_secs()),
        Some(1800)
    );
    assert_eq!(
        environment.labels.get("repo").map(String::as_str),
        Some("fabro-sh/fabro")
    );
    assert_eq!(
        environment
            .env
            .get("NODE_ENV")
            .map(InterpString::as_source)
            .as_deref(),
        Some("development")
    );
}

#[test]
fn resolves_environment_cwd_from_injected_server_catalog() {
    let settings = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "host"
"#,
        r#"
[environments.host]
provider = "local"
cwd = "/srv/fabro/workspaces/team-a"
"#,
    )
    .expect("server-managed environment cwd should resolve");

    assert_eq!(
        settings.run.environment.cwd.as_deref(),
        Some("/srv/fabro/workspaces/team-a")
    );
}

#[test]
fn rejects_environment_cwd_in_client_workflow_catalog() {
    let err = workflow_settings_from_toml(
        r#"
_version = 1

[run.environment]
id = "host"

[environments.host]
provider = "local"
cwd = "/srv/fabro/workspaces/team-a"
"#,
    )
    .expect_err("client-owned workflow environments must not set cwd");

    let message = err.to_string();
    assert!(
        message.contains("environments.host.cwd") && message.contains("server-managed"),
        "unexpected error: {message}"
    );
}

#[test]
fn rejects_relative_environment_cwd_from_server_catalog() {
    let err = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "host"
"#,
        r#"
[environments.host]
provider = "local"
cwd = "relative/workspace"
"#,
    )
    .expect_err("relative environment cwd should not resolve");

    let message = err.to_string();
    assert!(
        message.contains("environment.cwd") && message.contains("absolute path"),
        "unexpected error: {message}"
    );
}

#[test]
fn resolves_run_level_clone_branch_controls() {
    let settings = super::workflow_settings_from_toml(
        r"
_version = 1

[run.clone]
enabled = false
depth = 1

[run.run_branch]
enabled = true
push = false

[run.meta_branch]
enabled = true
push = false
",
    )
    .expect("run branch controls should resolve")
    .run;

    assert!(!settings.clone.enabled);
    assert_eq!(settings.clone.depth, 1);
    assert!(settings.run_branch.enabled);
    assert!(!settings.run_branch.push);
}

#[test]
fn zero_clone_depth_requests_full_history() {
    let settings = super::workflow_settings_from_toml(
        r"
_version = 1

[run.clone]
depth = 0
",
    )
    .expect("zero clone depth should resolve")
    .run;

    assert_eq!(settings.clone.depth, 0);
}

#[test]
fn rejects_negative_clone_depth() {
    let error = super::workflow_settings_from_toml(
        r"
_version = 1

[run.clone]
depth = -1
",
    )
    .expect_err("negative clone depth should not resolve");

    let message = error.to_string();
    assert!(
        message.contains("run.clone.depth"),
        "unexpected error: {message}"
    );
    assert!(
        message.contains("at least 0"),
        "unexpected error: {message}"
    );
}

#[test]
fn legacy_meta_branch_settings_are_ignored() {
    let settings = super::workflow_settings_from_toml(
        r"
_version = 1

[run.run_branch]
enabled = false

[run.meta_branch]
enabled = true
push = true
",
    )
    .expect("run branch disabled should resolve")
    .run;

    assert!(!settings.run_branch.enabled);
    assert!(
        serde_json::to_value(&settings)
            .unwrap()
            .get("meta_branch")
            .is_none()
    );
    let layer: SettingsLayer = "[run.meta_branch]\nenabled = true\npush = true\n"
        .parse()
        .unwrap();
    assert!(
        serde_json::to_value(&layer).unwrap()["run"]
            .get("meta_branch")
            .is_none()
    );
}

#[test]
fn auto_merge_opens_a_pull_request_that_is_ready() {
    for (draft_line, auto_merge, draft) in [
        ("", false, true),
        ("draft = true\nauto_merge = true", true, false),
        ("auto_merge = true", true, false),
        ("draft = false", false, false),
    ] {
        let settings = super::workflow_settings_from_toml(&format!(
            "_version = 1\n\n[run.pull_request]\nenabled = true\n{draft_line}\n"
        ))
        .expect("settings should resolve");
        let pull_request = settings.run.pull_request.expect("pull requests are on");
        assert_eq!(pull_request.auto_merge, auto_merge, "{draft_line:?}");
        assert_eq!(pull_request.draft, draft, "{draft_line:?}");
    }
}

#[test]
fn pull_request_requires_pushed_run_branch() {
    let disabled_branch = super::workflow_settings_from_toml(
        r"
_version = 1

[run.run_branch]
enabled = false

[run.pull_request]
enabled = true
",
    )
    .expect_err("pull requests require an enabled pushed run branch");
    let message = disabled_branch.to_string();
    assert!(
        message.contains("run.pull_request.enabled requires run.run_branch.enabled"),
        "expected run branch validation error, got: {message}"
    );

    let disabled_push = super::workflow_settings_from_toml(
        r"
_version = 1

[run.run_branch]
push = false

[run.pull_request]
enabled = true
",
    )
    .expect_err("pull requests require run branch push");
    let message = disabled_push.to_string();
    assert!(
        message.contains("run.pull_request.enabled requires run.run_branch.enabled"),
        "expected run branch push validation error, got: {message}"
    );
}

#[test]
fn legacy_run_sandbox_is_rejected() {
    let err = r#"
_version = 1

[run.sandbox]
provider = "local"
"#
    .parse::<SettingsLayer>()
    .expect_err("legacy run.sandbox should be unknown");
    let message = err.to_string();
    assert!(
        message.contains("sandbox") || message.contains("unknown field"),
        "expected unknown-field error mentioning sandbox, got: {message}"
    );
}

#[test]
fn resolved_run_chat_surfaces_are_slack_only() {
    let settings = super::workflow_settings_from_toml(
        r##"
_version = 1

[run.notifications.ops]
enabled = true
provider = "slack"
events = ["run.completed"]

[run.notifications.ops.slack]
channel = "#ops"

[run.interviews]
provider = "slack"

[run.interviews.slack]
channel = "#ops"
"##,
    )
    .expect("slack-only chat settings should resolve")
    .run;

    let route = settings
        .notifications
        .get("ops")
        .expect("notification route should resolve");

    assert_eq!(
        serde_json::to_value(route).expect("route should serialize"),
        serde_json::json!({
            "enabled": true,
            "provider": "slack",
            "events": ["run.completed"],
            "slack": {
                "channel": "#ops",
            },
        })
    );
    assert_eq!(
        serde_json::to_value(&settings.interviews).expect("interviews should serialize"),
        serde_json::json!({
            "provider": "slack",
            "slack": {
                "channel": "#ops",
            },
        })
    );
}

#[test]
fn parsing_rejects_unknown_run_chat_destinations() {
    let notifications = r##"
_version = 1

[run.notifications.ops.chatapp]
channel = "#ops"
"##;

    let err = notifications
        .parse::<SettingsLayer>()
        .expect_err("unknown notification destination should be rejected");
    let message = err.to_string();
    assert!(
        message.contains("chatapp") || message.contains("unknown field"),
        "expected notification parse error for unknown chat provider, got: {message}"
    );

    let interviews = r##"
_version = 1

[run.interviews.chatapp]
channel = "#ops"
"##;

    let err = interviews
        .parse::<SettingsLayer>()
        .expect_err("unknown interview destination should be rejected");
    let message = err.to_string();
    assert!(
        message.contains("chatapp") || message.contains("unknown field"),
        "expected interview parse error for unknown chat provider, got: {message}"
    );
}

#[test]
fn toml_run_environment_lifecycle_override_is_applied() {
    let settings = super::workflow_settings_from_toml(
        r"
_version = 1

[run.environment.lifecycle]
stop_on_terminal = false
",
    )
    .expect("TOML environment lifecycle overrides should resolve");

    assert!(!settings.run.environment.lifecycle.stop_on_terminal);
}

#[test]
fn resolves_minimal_local_environment() {
    let settings = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "host"
"#,
        r#"
[environments.host]
provider = "local"
"#,
    )
    .expect("minimal local environment settings should resolve")
    .run;

    assert_eq!(settings.environment.id, "host");
    assert_eq!(settings.environment.provider, SandboxProviderKind::LOCAL);
    assert!(settings.environment.image.docker.is_none());
}

#[test]
fn missing_environment_slug_errors() {
    let err = super::workflow_settings_from_toml(
        r#"
_version = 1

[run.environment]
id = "missing"
"#,
    )
    .expect_err("missing selected environment should error");

    let message = err.to_string();
    assert!(
        message.contains("run.environment.id") && message.contains("missing"),
        "expected missing environment diagnostic, got: {message}"
    );
}

#[test]
fn docker_cidr_allow_list_errors() {
    let err = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "locked"
"#,
        r#"
[environments.locked]
provider = "docker"

[environments.locked.network]
mode = "cidr_allow_list"
allow = ["10.0.0.0/8"]
"#,
    )
    .expect_err("docker cannot enforce cidr allow list");

    let message = err.to_string();
    assert!(
        message.contains("run.environment.network.mode") && message.contains("CIDR allow-list"),
        "expected docker CIDR capability diagnostic, got: {message}"
    );
}

#[test]
fn local_blocked_network_errors() {
    let err = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "host"
"#,
        r#"
[environments.host]
provider = "local"

[environments.host.network]
mode = "block"
"#,
    )
    .expect_err("local cannot enforce blocked networking");

    let message = err.to_string();
    assert!(
        message.contains("run.environment.network.mode")
            && message.contains("local environments cannot enforce"),
        "expected local blocked-network diagnostic, got: {message}"
    );
}

#[test]
fn daytona_dockerfile_without_image_ref_resolves() {
    let settings = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "cloud"
"#,
        r#"
[environments.cloud]
provider = "daytona"

[environments.cloud.image]
dockerfile = { path = "Dockerfile" }
"#,
    )
    .expect("daytona dockerfile should not need a user-supplied snapshot name")
    .run;

    assert_eq!(settings.environment.provider, SandboxProviderKind::DAYTONA);
    assert!(settings.environment.image.docker.is_none());
    assert!(settings.environment.image.dockerfile.is_some());
}

#[test]
fn daytona_image_docker_resolves() {
    let settings = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "cloud"
"#,
        r#"
[environments.cloud]
provider = "daytona"

[environments.cloud.image]
docker = "ubuntu:24.04"
"#,
    )
    .expect("daytona should accept docker image selection")
    .run;

    assert_eq!(settings.environment.provider, SandboxProviderKind::DAYTONA);
    assert_eq!(
        settings.environment.image.docker.as_deref(),
        Some("ubuntu:24.04")
    );
    assert!(settings.environment.image.dockerfile.is_none());
}

#[test]
fn daytona_rejects_docker_image_and_dockerfile_together() {
    let err = workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "cloud"
"#,
        r#"
[environments.cloud]
provider = "daytona"

[environments.cloud.image]
docker = "ubuntu:24.04"
dockerfile = "FROM ubuntu:24.04"
"#,
    )
    .expect_err("daytona should reject two snapshot sources");

    let message = err.to_string();
    assert!(
        message.contains("image.docker") && message.contains("image.dockerfile"),
        "expected mutually exclusive image diagnostic, got: {message}"
    );
}

#[test]
fn image_ref_is_rejected_as_unknown_field() {
    let err = super::workflow_settings_from_toml(
        r#"
_version = 1

[run.environment.image]
ref = "ubuntu:24.04"
"#,
    )
    .expect_err("image.ref should not be accepted");

    let message = err.to_string();
    assert!(
        message.contains("unknown field") && message.contains("ref"),
        "expected unknown field diagnostic for image.ref, got: {message}"
    );
}

#[test]
fn preserves_goal_variants_and_model_sources() {
    let settings = super::workflow_settings_from_toml(
        r#"
_version = 1

[run]
working_dir = "{{ env.FABRO_WORKDIR }}"

[run.goal]
file = "{{ env.GOAL_FILE }}"

[run.model]
provider = "anthropic"
name = "sonnet"
"#,
    )
    .expect("run settings should resolve")
    .run;

    match settings.goal {
        Some(RunGoal::File(path)) => {
            assert_eq!(path, InterpString::parse("{{ env.GOAL_FILE }}"));
        }
        other => panic!("expected file goal, got {other:?}"),
    }
    // run.working_dir is demoted: the env token stays literal text.
    assert_eq!(
        settings.working_dir.as_deref(),
        Some("{{ env.FABRO_WORKDIR }}")
    );
    assert_eq!(settings.model.provider, Some("anthropic".to_string()));
    assert_eq!(settings.model.name, Some("sonnet".to_string()));
}

mod run_integrations_github_permissions {
    //! Layer + resolver tests for `[run.integrations.github.permissions]`.
    //!
    //! `[run.integrations.github]` uses a hand-rolled `Combine` impl so a
    //! higher layer that sets `permissions = {}` clears the inherited map
    //! ("empty wins as clear"), and an absent block inherits from below.

    use std::collections::HashMap;

    use fabro_types::settings::InterpString;

    use crate::SettingsLayer;
    use crate::layers::Combine;

    fn parse_settings(source: &str) -> SettingsLayer {
        source
            .parse::<SettingsLayer>()
            .expect("fixture should parse via SettingsLayer")
    }

    fn one_perm(key: &str, value: &str) -> HashMap<String, InterpString> {
        HashMap::from([(key.to_string(), InterpString::parse(value))])
    }

    #[test]
    fn workflow_layer_parses_run_level_permissions() {
        let layer = parse_settings(
            r#"
_version = 1

[run.integrations.github.permissions]
issues = "read"
"#,
        );
        let github = layer
            .run
            .as_ref()
            .and_then(|run| run.integrations.as_ref())
            .and_then(|integrations| integrations.github.as_ref())
            .expect("permissions block should be parsed into RunIntegrationsGithubLayer");
        let permissions = github
            .permissions
            .as_ref()
            .expect("permissions table should be present");
        assert_eq!(permissions.len(), 1);
        assert_eq!(
            permissions.get("issues"),
            Some(&InterpString::parse("read"))
        );
    }

    #[test]
    fn workflow_replaces_user_permissions_wholesale() {
        let workflow = parse_settings(
            r#"
_version = 1

[run.integrations.github.permissions]
issues = "write"
"#,
        );
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github.permissions]
contents = "read"
"#,
        );
        let merged = workflow.combine(user);

        let resolved = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert_eq!(
            resolved.integrations.github.permissions,
            one_perm("issues", "write",)
        );
    }

    #[test]
    fn absent_higher_layer_inherits_lower_permissions() {
        let workflow = parse_settings("_version = 1\n");
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github.permissions]
contents = "read"
"#,
        );
        let merged = workflow.combine(user);

        let resolved = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert_eq!(
            resolved.integrations.github.permissions,
            one_perm("contents", "read",)
        );
    }

    #[test]
    fn empty_higher_layer_clears_inherited_permissions() {
        // Workflow declares `permissions = {}` -> Some(empty map). The
        // hand-rolled `Combine` keeps Some over fallback, so the resolved
        // map is empty (no token requested) — empty-wins-as-clear.
        let workflow = parse_settings(
            r"
_version = 1

[run.integrations.github]
permissions = {}
",
        );
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github.permissions]
contents = "read"
"#,
        );
        let merged = workflow.combine(user);

        let resolved = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert!(
            resolved.integrations.github.permissions.is_empty(),
            "empty higher layer should clear inherited permissions, got {:?}",
            resolved.integrations.github.permissions
        );
    }

    #[test]
    fn server_integrations_github_permissions_is_now_unknown_field() {
        let err = r#"
_version = 1

[server.integrations.github.permissions]
issues = "read"
"#
        .parse::<SettingsLayer>()
        .expect_err("stale [server.integrations.github.permissions] must error");
        let message = err.to_string();
        assert!(
            message.contains("permissions") || message.contains("unknown field"),
            "expected unknown-field error mentioning permissions, got: {message}"
        );
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test asserts the raw template source"
    )]
    #[test]
    fn resolver_preserves_interp_string_in_permissions() {
        let resolved = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github.permissions]
issues = "{{ env.GH_PERM_LEVEL }}"
"#,
        )
        .expect("env-token permissions should resolve")
        .run;

        let issues = resolved
            .integrations
            .github
            .permissions
            .get("issues")
            .expect("issues permission should be present");
        // Resolver does NOT eagerly resolve env tokens; the `InterpString`
        // form is preserved for late binding by the consumer.
        assert_eq!(issues.as_source(), "{{ env.GH_PERM_LEVEL }}");
    }
}

mod run_integrations_github_additional_repositories {
    //! Layer + resolver tests for
    //! `[run.integrations.github].additional_repositories`.
    //!
    //! The list replaces wholesale across layers (`[]` is an explicit clear),
    //! resolves independently from `permissions`, and validates each entry as
    //! a full `owner/repository` slug with indexed error paths.

    use crate::SettingsLayer;
    use crate::layers::Combine;

    fn parse_settings(source: &str) -> SettingsLayer {
        source
            .parse::<SettingsLayer>()
            .expect("fixture should parse via SettingsLayer")
    }

    fn invalid_paths_and_reasons(error: crate::Error) -> Vec<(String, String)> {
        let errors = match error {
            crate::Error::Resolve { errors, .. } => errors,
            other => panic!("expected structured resolve errors, got {other:#}"),
        };
        errors
            .into_iter()
            .map(|error| match error {
                crate::ResolveError::Invalid { path, reason } => (path, reason),
                other => panic!("expected invalid-value error, got {other}"),
            })
            .collect()
    }

    fn resolved_repositories(settings: &fabro_types::WorkflowSettings) -> Vec<String> {
        settings
            .run
            .integrations
            .github
            .additional_repositories
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn resolves_one_and_multiple_repositories() {
        let one = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "read" }
"#,
        )
        .expect("one additional repository should resolve");
        assert_eq!(resolved_repositories(&one), vec!["fabro-sh/keystone"]);
        assert!(one.run.integrations.github.has_additional_repositories());

        let many = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone", "fabro-sh/arc"]
permissions = { contents = "write" }
"#,
        )
        .expect("multiple additional repositories should resolve");
        assert_eq!(resolved_repositories(&many), vec![
            "fabro-sh/arc",
            "fabro-sh/keystone",
        ]);
    }

    #[test]
    fn rejects_malformed_slugs_with_indexed_paths() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = [
    "fabro-sh/keystone",
    "https://github.com/fabro-sh/arc",
    "git@github.com:fabro-sh/arc.git",
    "fabro-sh/arc@main",
    "not-a-slug",
]
permissions = { contents = "read" }
"#,
        )
        .expect_err("malformed slugs should not resolve");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "run.integrations.github.additional_repositories[1]",
                "run.integrations.github.additional_repositories[2]",
                "run.integrations.github.additional_repositories[3]",
                "run.integrations.github.additional_repositories[4]",
            ]
        );
        assert!(
            invalid[0].1.contains("owner/repository"),
            "reason should explain the slug grammar: {}",
            invalid[0].1
        );
    }

    #[test]
    fn rejects_duplicate_and_case_variant_duplicate_slugs() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone", "Fabro-SH/Keystone"]
permissions = { contents = "read" }
"#,
        )
        .expect_err("case-variant duplicate slugs should not resolve");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec!["run.integrations.github.additional_repositories[1]"]
        );
        assert!(
            invalid[0].1.contains("case-insensitive"),
            "reason should mention case-insensitive identity: {}",
            invalid[0].1
        );
    }

    #[test]
    fn rejects_cross_owner_additional_repositories() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone", "lithoscomputer/conveyor"]
permissions = { contents = "read" }
"#,
        )
        .expect_err("cross-owner additional repositories should not resolve");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec!["run.integrations.github.additional_repositories[1]"]
        );
        assert!(
            invalid[0].1.contains("share one owner"),
            "reason should explain the single-owner requirement: {}",
            invalid[0].1
        );
    }

    #[test]
    fn rejects_more_than_the_installation_token_repository_limit() {
        let repositories = (0..500)
            .map(|index| format!("\"owner/repo-{index}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let error = super::workflow_settings_from_toml(&format!(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = [{repositories}]
permissions = {{ contents = "read" }}
"#,
        ))
        .expect_err("500 additional repositories should not resolve");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid[0].0,
            "run.integrations.github.additional_repositories"
        );
        assert!(invalid[0].1.contains("499"), "{}", invalid[0].1);
    }

    #[test]
    fn rejects_additional_repositories_without_permissions() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
"#,
        )
        .expect_err("additional repositories without permissions should not resolve");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec!["run.integrations.github.additional_repositories"]
        );
    }

    #[test]
    fn rejects_additional_repositories_without_the_contents_permission() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { issues = "read" }
"#,
        )
        .expect_err("additional repositories require the contents permission");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec!["run.integrations.github.permissions"]
        );
    }

    #[test]
    fn rejects_a_literal_contents_permission_that_is_not_read_or_write() {
        let error = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "admin" }
"#,
        )
        .expect_err("literal contents permission must be read or write");

        let invalid = invalid_paths_and_reasons(error);
        assert_eq!(
            invalid
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            vec!["run.integrations.github.permissions.contents"]
        );
    }

    #[test]
    fn defers_a_templated_contents_permission_to_the_runtime_boundary() {
        let settings = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "{{ vars.GH_CONTENTS }}" }
"#,
        )
        .expect("templated contents permission resolves; the value is re-checked at runtime");

        assert_eq!(resolved_repositories(&settings), vec!["fabro-sh/keystone"]);
    }

    #[test]
    fn higher_layer_replaces_the_repository_list_wholesale() {
        let workflow = parse_settings(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
"#,
        );
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/arc", "fabro-sh/widgets"]
permissions = { contents = "read" }
"#,
        );
        let merged = workflow.combine(user);

        let resolved =
            super::workflow_settings_from_layer(merged).expect("merged settings should resolve");

        // The lists never union: the higher layer's single entry wins, while
        // the permission map inherits independently from the lower layer.
        assert_eq!(resolved_repositories(&resolved), vec!["fabro-sh/keystone"]);
        assert_eq!(
            resolved.run.integrations.github.permissions.len(),
            1,
            "permissions should inherit from the lower layer"
        );
    }

    #[test]
    fn absent_higher_layer_inherits_the_lower_repository_list() {
        let workflow = parse_settings("_version = 1\n");
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "read" }
"#,
        );
        let merged = workflow.combine(user);

        let resolved =
            super::workflow_settings_from_layer(merged).expect("merged settings should resolve");
        assert_eq!(resolved_repositories(&resolved), vec!["fabro-sh/keystone"]);
    }

    #[test]
    fn empty_higher_layer_list_clears_inherited_repositories() {
        let workflow = parse_settings(
            r"
_version = 1

[run.integrations.github]
additional_repositories = []
",
        );
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "read" }
"#,
        );
        let merged = workflow.combine(user);

        let resolved =
            super::workflow_settings_from_layer(merged).expect("merged settings should resolve");

        assert!(
            resolved
                .run
                .integrations
                .github
                .additional_repositories
                .is_empty(),
            "explicit [] should clear the inherited repository list"
        );
        // Permissions survive the repository clear: each field resolves
        // independently.
        assert!(resolved.run.integrations.github.is_token_requested());
    }

    #[test]
    fn rejects_repositories_that_survive_a_cross_layer_permission_clear() {
        let workflow = parse_settings(
            r"
_version = 1

[run.integrations.github]
permissions = {}
",
        );
        let user = parse_settings(
            r#"
_version = 1

[run.integrations.github]
additional_repositories = ["fabro-sh/keystone"]
permissions = { contents = "read" }
"#,
        );
        let merged = workflow.combine(user);

        let error = super::workflow_settings_from_layer(merged)
            .map(|_| ())
            .expect_err("repositories with cleared permissions should not resolve");

        let message = error.to_string();
        assert!(
            message.contains("additional_repositories"),
            "error should name the invalid combination: {message}"
        );
    }

    #[test]
    fn permissions_only_and_fully_empty_shapes_are_preserved() {
        let permissions_only = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.integrations.github.permissions]
issues = "read"
"#,
        )
        .expect("permissions-only settings should resolve");
        assert!(
            permissions_only
                .run
                .integrations
                .github
                .additional_repositories
                .is_empty()
        );
        assert!(
            permissions_only
                .run
                .integrations
                .github
                .is_token_requested()
        );

        let empty = super::workflow_settings_from_toml("_version = 1\n")
            .expect("empty settings should resolve");
        assert!(
            empty
                .run
                .integrations
                .github
                .additional_repositories
                .is_empty()
        );
        assert!(!empty.run.integrations.github.is_token_requested());
    }
}

mod run_agent {
    use crate::SettingsLayer;
    use crate::layers::Combine;

    fn parse_settings(source: &str) -> SettingsLayer {
        source
            .parse::<SettingsLayer>()
            .expect("fixture should parse via SettingsLayer")
    }

    #[test]
    fn defaults_to_false_when_run_agent_is_absent() {
        let settings = super::workflow_settings_from_layer(SettingsLayer::default())
            .expect("empty settings should resolve")
            .run;

        assert!(!settings.agent.fabro_tools);
    }

    #[test]
    fn rejects_removed_permissions_setting() {
        let err = r#"
_version = 1

[run.agent]
permissions = "read-only"
"#
        .parse::<SettingsLayer>()
        .expect_err("removed run.agent.permissions must be unknown");
        let message = err.to_string();
        assert!(
            message.contains("unknown field `permissions`"),
            "expected unknown-field error for run.agent.permissions, got: {message}"
        );
    }

    #[test]
    fn resolves_true_from_run_agent_table() {
        let settings = super::workflow_settings_from_toml(
            r"
_version = 1

[run.agent]
fabro_tools = true
",
        )
        .expect("run.agent.fabro_tools should resolve");

        assert!(settings.run.agent.fabro_tools);
    }

    #[test]
    fn resolves_explicit_false_from_run_agent_table() {
        let settings = super::workflow_settings_from_toml(
            r"
_version = 1

[run.agent]
fabro_tools = false
",
        )
        .expect("run.agent.fabro_tools false should resolve");

        assert!(!settings.run.agent.fabro_tools);
    }

    #[test]
    fn higher_layer_false_overrides_lower_true() {
        let workflow = parse_settings(
            r"
_version = 1

[run.agent]
fabro_tools = false
",
        );
        let user = parse_settings(
            r"
_version = 1

[run.agent]
fabro_tools = true
",
        );
        let merged = workflow.combine(user);

        let settings = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert!(!settings.agent.fabro_tools);
    }
}

mod run_checkpoint {
    //! Layer + resolver tests for `[run.checkpoint]`.

    use crate::SettingsLayer;
    use crate::layers::Combine;

    fn parse_settings(source: &str) -> SettingsLayer {
        source
            .parse::<SettingsLayer>()
            .expect("fixture should parse via SettingsLayer")
    }

    #[test]
    fn resolves_skip_git_hooks_true_when_set() {
        let settings = super::workflow_settings_from_toml(
            r"
_version = 1

[run.checkpoint]
skip_git_hooks = true
",
        )
        .expect("settings should resolve")
        .run;

        assert!(settings.checkpoint.skip_git_hooks);
    }

    #[test]
    fn resolves_skip_git_hooks_false_when_omitted() {
        let settings = super::workflow_settings_from_layer(SettingsLayer::default())
            .expect("empty settings should resolve")
            .run;

        assert!(!settings.checkpoint.skip_git_hooks);
    }

    #[test]
    fn resolves_commit_timeout_default_when_omitted() {
        let settings = super::workflow_settings_from_layer(SettingsLayer::default())
            .expect("empty settings should resolve")
            .run;

        assert_eq!(settings.checkpoint.commit_timeout_ms, 30_000);
    }

    #[test]
    fn resolves_commit_timeout_when_set() {
        let settings = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.checkpoint]
commit_timeout = "10m"
"#,
        )
        .expect("settings should resolve")
        .run;

        assert_eq!(settings.checkpoint.commit_timeout_ms, 600_000);
    }

    #[test]
    fn higher_layer_false_overrides_lower_layer_true() {
        let workflow = parse_settings(
            r"
_version = 1

[run.checkpoint]
skip_git_hooks = false
",
        );
        let user = parse_settings(
            r"
_version = 1

[run.checkpoint]
skip_git_hooks = true
",
        );
        let merged = workflow.combine(user);

        let settings = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert!(!settings.checkpoint.skip_git_hooks);
    }

    #[test]
    fn higher_layer_commit_timeout_overrides_lower_layer() {
        let workflow = parse_settings(
            r#"
_version = 1

[run.checkpoint]
commit_timeout = "10m"
"#,
        );
        let user = parse_settings(
            r#"
_version = 1

[run.checkpoint]
commit_timeout = "30s"
"#,
        );
        let merged = workflow.combine(user);

        let settings = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert_eq!(settings.checkpoint.commit_timeout_ms, 600_000);
    }

    #[test]
    fn exclude_globs_replace_behavior_preserved_when_skip_git_hooks_added() {
        // Higher layer provides skip_git_hooks but no exclude_globs;
        // exclude_globs should still inherit from the lower layer because the
        // higher layer's list is empty.
        let workflow = parse_settings(
            r"
_version = 1

[run.checkpoint]
skip_git_hooks = true
",
        );
        let user = parse_settings(
            r#"
_version = 1

[run.checkpoint]
exclude_globs = ["**/lower/**"]
"#,
        );
        let merged = workflow.combine(user);

        let settings = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run;

        assert_eq!(settings.checkpoint.exclude_globs, vec!["**/lower/**"]);
        assert!(settings.checkpoint.skip_git_hooks);
    }
}

mod run_agent_mcps {
    //! Layer + resolver tests for `[run.agent.mcps]`: same-key replacement
    //! across layers (`StickyMap`) and honoring `enabled = false`.

    use std::collections::HashMap;

    use fabro_types::settings::run::{
        McpHttpProtocol, McpServerSettings, McpTransport, ResolvedMcpEntry,
    };

    use crate::layers::Combine;
    use crate::tests::seeded_environment_catalog;
    use crate::{RunLayer, SettingsLayer, WorkflowSettingsBuilder};

    fn parse_settings(source: &str) -> SettingsLayer {
        source
            .parse::<SettingsLayer>()
            .expect("fixture should parse via SettingsLayer")
    }

    fn stdio_command(entry: &ResolvedMcpEntry) -> &[String] {
        let server = entry.as_resolved().expect("expected resolved inline entry");
        match &server.transport {
            McpTransport::Stdio { command, .. } => command,
            other => panic!("expected stdio transport, got {other:?}"),
        }
    }

    fn mcp_catalog() -> HashMap<String, McpServerSettings> {
        HashMap::from([("sentry".to_string(), McpServerSettings {
            name: "sentry".to_string(),
            transport: McpTransport::Http {
                protocol: McpHttpProtocol::default(),
                url:      "https://sentry.example.com/mcp".to_string(),
                headers:  HashMap::from([(
                    "Authorization".to_string(),
                    "{{ secrets.SENTRY_TOKEN }}".to_string(),
                )]),
            },
            ..McpServerSettings::default()
        })])
    }

    fn sandbox_command(entry: &ResolvedMcpEntry) -> &[String] {
        let server = entry.as_resolved().expect("expected resolved inline entry");
        match &server.transport {
            McpTransport::Sandbox { command, .. } => command,
            other => panic!("expected sandbox transport, got {other:?}"),
        }
    }

    #[test]
    fn script_interpreter_differs_between_stdio_and_sandbox_transports() {
        // A stdio script runs on the host, outside the sandbox API, and keeps
        // its documented `sh -c` contract. A sandbox script is evaluated by the
        // sandbox's Bash, and uses the PATH-resolved `bash` token so local
        // sandboxes keep working on NixOS.
        let mcps = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.agent.mcps.host]
type = "stdio"
script = "exec my-server --stdio"

[run.agent.mcps.inside]
type = "sandbox"
script = "exec my-server --port 3100"
port = 3100
"#,
        )
        .expect("settings should resolve")
        .run
        .agent
        .mcps;

        assert_eq!(stdio_command(&mcps["host"]), &[
            "sh".to_string(),
            "-c".to_string(),
            "exec my-server --stdio".to_string(),
        ]);
        assert_eq!(sandbox_command(&mcps["inside"]), &[
            "bash".to_string(),
            "-c".to_string(),
            "exec my-server --port 3100".to_string(),
        ]);
    }

    #[test]
    fn argv_commands_are_unchanged_by_the_script_interpreter() {
        let mcps = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.agent.mcps.inside]
type = "sandbox"
command = ["npx", "@playwright/mcp@latest", "--port", "3100"]
port = 3100
"#,
        )
        .expect("settings should resolve")
        .run
        .agent
        .mcps;

        assert_eq!(sandbox_command(&mcps["inside"]), &[
            "npx".to_string(),
            "@playwright/mcp@latest".to_string(),
            "--port".to_string(),
            "3100".to_string(),
        ]);
    }

    #[test]
    fn sandbox_script_keeps_interpolation_tokens_in_source_form() {
        // Interpolation still resolves at the run boundary, not at config
        // resolution — switching the interpreter must not change that timing.
        let mcps = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.agent.mcps.inside]
type = "sandbox"
script = "exec my-server --token {{ env.MY_TOKEN }}"
port = 3100
"#,
        )
        .expect("settings should resolve")
        .run
        .agent
        .mcps;

        assert_eq!(
            sandbox_command(&mcps["inside"])[2],
            "exec my-server --token {{ env.MY_TOKEN }}"
        );
    }

    #[test]
    fn higher_layer_replaces_same_key_mcp_entry() {
        // Both layers define `[run.agent.mcps.fs]`; the higher (workflow)
        // layer's entry must win wholesale via StickyMap same-key replacement.
        let workflow = parse_settings(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
command = ["fs-server", "--workflow"]
"#,
        );
        let user = parse_settings(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
command = ["fs-server", "--user"]

[run.agent.mcps.extra]
type = "stdio"
command = ["extra-server"]
"#,
        );
        let merged = workflow.combine(user);

        let mcps = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run
            .agent
            .mcps;

        // Same-key `fs` is replaced by the higher layer; different-key `extra`
        // is additive and inherited from the lower layer.
        assert_eq!(stdio_command(&mcps["fs"]), &[
            "fs-server".to_string(),
            "--workflow".to_string()
        ],);
        assert!(mcps.contains_key("extra"));
    }

    #[test]
    fn inline_entry_with_enabled_false_is_skipped() {
        let mcps = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
command = ["fs-server"]

[run.agent.mcps.disabled]
type = "stdio"
enabled = false
command = ["never-launched"]
"#,
        )
        .expect("settings should resolve")
        .run
        .agent
        .mcps;

        assert!(mcps.contains_key("fs"));
        assert!(
            !mcps.contains_key("disabled"),
            "explicit `enabled = false` should drop the inline MCP entry"
        );
    }

    #[test]
    fn absent_enabled_keeps_inline_entry() {
        let mcps = super::workflow_settings_from_toml(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
command = ["fs-server"]
"#,
        )
        .expect("settings should resolve")
        .run
        .agent
        .mcps;

        assert!(
            mcps.contains_key("fs"),
            "an entry without `enabled` defaults to enabled"
        );
    }

    #[test]
    fn catalog_reference_resolves_from_server_catalog() {
        let settings = WorkflowSettingsBuilder::new()
            .server_manifest_defaults(RunLayer::default(), seeded_environment_catalog())
            .server_mcp_catalog(mcp_catalog())
            .workflow_toml(
                r#"
_version = 1

[run.agent.mcps.error_tracker]
id = "sentry"
"#,
            )
            .expect("settings should parse")
            .build()
            .expect("settings should resolve");

        let server = settings.run.agent.mcps["error_tracker"]
            .as_resolved()
            .expect("catalog reference should resolve to a concrete server");
        assert_eq!(server.name, "sentry");
        match &server.transport {
            McpTransport::Http { url, headers, .. } => {
                assert_eq!(url, "https://sentry.example.com/mcp");
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("{{ secrets.SENTRY_TOKEN }}")
                );
            }
            other => panic!("expected HTTP catalog transport, got {other:?}"),
        }
    }

    #[test]
    fn disabled_catalog_reference_is_skipped_without_lookup() {
        let settings = WorkflowSettingsBuilder::new()
            .server_manifest_defaults(RunLayer::default(), seeded_environment_catalog())
            .workflow_toml(
                r#"
_version = 1

[run.agent.mcps.optional]
id = "missing"
enabled = false
"#,
            )
            .expect("settings should parse")
            .build()
            .expect("disabled reference should not require a catalog entry");

        assert!(!settings.run.agent.mcps.contains_key("optional"));
    }

    #[test]
    fn missing_catalog_reference_is_a_resolve_error() {
        let err = WorkflowSettingsBuilder::new()
            .server_manifest_defaults(RunLayer::default(), seeded_environment_catalog())
            .workflow_toml(
                r#"
_version = 1

[run.agent.mcps.missing]
id = "missing"
"#,
            )
            .expect("settings should parse")
            .build()
            .expect_err("missing catalog entry should fail resolution");

        assert!(
            err.to_string().contains("unknown MCP server: missing"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn catalog_reference_serializes_without_transport_tag() {
        let settings = parse_settings(
            r#"
_version = 1

[run.agent.mcps.error_tracker]
id = "sentry"
"#,
        );
        let entry = &settings.run.unwrap().agent.unwrap().mcps["error_tracker"];
        let value = serde_json::to_value(entry).expect("MCP reference should serialize");

        assert_eq!(value, serde_json::json!({ "id": "sentry" }));
    }

    #[test]
    fn higher_layer_disable_shadows_lower_layer_entry() {
        // Lower layer enables `fs`; higher layer redefines the same key with
        // `enabled = false`. StickyMap replacement means the disabled entry
        // wins and the server is dropped from the resolved map.
        let workflow = parse_settings(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
enabled = false
command = ["fs-server"]
"#,
        );
        let user = parse_settings(
            r#"
_version = 1

[run.agent.mcps.fs]
type = "stdio"
command = ["fs-server"]
"#,
        );
        let merged = workflow.combine(user);

        let mcps = super::workflow_settings_from_layer(merged)
            .expect("merged settings should resolve")
            .run
            .agent
            .mcps;

        assert!(
            !mcps.contains_key("fs"),
            "a higher-layer `enabled = false` should shadow and disable the lower-layer entry"
        );
    }
}

#[test]
fn run_agent_backend_and_acp_resolve_and_layer() {
    let settings = workflow_settings_from_toml(
        r#"
_version = 1

[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-code-acp --verbose"

[[run.hooks]]
event = "stage_start"
prompt = "ok?"
backend = "api"

[[run.hooks]]
event = "stage_start"
agent = "enabled"
prompt = "check"
acp = { config = { command = "agent", args = ["--acp"], env = { MODE = "hook" } } }
"#,
    )
    .expect("[run.agent] backend and acp should resolve")
    .run;
    assert_eq!(settings.agent.backend, Some(AgentBackend::Acp));
    let acp = settings.agent.acp.as_ref().expect("acp");
    assert_eq!(acp.command.as_deref(), Some("claude-code-acp --verbose"));
    match settings.hooks[0].hook_type.as_ref() {
        Some(HookType::Prompt { backend, acp, .. }) => {
            assert_eq!(*backend, Some(AgentBackend::Api));
            assert!(acp.is_none());
        }
        other => panic!("expected a prompt hook, got {other:?}"),
    }
    match settings.hooks[1].hook_type.as_ref() {
        Some(HookType::Agent { acp, .. }) => {
            let config = acp
                .as_ref()
                .and_then(|acp| acp.config.as_ref())
                .expect("config");
            assert_eq!(config.command, "agent");
            assert_eq!(config.args, vec!["--acp".to_string()]);
            assert_eq!(config.env.get("MODE").map(String::as_str), Some("hook"));
        }
        other => panic!("expected an agent hook, got {other:?}"),
    }

    // A higher layer's backend wins over a lower layer's, key by key.
    let lower: SettingsLayer =
        "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"low\"\n"
            .parse()
            .expect("lower layer");
    let higher: SettingsLayer = "_version = 1\n[run.agent]\nbackend = \"api\"\n"
        .parse()
        .expect("higher layer");
    let merged = Combine::combine(higher, lower);
    let settings = workflow_settings_from_layer(merged)
        .expect("merged layers resolve")
        .run;
    assert_eq!(settings.agent.backend, Some(AgentBackend::Api));
    assert_eq!(
        settings.agent.acp.and_then(|acp| acp.command).as_deref(),
        Some("low")
    );

    // Serialized back to TOML (the settings layer Petri reads), the keys
    // survive.
    let layer: SettingsLayer =
        "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"agent\"\n"
            .parse()
            .expect("layer");
    let text = toml::to_string(&layer).expect("serializes");
    assert!(text.contains("backend = \"acp\""), "{text}");
    assert!(text.contains("command = \"agent\""), "{text}");
}

/// `[run.agent.acp]` merges by field across layers: a project or workflow
/// can set `fabro_mcp` or `read_only_mode` alone and keep the agent a lower
/// layer names, and a layer that names an agent replaces the agent below
/// it whole (`command` and `config` together).
#[test]
fn run_agent_acp_layers_by_field_with_the_agent_as_one_unit() {
    let merge = |higher: &str, lower: &str| {
        let higher: SettingsLayer = format!("_version = 1\n{higher}").parse().expect("higher");
        let lower: SettingsLayer = format!("_version = 1\n{lower}").parse().expect("lower");
        workflow_settings_from_layer(Combine::combine(higher, lower))
            .expect("merged layers resolve")
            .run
            .agent
            .acp
            .expect("an acp table")
    };

    let acp = merge(
        "[run.agent.acp]\nfabro_mcp = \"stdio\"\n",
        "[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"agent\"\nread_only_mode = \"plan\"\nfabro_mcp = \"http\"\n",
    );
    assert_eq!(acp.command.as_deref(), Some("agent"));
    assert_eq!(acp.read_only_mode.as_deref(), Some("plan"));
    assert_eq!(acp.fabro_mcp, Some(FabroMcpMode::Stdio));

    let acp = merge(
        "[run.agent.acp]\nconfig = { command = \"other\" }\n",
        "[run.agent.acp]\ncommand = \"agent\"\nread_only_mode = \"plan\"\n",
    );
    assert_eq!(acp.command, None, "the higher agent replaces the lower one");
    assert_eq!(
        acp.config.map(|config| config.command).as_deref(),
        Some("other")
    );
    assert_eq!(acp.read_only_mode.as_deref(), Some("plan"));

    // A table that names no agent resolves: the run has no agent of its own,
    // so Ask Fabro stays on the API.
    let settings = workflow_settings_from_toml(
        "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\nfabro_mcp = \"off\"\n",
    )
    .expect("a table with only fabro_mcp resolves")
    .run;
    let acp = settings.agent.acp.as_ref().expect("acp");
    assert!(!acp.names_agent());
    assert_eq!(settings.agent.ask_fabro_backend(), AgentBackend::Api);
}

#[test]
fn run_agent_acp_and_hook_backends_are_validated() {
    for (source, path) in [
        (
            "[run.agent.acp]\ncommand = \"a\"\nconfig = { command = \"b\" }\n",
            "run.agent.acp",
        ),
        ("[run.agent.acp]\ncommand = \"  \"\n", "run.agent.acp"),
        (
            "[run.agent.acp]\nconfig = { command = \"\" }\n",
            "run.agent.acp",
        ),
        (
            "[[run.hooks]]\nevent = \"stage_start\"\nscript = \"true\"\nbackend = \"acp\"\n",
            "run.hooks[0]",
        ),
        (
            "[[run.hooks]]\nevent = \"stage_start\"\nprompt = \"ok?\"\nacp = { command = \"'unbalanced\" }\n",
            "run.hooks[0].acp",
        ),
    ] {
        let error = workflow_settings_from_toml(&format!("_version = 1\n{source}"))
            .expect_err("invalid ACP settings should not resolve");
        let crate::Error::Resolve { errors, .. } = error else {
            panic!("expected resolve errors for {source}");
        };
        assert!(
            errors.iter().any(|error| matches!(
                error,
                crate::ResolveError::Invalid { path: p, .. } if p == path
            )),
            "{source}: {errors:?}"
        );
    }
    assert!(
        "_version = 1\n[run.agent]\nbackend = \"cli\"\n"
            .parse::<SettingsLayer>()
            .is_err(),
        "an unknown backend does not parse"
    );
}

#[test]
fn run_agent_acp_fabro_mcp_resolves_only_on_the_run_agent() {
    for (value, mode) in [
        ("auto", FabroMcpMode::Auto),
        ("http", FabroMcpMode::Http),
        ("stdio", FabroMcpMode::Stdio),
        ("off", FabroMcpMode::Off),
    ] {
        let settings = workflow_settings_from_toml(&format!(
            "_version = 1\n[run.agent]\nbackend = \"acp\"\nfabro_tools = true\n[run.agent.acp]\ncommand = \"agent\"\nfabro_mcp = \"{value}\"\n"
        ))
        .expect("fabro_mcp on [run.agent.acp] should resolve")
        .run;
        assert_eq!(
            settings.agent.acp.as_ref().and_then(|acp| acp.fabro_mcp),
            Some(mode)
        );
    }
    assert!(
        "_version = 1\n[run.agent.acp]\ncommand = \"a\"\nfabro_mcp = \"always\"\n"
            .parse::<SettingsLayer>()
            .is_err(),
        "an unknown mode does not parse"
    );
    let error = workflow_settings_from_toml(
        "_version = 1\n[[run.hooks]]\nevent = \"stage_start\"\nprompt = \"ok?\"\nacp = { command = \"a\", fabro_mcp = \"http\" }\n",
    )
    .expect_err("fabro_mcp on a hook should not resolve");
    let crate::Error::Resolve { errors, .. } = error else {
        panic!("expected resolve errors");
    };
    assert!(
        errors.iter().any(|error| matches!(
            error,
            crate::ResolveError::Invalid { path, .. } if path == "run.hooks[0].acp.fabro_mcp"
        )),
        "{errors:?}"
    );
}

#[test]
fn run_agent_acp_read_only_mode_resolves_only_on_the_run_agent() {
    let settings = workflow_settings_from_toml(
        "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"agent\"\nread_only_mode = \"plan\"\n",
    )
    .expect("read_only_mode on [run.agent.acp] should resolve")
    .run;
    assert_eq!(
        settings
            .agent
            .acp
            .as_ref()
            .and_then(|acp| acp.read_only_mode.as_deref()),
        Some("plan")
    );

    for (source, path) in [
        (
            "[run.agent.acp]\ncommand = \"a\"\nread_only_mode = \" \"\n",
            "run.agent.acp.read_only_mode",
        ),
        (
            "[[run.hooks]]\nevent = \"stage_start\"\nprompt = \"ok?\"\nacp = { command = \"a\", read_only_mode = \"plan\" }\n",
            "run.hooks[0].acp.read_only_mode",
        ),
    ] {
        let error = workflow_settings_from_toml(&format!("_version = 1\n{source}"))
            .expect_err("misplaced read_only_mode should not resolve");
        let crate::Error::Resolve { errors, .. } = error else {
            panic!("expected resolve errors for {source}");
        };
        assert!(
            errors.iter().any(|error| matches!(
                error,
                crate::ResolveError::Invalid { path: p, .. } if p == path
            )),
            "{source}: {errors:?}"
        );
    }
}

/// `fabro doctor`'s run settings: the project's `.fabro/project.toml` sits
/// above the settings file, field by field in `[run.agent.acp]`.
#[expect(
    clippy::disallowed_methods,
    reason = "test stages two small settings files with sync std::fs"
)]
#[test]
fn run_settings_with_a_project_layer_the_project_above_the_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.toml");
    std::fs::write(
        &settings,
        "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"agent\"\n",
    )
    .unwrap();
    let project = dir.path().join("project.toml");
    std::fs::write(
        &project,
        "_version = 1\n[run.agent.acp]\nfabro_mcp = \"off\"\n",
    )
    .unwrap();
    let run = crate::RunSettingsBuilder::load_with_project(
        Some(&settings),
        Some(&project),
        super::seeded_environment_catalog(),
    )
    .expect("the layers resolve");
    let acp = run.agent.acp.expect("acp");
    assert_eq!(acp.command.as_deref(), Some("agent"));
    assert_eq!(acp.fabro_mcp, Some(FabroMcpMode::Off));

    let run = crate::RunSettingsBuilder::load_with_project(
        Some(&settings),
        None,
        super::seeded_environment_catalog(),
    )
    .expect("the settings file alone resolves");
    assert_eq!(run.agent.acp.and_then(|acp| acp.fabro_mcp), None);
}

mod acp_agent_catalog {
    use std::collections::{BTreeMap, HashMap};

    use fabro_types::settings::run::{AcpAgentCatalogEntry, AcpStdioConfig, HookType};

    use crate::layers::Combine;
    use crate::tests::seeded_environment_catalog;
    use crate::{ResolveError, RunLayer, SettingsLayer, WorkflowSettingsBuilder};

    fn catalog() -> HashMap<String, AcpAgentCatalogEntry> {
        HashMap::from([("claude".to_string(), AcpAgentCatalogEntry {
            config:           AcpStdioConfig {
                command: "claude-agent-acp".to_string(),
                args:    vec!["--stdio".to_string()],
                env:     BTreeMap::from([("KEY".to_string(), "value".to_string())]),
            },
            model:            Some("opus".to_string()),
            reasoning_effort: Some("high".to_string()),
            read_only_mode:   Some("plan".to_string()),
            credential_env:   vec!["CLAUDE_CODE_OAUTH_TOKEN".to_string()],
        })])
    }

    fn builder() -> WorkflowSettingsBuilder {
        WorkflowSettingsBuilder::new()
            .server_manifest_defaults(RunLayer::default(), seeded_environment_catalog())
    }

    fn invalid_paths(errors: &crate::ResolveErrors) -> Vec<(String, String)> {
        errors
            .iter()
            .filter_map(|error| match error {
                ResolveError::Invalid { path, reason } => Some((path.clone(), reason.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_id_becomes_the_catalog_agents_launch_and_defaults() {
        let settings = builder()
            .server_acp_agent_catalog(catalog())
            .workflow_toml(
                "_version = 1\n[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\nid = \"claude\"\n",
            )
            .expect("settings parse")
            .build()
            .expect("settings resolve");
        let acp = settings.run.agent.acp.expect("acp");
        assert_eq!(acp.id, None, "no id survives resolution");
        assert_eq!(
            acp.catalog_id.as_deref(),
            Some("claude"),
            "the agent it named"
        );
        assert_eq!(acp.command, None);
        let config = acp.config.expect("the catalog launch");
        assert_eq!(config.command, "claude-agent-acp");
        assert_eq!(config.args, ["--stdio"]);
        assert_eq!(config.env["KEY"], "value");
        assert!(
            !config.env.contains_key("CLAUDE_CODE_OAUTH_TOKEN"),
            "a slot is not copied: it holds no value here"
        );
        assert_eq!(acp.model.as_deref(), Some("opus"));
        assert_eq!(acp.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(acp.read_only_mode.as_deref(), Some("plan"));
    }

    #[test]
    fn values_written_beside_the_id_override_the_catalog_defaults() {
        let settings = builder()
            .server_acp_agent_catalog(catalog())
            .workflow_toml(
                "_version = 1\n[run.agent.acp]\nid = \"claude\"\nmodel = \"sonnet\"\n\
                 read_only_mode = \"ask\"\n",
            )
            .expect("settings parse")
            .build()
            .expect("settings resolve");
        let acp = settings.run.agent.acp.expect("acp");
        assert_eq!(acp.model.as_deref(), Some("sonnet"));
        assert_eq!(acp.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(acp.read_only_mode.as_deref(), Some("ask"));
    }

    #[test]
    fn an_unknown_id_or_no_catalog_is_a_resolve_error_at_the_id() {
        for with_catalog in [true, false] {
            let builder = if with_catalog {
                builder().server_acp_agent_catalog(catalog())
            } else {
                builder()
            };
            let errors = builder
                .workflow_toml("_version = 1\n[run.agent.acp]\nid = \"gemini\"\n")
                .expect("settings parse")
                .build()
                .expect_err("an unknown id does not resolve");
            assert_eq!(invalid_paths(&errors), [(
                "run.agent.acp.id".to_string(),
                "unknown ACP agent: gemini".to_string()
            )]);
        }
    }

    #[test]
    fn exactly_one_of_command_config_and_id_names_the_agent() {
        for source in [
            "[run.agent.acp]\nid = \"claude\"\ncommand = \"agent\"\n",
            "[run.agent.acp]\nid = \"claude\"\nconfig = { command = \"agent\" }\n",
            "[run.agent.acp]\nid = \" \"\n",
        ] {
            let errors = builder()
                .server_acp_agent_catalog(catalog())
                .workflow_toml(&format!("_version = 1\n{source}"))
                .expect("settings parse")
                .build()
                .expect_err("more than one agent does not resolve");
            assert!(
                invalid_paths(&errors)
                    .iter()
                    .any(|(path, _)| path == "run.agent.acp"),
                "{source}: {errors:?}"
            );
        }
    }

    #[test]
    fn a_hooks_id_resolves_against_the_catalog_too() {
        let source = "_version = 1\n[[run.hooks]]\nevent = \"stage_start\"\nprompt = \"ok?\"\n\
                      backend = \"acp\"\nacp = { id = \"claude\", reasoning_effort = \"low\" }\n";
        let settings = builder()
            .server_acp_agent_catalog(catalog())
            .workflow_toml(source)
            .expect("settings parse")
            .build()
            .expect("settings resolve");
        let Some(HookType::Prompt { acp: Some(acp), .. }) = &settings.run.hooks[0].hook_type else {
            panic!("a prompt hook with an agent");
        };
        assert_eq!(acp.id, None);
        assert_eq!(
            acp.config.as_ref().map(|config| config.command.as_str()),
            Some("claude-agent-acp")
        );
        assert_eq!(acp.model.as_deref(), Some("opus"));
        assert_eq!(acp.reasoning_effort.as_deref(), Some("low"));

        let errors = builder()
            .workflow_toml(source)
            .expect("settings parse")
            .build()
            .expect_err("no catalog");
        assert_eq!(invalid_paths(&errors)[0].0, "run.hooks[0].acp.id");
    }

    #[test]
    fn layers_merge_the_id_as_the_agent_and_the_defaults_with_their_agent() {
        let merge = |higher: &str, lower: &str| {
            let higher: SettingsLayer = format!("_version = 1\n{higher}").parse().expect("higher");
            let lower: SettingsLayer = format!("_version = 1\n{lower}").parse().expect("lower");
            Combine::combine(higher, lower)
                .run
                .and_then(|run| run.agent)
                .and_then(|agent| agent.acp)
                .expect("an acp table")
        };
        // A layer that names no agent sets the defaults of the agent below.
        let acp = merge(
            "[run.agent.acp]\nmodel = \"sonnet\"\n",
            "[run.agent.acp]\nid = \"claude\"\nmodel = \"opus\"\nreasoning_effort = \"high\"\n",
        );
        assert_eq!(acp.id.as_deref(), Some("claude"));
        assert_eq!(acp.model.as_deref(), Some("sonnet"));
        assert_eq!(acp.reasoning_effort.as_deref(), Some("high"));
        // A layer that names an agent leaves the lower agent's defaults behind.
        let acp = merge(
            "[run.agent.acp]\ncommand = \"other\"\n",
            "[run.agent.acp]\nid = \"claude\"\nmodel = \"opus\"\nfabro_mcp = \"off\"\n",
        );
        assert_eq!(acp.id, None);
        assert_eq!(acp.command.as_deref(), Some("other"));
        assert_eq!(acp.model, None);
        assert!(acp.fabro_mcp.is_some(), "fabro_mcp still merges by field");
    }
}

fn boat_settings(environment: &str) -> crate::Result<fabro_types::WorkflowSettings> {
    workflow_settings_from_toml_with_catalog(
        r#"
_version = 1

[run.environment]
id = "boat"
"#,
        &format!("[environments.boat]\nprovider = \"boat\"\n{environment}"),
    )
}

fn expect_refused(result: crate::Result<fabro_types::WorkflowSettings>, path: &str, text: &str) {
    let message = result.expect_err("settings should be refused").to_string();
    assert!(
        message.contains(path) && message.contains(text),
        "expected {path} ({text}), got: {message}"
    );
}

#[test]
fn boat_accepts_each_size_a_snapshot_and_a_bootstrap() {
    for size in ["small", "default", "large", "xlarge"] {
        let settings = boat_settings(&format!(
            "[environments.boat.resources]\nsize = \"{size}\"\n"
        ))
        .expect("a Boat size should resolve");
        assert_eq!(
            settings.run.environment.resources.size.as_deref(),
            Some(size)
        );
    }

    let settings = boat_settings(
        r#"
[environments.boat.image]
snapshot = "snap_0123"

[environments.boat.image.bootstrap]
path = "tools/prepare.sh"
"#,
    )
    .expect("a snapshot and a bootstrap path resolve on Boat");
    let environment = &settings.run.environment;
    assert_eq!(environment.image.snapshot.as_deref(), Some("snap_0123"));
    let bootstrap = environment.bootstrap().expect("bootstrap is on");
    assert_eq!(bootstrap.path, "tools/prepare.sh");
    assert_eq!(bootstrap.timeout.as_std().as_secs(), 20 * 60);
}

#[test]
fn boat_bootstraps_by_default_and_can_turn_it_off() {
    let settings = boat_settings("").expect("a bare Boat environment resolves");
    let bootstrap = settings
        .run
        .environment
        .bootstrap()
        .expect("Boat bootstraps by default");
    assert!(bootstrap.enabled);
    assert_eq!(bootstrap.path, ".fabro/sandbox/bootstrap.sh");
    assert_eq!(settings.run.environment.image.bootstrap, None);

    let settings = boat_settings("[environments.boat.image.bootstrap]\nenabled = false\n")
        .expect("turning the bootstrap off resolves");
    assert_eq!(settings.run.environment.bootstrap(), None);
}

#[test]
fn boat_fits_a_size_to_cpu_and_refuses_what_no_size_fits() {
    let settings = boat_settings("[environments.boat.resources]\ncpu = 6\n")
        .expect("cpu = 6 resolves on Boat");
    let choice = choose_boat_size(&settings.run.environment.resources).expect("a size fits");
    assert_eq!(choice.size.name, "large");
    assert!(choice.fitted, "preflight notes a fitted size");

    expect_refused(
        boat_settings("[environments.boat.resources]\nsize = \"huge\"\n"),
        "run.environment.resources.size",
        "no size \"huge\"",
    );
    expect_refused(
        boat_settings("[environments.boat.resources]\nsize = \"small\"\ndisk = \"100GB\"\n"),
        "run.environment.resources.disk",
        "51 GB of disk",
    );
    expect_refused(
        boat_settings("[environments.boat.resources]\ncpu = 64\n"),
        "run.environment.resources.cpu",
        "no Boat size",
    );
}

#[test]
fn boat_refuses_docker_images_and_bootstrap_paths_outside_the_workspace() {
    expect_refused(
        boat_settings("[environments.boat.image]\ndocker = \"ubuntu:24.04\"\n"),
        "run.environment.image",
        "do not run Docker images",
    );
    expect_refused(
        boat_settings("[environments.boat.image.bootstrap]\npath = \"../outside.sh\"\n"),
        "run.environment.image.bootstrap.path",
        "relative to the workspace",
    );
    expect_refused(
        boat_settings("[environments.boat.image.bootstrap]\npath = \"/etc/profile\"\n"),
        "run.environment.image.bootstrap.path",
        "relative to the workspace",
    );
}

#[test]
fn other_providers_refuse_boat_settings() {
    for provider in ["docker", "daytona"] {
        for (table, field) in [
            (
                "[environments.locked.resources]\nsize = \"large\"\n",
                "resources.size",
            ),
            (
                "[environments.locked.image]\nsnapshot = \"snap\"\n",
                "image.snapshot",
            ),
            (
                "[environments.locked.image.bootstrap]\nenabled = true\n",
                "image.bootstrap",
            ),
        ] {
            let result = workflow_settings_from_toml_with_catalog(
                r#"
_version = 1

[run.environment]
id = "locked"
"#,
                &format!("[environments.locked]\nprovider = \"{provider}\"\n{table}"),
            );
            expect_refused(
                result,
                &format!("run.environment.{field}"),
                "applies to boat environments only",
            );
        }
    }
}
