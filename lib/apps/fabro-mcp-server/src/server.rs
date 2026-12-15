use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use fabro_manifest::SuppliedWorkflowVersionPackager;
use fabro_tool::fabro_client::ClientBackend;
use fabro_tool::{
    self as run_tools, CallError, CallPolicy, FabroToolBackend, PreparedCall, ToolSet,
};
use fabro_util::version::FABRO_VERSION;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_server};
use serde_json::Value;
use tokio::sync::OnceCell;
use tokio::time;
use tracing::warn;

use crate::executable_monitor::ExecutableMonitor;
use crate::{BackendSource, FabroMcpServerSettings, SERVER_NAME};

/// Fabro's run tools as an MCP server, over any transport: the tools the
/// catalog defines, limited to `tools`, each call parsed and run by
/// `fabro_tool`'s dispatcher under `policy` against the backend `backend`
/// supplies. The stdio server and the server's HTTP endpoint are both this
/// handler; only what they offer and how they reach a backend differ.
#[derive(Clone)]
pub struct FabroToolServer {
    backend: BackendSource,
    tools:   ToolSet,
    policy:  CallPolicy,
}

/// How long to wait for the MCP service to stop after an upgrade is detected.
/// The wait is bounded because the transport closes by writing to stdout, which
/// blocks if the host has stopped reading.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn start(settings: FabroMcpServerSettings) -> Result<()> {
    let monitor = match ExecutableMonitor::current() {
        Ok(monitor) => Some(monitor),
        Err(error) => {
            warn!(
                %error,
                "Upgrade detection is unavailable; this MCP server will keep running after an \
                 upgrade replaces it"
            );
            None
        }
    };
    let service = serve_server(stdio_server(settings), stdio()).await?;
    let Some(monitor) = monitor else {
        service.waiting().await?;
        return Ok(());
    };

    let cancellation = service.cancellation_token();
    let mut service_wait = Box::pin(service.waiting());
    tokio::select! {
        result = &mut service_wait => {
            result?;
        }
        () = monitor.wait_until_replaced() => {
            // An upgrade replaced the executable, so stop serving and let the
            // host reconnect to the new one. The CLI exits the process rather
            // than returning, because Tokio's stdin worker stays blocked on a
            // read that only the host can end.
            cancellation.cancel();
            let _ = time::timeout(SHUTDOWN_TIMEOUT, service_wait).await;
        }
    }
    Ok(())
}

/// The stdio server a person's MCP client starts (`fabro mcp start`): every
/// tool, approvals allowed, standalone creation (no forced parent), over a
/// client connected on first use.
pub(crate) fn stdio_server(settings: FabroMcpServerSettings) -> FabroToolServer {
    let settings = Arc::new(settings);
    let cell: Arc<OnceCell<Arc<dyn FabroToolBackend>>> = Arc::new(OnceCell::new());
    let backend: BackendSource = Arc::new(move || {
        let settings = Arc::clone(&settings);
        let cell = Arc::clone(&cell);
        Box::pin(async move {
            cell.get_or_try_init(|| async {
                (settings.client_factory)()
                    .await
                    .map(|client| {
                        Arc::new(
                            ClientBackend::new(Arc::new(client)).with_workflow_version_packager(
                                Arc::new(SuppliedWorkflowVersionPackager),
                            ),
                        ) as Arc<dyn FabroToolBackend>
                    })
                    .map_err(|err| run_tools::ToolError::from_anyhow(&err))
            })
            .await
            .map(Arc::clone)
        })
    });
    FabroToolServer::new(backend, ToolSet::Human, CallPolicy {
        forced_parent_id: None,
        user_actions:     true,
    })
}

impl FabroToolServer {
    #[must_use]
    pub fn new(backend: BackendSource, tools: ToolSet, policy: CallPolicy) -> Self {
        Self {
            backend,
            tools,
            policy,
        }
    }

    /// The tools this server lists, from the catalog, by name.
    #[must_use]
    pub fn tools(&self) -> Vec<Tool> {
        let mut tools: Vec<Tool> = self
            .tools
            .definitions()
            .map(|definition| {
                let schema = match &definition.parameters {
                    Value::Object(object) => object.clone(),
                    _ => serde_json::Map::new(),
                };
                Tool::new(definition.name, definition.description, Arc::new(schema))
            })
            .collect();
        // By name, as the stdio server has always listed them.
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }

    /// Parse, validate and run one call; a tool's failure is a tool error
    /// result, a call this server does not offer or cannot parse is a
    /// protocol error.
    pub async fn call(&self, name: &str, arguments: Value) -> Result<CallToolResult, ErrorData> {
        let call = match PreparedCall::parse(self.tools, self.policy, name, arguments) {
            Ok(call) => call,
            Err(CallError::UnknownTool(name)) => {
                return Err(ErrorData::invalid_params(
                    format!("tool not found: {name}"),
                    None,
                ));
            }
            Err(error @ CallError::InvalidArguments { .. }) => {
                return Err(ErrorData::invalid_params(error.to_string(), None));
            }
            Err(CallError::Tool(error)) => return Ok(error_result(&error)),
        };
        let backend = match (self.backend)().await {
            Ok(backend) => backend,
            Err(error) => return Ok(error_result(&error)),
        };
        match call.run(backend).await {
            Ok(output) => {
                let mut result = CallToolResult::structured(output.structured);
                result.content = vec![Content::text(output.summary)];
                Ok(result)
            }
            Err(error) => Ok(error_result(&error)),
        }
    }
}

impl ServerHandler for FabroToolServer {
    fn get_info(&self) -> ServerInfo {
        let instructions = match self.tools {
            ToolSet::All => {
                "Use these tools to register workflow versions and create, inspect, control, wait for, and read events from Fabro workflow runs."
            }
            ToolSet::Human => {
                "Use these tools to find the team's Fabro projects, see what needs a response, start workflows on a project, and create, inspect, control, wait for, and read events from Fabro workflow runs."
            }
            ToolSet::ReadOnly => {
                "Use these read-only tools to inspect the current Fabro run and read its stored events."
            }
        };
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, FABRO_VERSION).with_title("Fabro"))
            .with_instructions(instructions)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let arguments = request
            .arguments
            .map_or(Value::Object(serde_json::Map::new()), Value::Object);
        self.call(&request.name, arguments).await
    }
}

fn error_result(err: &run_tools::ToolError) -> CallToolResult {
    CallToolResult::error(vec![Content::text(err.to_string())])
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use serde_json::Value;

    use super::*;
    use crate::FabroMcpServerSettings;

    #[tokio::test]
    async fn workflow_version_mcp_surface_matches_catalog_and_returns_minimal_result() {
        let mock = httpmock::MockServer::start_async().await;
        let version = fabro_types::WorkflowVersion::new(
            "workflow".parse().unwrap(),
            BTreeMap::from([("workflow".parse().unwrap(), "digraph W {}".to_string())]),
            BTreeMap::new(),
        )
        .unwrap();
        let id = version.id().unwrap();
        let upload = mock
            .mock_async(|when, then| {
                when.method(httpmock::Method::POST)
                    .path("/api/v1/workflow-versions")
                    .json_body_obj(&version);
                then.status(201)
                    .json_body(serde_json::json!({"workflow_version_id":id}));
            })
            .await;
        let url = mock.url("");
        let server = stdio_server(FabroMcpServerSettings {
            client_factory: Arc::new(move || {
                let url = url.clone();
                Box::pin(async move { fabro_client::Client::new_no_proxy(&url) })
            }),
        });
        let tools = server.tools();
        let tool = tools
            .iter()
            .find(|tool| tool.name == "fabro_workflow_version_create")
            .unwrap();
        let definition = run_tools::tool_definitions()
            .iter()
            .find(|tool| tool.name == "fabro_workflow_version_create")
            .unwrap();
        let mut expected = definition.parameters.clone();
        expected.as_object_mut().unwrap().remove("$schema");
        let mut actual = Value::Object(tool.input_schema.as_ref().clone());
        actual.as_object_mut().unwrap().remove("$schema");
        assert_eq!(actual, expected);
        assert_eq!(tool.description.as_deref(), Some(definition.description));
        let params =
            serde_json::json!({"entrypoint":"workflow","files":{"workflow":"digraph W {}"}});
        let result = server
            .call("fabro_workflow_version_create", params)
            .await
            .unwrap();
        assert_eq!(
            result.structured_content,
            Some(serde_json::json!({"workflow_version_id":id}))
        );
        assert_ne!(result.is_error, Some(true));
        upload.assert_calls_async(1).await;
    }

    #[test]
    fn the_stdio_server_lists_the_catalog() {
        let server = stdio_server(FabroMcpServerSettings {
            client_factory: Arc::new(|| {
                Box::pin(async { panic!("client should not be constructed while listing tools") })
            }),
        });
        let listed: Vec<_> = server
            .tools()
            .into_iter()
            .map(|tool| {
                (
                    tool.name.to_string(),
                    tool.description.map(|d| d.to_string()),
                    Value::Object(tool.input_schema.as_ref().clone()),
                )
            })
            .collect();
        let mut catalog: Vec<_> = run_tools::tool_definitions()
            .iter()
            .map(|tool| {
                (
                    tool.name.to_string(),
                    Some(tool.description.to_string()),
                    tool.parameters.clone(),
                )
            })
            .collect();
        catalog.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(listed, catalog);
    }

    #[test]
    fn server_info_reports_fabro_version() {
        let settings = FabroMcpServerSettings {
            client_factory: Arc::new(|| {
                Box::pin(async { panic!("client should not be constructed while reading info") })
            }),
        };
        let info = stdio_server(settings).get_info();

        assert_eq!(info.server_info.name, "fabro");
        assert_eq!(info.server_info.title.as_deref(), Some("Fabro"));
        assert_eq!(info.server_info.version, FABRO_VERSION);
    }

    #[test]
    fn fabro_run_pair_tool_is_registered_with_stage_based_schema() {
        let settings = FabroMcpServerSettings {
            client_factory: Arc::new(|| {
                Box::pin(async { panic!("client should not be constructed while listing tools") })
            }),
        };
        let server = stdio_server(settings);
        let tools = server.tools();
        let tool = tools
            .iter()
            .find(|tool| tool.name.as_ref() == "fabro_run_pair")
            .expect("fabro_run_pair should be registered");
        let schema = Value::Object(tool.input_schema.as_ref().clone());
        let schema_text = schema.to_string();

        assert!(schema_text.contains("stage_id"));
        assert!(!schema_text.contains("agent_session_id"));
        assert!(!schema_text.contains("session_id"));
        assert!(!schema_text.contains("PairTargetSelector"));
        assert!(!schema_text.contains("\"target\""));
        assert!(!schema_text.contains("provider"));
        assert!(!schema_text.contains("\"model\""));
        assert!(!schema_text.contains("\"node_id\""));
        assert!(!schema_text.contains("\"visit\""));
    }

    #[test]
    fn fabro_run_create_tool_advertises_canonical_version_contract() {
        let settings = FabroMcpServerSettings {
            client_factory: Arc::new(|| {
                Box::pin(async { panic!("client should not be constructed while listing tools") })
            }),
        };
        let server = stdio_server(settings);
        let tools = server.tools();
        let tool = tools
            .iter()
            .find(|tool| tool.name.as_ref() == "fabro_run_create")
            .expect("fabro_run_create should be registered");
        let schema = Value::Object(tool.input_schema.as_ref().clone());
        let definition = run_tools::tool_definitions()
            .iter()
            .find(|definition| definition.name == "fabro_run_create")
            .unwrap();
        let mut expected = definition.parameters.clone();
        expected.as_object_mut().unwrap().remove("$schema");
        let mut actual = schema;
        actual.as_object_mut().unwrap().remove("$schema");
        assert_eq!(actual, expected);
        assert_eq!(tool.description.as_deref(), Some(definition.description));
    }
}
