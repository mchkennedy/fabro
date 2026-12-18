#![expect(
    clippy::disallowed_methods,
    reason = "sync test fixture setup; not on a Tokio path"
)]

use fabro_types::PermissionLevel;
use fabro_types::settings::cli::{CliTargetSettings, OutputFormat, OutputVerbosity};
use temp_env::with_var;

use crate::{SettingsLayer, UserSettingsBuilder};

#[test]
fn resolves_cli_defaults_from_empty_settings() {
    let settings = SettingsLayer::default();

    let cli = UserSettingsBuilder::from_layer(&settings)
        .expect("empty settings should resolve")
        .cli;

    assert!(cli.target.is_none());
    assert_eq!(cli.output.format, OutputFormat::Text);
    assert_eq!(cli.output.verbosity, OutputVerbosity::Normal);
    assert!(!cli.exec.prevent_idle_sleep);
    assert!(cli.updates.check);
    assert!(cli.logging.level.is_none());
}

#[test]
fn user_settings_from_layer_matches_namespace_resolvers() {
    let user_settings = fabro_config::UserSettingsBuilder::from_toml(
        r#"
_version = 1

[cli.target]
type = "http"
url = "https://config.example.com"
"#,
    )
    .expect("user settings should resolve");

    assert_eq!(
        user_settings.cli.target,
        Some(CliTargetSettings::Http {
            url: "https://config.example.com".to_string(),
        })
    );
}

#[test]
fn user_settings_resolve_reads_default_settings_from_fabro_home() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("settings.toml"),
        r#"
_version = 1

[cli.output]
verbosity = "verbose"
"#,
    )
    .unwrap();

    with_var("FABRO_HOME", Some(home.path()), || {
        let user_settings = fabro_config::UserSettingsBuilder::load_default()
            .expect("user settings should resolve");
        assert_eq!(user_settings.cli.output.verbosity, OutputVerbosity::Verbose);
    });
}

#[test]
fn user_settings_resolve_returns_defaults_when_default_settings_file_is_missing() {
    let home = tempfile::tempdir().unwrap();

    with_var("FABRO_HOME", Some(home.path()), || {
        let user_settings = fabro_config::UserSettingsBuilder::load_default()
            .expect("user settings should resolve");
        assert_eq!(user_settings.cli.output.format, OutputFormat::Text);
        assert_eq!(user_settings.cli.output.verbosity, OutputVerbosity::Normal);
    });
}

#[test]
fn resolves_cli_target_exec_and_output_settings() {
    let cli = UserSettingsBuilder::from_toml(
        r#"
_version = 1

[cli.target]
type = "http"
url = "https://config.example.com"

[cli.exec]
prevent_idle_sleep = true

[cli.exec.model]
provider = "openai"
name = "gpt-5"

[cli.exec.agent]
permissions = "read-only"

[cli.exec.agent.mcps.fs]
type = "stdio"
command = ["echo", "cli"]

[cli.output]
format = "json"
verbosity = "verbose"

[cli.updates]
check = false

[cli.logging]
level = "debug"
"#,
    )
    .expect("cli settings should resolve")
    .cli;

    let CliTargetSettings::Http { url } = cli.target.expect("target") else {
        panic!("expected http target");
    };
    assert_eq!(url, "https://config.example.com");

    assert!(cli.exec.prevent_idle_sleep);
    assert_eq!(cli.exec.model.provider.as_deref(), Some("openai"));
    assert_eq!(cli.exec.model.name.as_deref(), Some("gpt-5"));
    assert_eq!(cli.exec.agent.permissions, Some(PermissionLevel::ReadOnly));
    assert_eq!(cli.exec.agent.mcps.as_ref().unwrap()["fs"].name, "fs");
    assert_eq!(cli.output.format, OutputFormat::Json);
    assert_eq!(cli.output.verbosity, OutputVerbosity::Verbose);
    assert!(!cli.updates.check);
    assert_eq!(cli.logging.level.as_deref(), Some("debug"));
}

#[test]
fn cli_exec_inline_mcp_with_enabled_false_is_skipped() {
    let cli = UserSettingsBuilder::from_toml(
        r#"
_version = 1

[cli.exec.agent.mcps.fs]
type = "stdio"
command = ["echo", "cli"]

[cli.exec.agent.mcps.disabled]
type = "stdio"
enabled = false
command = ["never-launched"]
"#,
    )
    .expect("cli settings should resolve")
    .cli;

    let mcps = cli
        .exec
        .agent
        .mcps
        .as_ref()
        .expect("cli MCP table should be marked configured");
    assert!(mcps.contains_key("fs"));
    assert!(
        !mcps.contains_key("disabled"),
        "explicit `enabled = false` should drop the inline cli.exec MCP entry"
    );
}

#[test]
fn cli_exec_all_disabled_mcps_preserves_configured_empty_set() {
    let cli = UserSettingsBuilder::from_toml(
        r#"
_version = 1

[cli.exec.agent.mcps.disabled]
type = "stdio"
enabled = false
command = ["never-launched"]
"#,
    )
    .expect("cli settings should resolve")
    .cli;

    let mcps = cli
        .exec
        .agent
        .mcps
        .expect("cli MCP table should be marked configured");
    assert!(mcps.is_empty());
}

#[test]
fn cli_exec_agent_backend_and_acp_resolve_and_are_validated() {
    let cli = UserSettingsBuilder::from_toml(
        "_version = 1\n[cli.exec.agent]\nbackend = \"acp\"\n[cli.exec.agent.acp]\ncommand = \"agent --acp\"\n",
    )
    .expect("cli.exec.agent backend and acp should resolve")
    .cli;
    assert_eq!(cli.exec.agent.backend, Some(fabro_types::AgentBackend::Acp));
    assert_eq!(
        cli.exec
            .agent
            .acp
            .as_ref()
            .and_then(|acp| acp.command.as_deref()),
        Some("agent --acp")
    );
    let acp = UserSettingsBuilder::from_toml(
        "_version = 1\n[cli.exec.agent.acp]\ncommand = \"a\"\nmodel = \"opus\"\nreasoning_effort = \"high\"\n",
    )
    .expect("the agent's defaults resolve")
    .cli
    .exec
    .agent
    .acp
    .expect("acp");
    assert_eq!(acp.model.as_deref(), Some("opus"));
    assert_eq!(acp.reasoning_effort.as_deref(), Some("high"));

    for source in [
        "[cli.exec.agent.acp]\ncommand = \"'unbalanced\"\n",
        "[cli.exec.agent.acp]\ncommand = \"a\"\nread_only_mode = \"plan\"\n",
        "[cli.exec.agent.acp]\ncommand = \"a\"\nfabro_mcp = \"http\"\n",
        // `fabro exec` has no server catalog: an id is an unknown agent.
        "[cli.exec.agent.acp]\nid = \"claude\"\n",
        "[cli.exec.agent.acp]\ncommand = \"a\"\nmodel = \" \"\n",
    ] {
        assert!(
            UserSettingsBuilder::from_toml(&format!("_version = 1\n{source}")).is_err(),
            "{source}"
        );
    }
}
