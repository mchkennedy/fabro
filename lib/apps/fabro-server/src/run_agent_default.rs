//! The server's default run agent: the backend runs use when the project and
//! workflow name none, and the ACP agent they run on `acp`.
//!
//! `settings.toml` gives it as `[run.agent] backend` and `[run.agent.acp]`.
//! The web UI may store another (`fabro_acp_agent_store::AcpAgentStore`); the
//! stored value is laid over the file's `[run]` defaults by [`overlay`], which
//! `AppState::manifest_run_defaults` applies on every read. Project and
//! workflow layers still win over the result, as they do over the file.

use std::collections::HashMap;

use fabro_acp::AcpCommand;
use fabro_config::{McpEntryLayer, RunAgentLayer, RunLayer};
use fabro_types::settings::run::AcpAgentSettings;
use fabro_types::{AcpAgentId, AgentBackend, McpServerId, RunAgentDefaultSetting};

/// `file` with the stored default run agent laid over `[run.agent]`: the
/// stored backend replaces the file's, and a stored agent replaces the agent
/// `[run.agent.acp]` names with `id = "<agent>"`. The file's inline agent
/// (`command`, `config`), its defaults (`model`, `reasoning_effort`) and its
/// `read_only_mode` belong to the agent the file named and are dropped with
/// it; the file's `fabro_mcp` is about how Fabro's tools reach whichever
/// agent runs, and is kept. With no stored agent (the `api` backend alone)
/// the file's `[run.agent.acp]` table is left as written.
pub(crate) fn overlay(file: &RunLayer, stored: &RunAgentDefaultSetting) -> RunLayer {
    let mut run = file.clone();
    let agent = run.agent.get_or_insert_with(RunAgentLayer::default);
    agent.backend = Some(stored.backend);
    if let Some(id) = &stored.acp_agent_id {
        agent.acp = Some(AcpAgentSettings {
            id: Some(id.as_str().into()),
            fabro_mcp: agent.acp.as_ref().and_then(|acp| acp.fabro_mcp),
            ..AcpAgentSettings::default()
        });
    }
    run
}

/// Replace `file`'s inline `[run.agent.acp]` command/config with a catalog
/// reference to the reconciled `acp_agent_id`, keeping `file`'s `backend` and
/// `fabro_mcp`. That way edits made to the reconciled agent in the web UI
/// (model, effort, read-only mode, command) take effect on runs.
pub(crate) fn overlay_reconciled_acp_id(file: &RunLayer, id: &AcpAgentId) -> RunLayer {
    let mut run = file.clone();
    let agent = run.agent.get_or_insert_with(RunAgentLayer::default);
    agent.acp = Some(AcpAgentSettings {
        id: Some(id.as_str().into()),
        fabro_mcp: agent.acp.as_ref().and_then(|acp| acp.fabro_mcp),
        ..AcpAgentSettings::default()
    });
    run
}

/// Replace inline `[run.agent.mcps.<name>]` entries that were reconciled into
/// the SQLite catalog with catalog references so edits made in the web UI take
/// effect on runs.
pub(crate) fn overlay_reconciled_mcps(
    file: &mut RunLayer,
    reconciled_mcps: &HashMap<String, McpServerId>,
    exists: impl Fn(&McpServerId) -> bool,
) {
    if reconciled_mcps.is_empty() {
        return;
    }
    let Some(agent) = file.agent.as_mut() else {
        return;
    };
    for (name, id) in reconciled_mcps {
        if exists(id) && agent.mcps.contains_key(name) {
            agent.mcps.insert(name.clone(), McpEntryLayer::Reference {
                id:      id.to_string(),
                enabled: Some(true),
            });
        }
    }
}

/// What `settings.toml` (and the built-in default, the API) gives as the
/// default run agent, for display when nothing is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRunAgentDefault {
    pub(crate) backend:      AgentBackend,
    /// The catalog agent the file names with `id`.
    pub(crate) acp_agent_id: Option<String>,
    /// The command line of the agent the file names inline.
    pub(crate) acp_command:  Option<String>,
}

pub(crate) fn file_default(file: &RunLayer) -> FileRunAgentDefault {
    let agent = file.agent.as_ref();
    let acp = agent.and_then(|agent| agent.acp.as_ref());
    FileRunAgentDefault {
        backend:      agent.and_then(|agent| agent.backend).unwrap_or_default(),
        acp_agent_id: acp.and_then(|acp| acp.id.clone()).map(String::from),
        acp_command:  acp.and_then(inline_command),
    }
}

/// The inline agent's command line: `command` as written, or the `config`'s
/// program and arguments shell-quoted. Its environment is not shown.
fn inline_command(acp: &AcpAgentSettings) -> Option<String> {
    if let Some(command) = &acp.command {
        return Some(command.clone());
    }
    let config = acp.config.as_ref()?;
    Some(
        AcpCommand {
            program: config.command.clone(),
            args: config.args.clone(),
            ..AcpCommand::default()
        }
        .display_name(),
    )
}

#[cfg(test)]
mod tests {
    use fabro_types::AcpAgentId;
    use fabro_types::settings::run::FabroMcpMode;

    use super::*;

    fn run_layer(source: &str) -> RunLayer {
        format!("_version = 1\n{source}")
            .parse::<fabro_config::SettingsLayer>()
            .expect("settings parse")
            .run
            .unwrap_or_default()
    }

    fn stored(backend: AgentBackend, id: Option<&str>) -> RunAgentDefaultSetting {
        RunAgentDefaultSetting {
            backend,
            acp_agent_id: id.map(|id| AcpAgentId::new(id).unwrap()),
        }
    }

    #[test]
    fn a_stored_agent_replaces_the_files_agent_and_keeps_its_fabro_mcp() {
        let file = run_layer(
            "[run.agent]\nbackend = \"api\"\nfabro_tools = true\n[run.agent.acp]\n\
             command = \"file-agent --acp\"\nmodel = \"file-model\"\nreasoning_effort = \"low\"\n\
             read_only_mode = \"plan\"\nfabro_mcp = \"stdio\"\n[run.model]\nname = \"gpt\"\n",
        );
        let run = overlay(&file, &stored(AgentBackend::Acp, Some("claude")));
        let agent = run.agent.as_ref().expect("agent");
        assert_eq!(agent.backend, Some(AgentBackend::Acp));
        assert_eq!(
            agent.fabro_tools,
            Some(true),
            "the rest of the table is kept"
        );
        assert_eq!(
            agent.acp,
            Some(AcpAgentSettings {
                id: Some("claude".into()),
                fabro_mcp: Some(FabroMcpMode::Stdio),
                ..AcpAgentSettings::default()
            })
        );
        assert_eq!(run.model, file.model, "the rest of [run] is untouched");
    }

    #[test]
    fn a_stored_backend_alone_leaves_the_files_agent_table() {
        let file = run_layer("[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"a\"\n");
        let run = overlay(&file, &stored(AgentBackend::Api, None));
        let agent = run.agent.expect("agent");
        assert_eq!(agent.backend, Some(AgentBackend::Api));
        assert_eq!(agent.acp.and_then(|acp| acp.command).as_deref(), Some("a"));
    }

    #[test]
    fn a_file_with_no_agent_table_gets_one() {
        let run = overlay(
            &RunLayer::default(),
            &stored(AgentBackend::Acp, Some("claude")),
        );
        let agent = run.agent.expect("agent");
        assert_eq!(agent.backend, Some(AgentBackend::Acp));
        assert_eq!(agent.acp.and_then(|acp| acp.id).as_deref(), Some("claude"));
    }

    #[test]
    fn the_file_default_names_its_backend_and_its_agent_for_display() {
        assert_eq!(file_default(&RunLayer::default()), FileRunAgentDefault {
            backend:      AgentBackend::Api,
            acp_agent_id: None,
            acp_command:  None,
        });
        let line = run_layer(
            "[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"agent --acp\"\n",
        );
        assert_eq!(file_default(&line), FileRunAgentDefault {
            backend:      AgentBackend::Acp,
            acp_agent_id: None,
            acp_command:  Some("agent --acp".to_string()),
        });
        let config = run_layer(
            "[run.agent.acp]\nconfig = { command = \"agent\", args = [\"--mode\", \"two words\"], env = { KEY = \"secret\" } }\n",
        );
        let shown = file_default(&config);
        assert_eq!(
            shown.acp_command.as_deref(),
            Some("agent --mode 'two words'")
        );
        assert!(!format!("{shown:?}").contains("secret"));
        let by_id = run_layer("[run.agent.acp]\nid = \"claude\"\n");
        assert_eq!(file_default(&by_id).acp_agent_id.as_deref(), Some("claude"));
        assert_eq!(file_default(&by_id).acp_command, None);
    }
}
