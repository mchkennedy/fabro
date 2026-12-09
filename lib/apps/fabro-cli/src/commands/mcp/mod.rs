use std::fmt::Write as _;

use anyhow::{Context as _, Result};
use fabro_static::EnvVars;
use fabro_types::RunId;

use crate::args::{
    McpAgent, McpCommand, McpConfigArgs, McpInitArgs, McpNamespace, McpStartArgs,
    ServerConnectionArgs,
};
use crate::command_context::CommandContext;
use crate::server_client;

pub(crate) async fn dispatch(ns: McpNamespace, base_ctx: &CommandContext) -> Result<()> {
    match ns.command {
        McpCommand::Start(args) => match &args.run {
            Some(run_id) => fabro_mcp_server::bridge(bridge_settings(&args, run_id)?).await,
            None => fabro_mcp_server::start(server_settings(base_ctx, &args.connection)?).await,
        },
        McpCommand::Config(args) => {
            let json = fabro_mcp_server::config_json(&config_settings(&args))?;
            let _ = write!(base_ctx.printer().stdout_important(), "{json}");
            Ok(())
        }
        McpCommand::Init(args) => {
            fabro_mcp_server::init_agent(&init_settings(&args)?)?;
            Ok(())
        }
    }
}

fn server_settings(
    base_ctx: &CommandContext,
    connection: &ServerConnectionArgs,
) -> Result<fabro_mcp_server::FabroMcpServerSettings> {
    let connection_ctx = base_ctx.with_connection(connection)?;
    let target = connection.target.clone();
    let user_settings = connection_ctx.user_settings().clone();
    let storage_dir = connection_ctx.storage_dir().to_path_buf();
    let base_config_path = connection_ctx.base_config_path().to_path_buf();
    let client_factory: fabro_mcp_server::FabroClientFactory = std::sync::Arc::new(move || {
        let target = target.clone();
        let user_settings = user_settings.clone();
        let storage_dir = storage_dir.clone();
        let base_config_path = base_config_path.clone();
        let future: fabro_mcp_server::FabroClientFuture = Box::pin(async move {
            server_client::connect_server_with_settings(
                &target,
                &user_settings,
                &storage_dir,
                &base_config_path,
            )
            .await
        });
        future
    });
    Ok(fabro_mcp_server::FabroMcpServerSettings { client_factory })
}

/// The run bridge: the server `--server` names and the run's MCP token from
/// `FABRO_MCP_TOKEN`; the user's own settings and credentials play no part.
fn bridge_settings(
    args: &McpStartArgs,
    run_id: &RunId,
) -> Result<fabro_mcp_server::BridgeSettings> {
    let token = crate::process_env_var(EnvVars::FABRO_MCP_TOKEN)
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .context("`fabro mcp start --run` needs the run's MCP token in FABRO_MCP_TOKEN")?;
    let server = args
        .connection
        .target
        .server
        .as_deref()
        .context("`fabro mcp start --run` needs `--server`")?
        .parse()?;
    Ok(fabro_mcp_server::BridgeSettings {
        server,
        run_id: run_id.to_string(),
        token,
    })
}

fn init_settings(args: &McpInitArgs) -> Result<fabro_mcp_server::McpInitSettings> {
    Ok(fabro_mcp_server::McpInitSettings {
        agent:    McpAgentForServer(args.agent).into(),
        config:   config_settings(&args.config),
        home_dir: home_dir()?,
    })
}

fn config_settings(args: &McpConfigArgs) -> fabro_mcp_server::McpConfigSettings {
    fabro_mcp_server::McpConfigSettings {
        name:        args.name.clone(),
        server:      args.connection.target.server.clone(),
        storage_dir: args.connection.storage_dir.clone_path(),
    }
}

fn home_dir() -> Result<std::path::PathBuf> {
    dirs::home_dir().context("failed to resolve home directory for MCP config")
}

struct McpAgentForServer(McpAgent);

impl From<McpAgentForServer> for fabro_mcp_server::McpAgent {
    fn from(value: McpAgentForServer) -> Self {
        match value.0 {
            McpAgent::Claude => Self::Claude,
            McpAgent::Cursor => Self::Cursor,
            McpAgent::Windsurf => Self::Windsurf,
        }
    }
}
