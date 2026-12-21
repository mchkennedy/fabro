use std::collections::HashMap;
use std::sync::Arc;

use fabro_api::types::{RunGraphFile, RunGraphFilesResponse};
use fabro_dot::{GraphPosition, GraphReferenceKind, WorkflowGraph};
use fabro_petri::admission;
use fabro_petri::check::Admitted;
use fabro_petri::run_graph::{self, ExpandSelection};
use fabro_types::PetriAdmission;
use fabro_workflow::ManifestPath;
use fabro_workflow::workflow_bundle::RunDefinition;

use super::super::{
    ApiError, AppState, AsyncWriteExt, Command, EnvVars, IntoResponse, Json, LazyLock, Path,
    PathBuf, Query, RenderWorkflowGraphDirection, RenderWorkflowGraphRequest, RequiredUser,
    Response, Router, RunId, Semaphore, State, StatusCode, Stdio, apply_render_graph_env, get,
    parse_run_id_path, post, run_manifest,
};

pub(super) fn manifest_routes() -> Router<Arc<AppState>> {
    Router::new().route("/graph/render", post(render_graph_from_manifest))
}

pub(super) fn run_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runs/{id}/graph", get(get_graph))
        .route("/runs/{id}/graph/source", get(get_graph_source))
        .route("/runs/{id}/graph/files", get(list_graph_files))
}

const RENDER_ERROR_PREFIX: &[u8] = b"RENDER_ERROR:";
const GRAPHVIZ_RENDER_CONCURRENCY_LIMIT: usize = 4;

static GRAPHVIZ_RENDER_SEMAPHORE: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(GRAPHVIZ_RENDER_CONCURRENCY_LIMIT));

#[derive(Debug, thiserror::Error)]
pub(in crate::server) enum RenderSubprocessError {
    #[error("failed to spawn render subprocess: {0}")]
    SpawnFailed(String),
    #[error("render subprocess crashed: {0}")]
    ChildCrashed(String),
    #[error("render subprocess returned invalid output: {0}")]
    ProtocolViolation(String),
    #[error("{0}")]
    RenderFailed(String),
}

async fn render_graph_from_manifest(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(req): Json<RenderWorkflowGraphRequest>,
) -> Response {
    let manifest_run_defaults = state.manifest_run_defaults();
    let manifest_environment_defaults = state.environment_store().catalog_layer();
    let manifest_mcp_server_catalog = state.mcp_server_store().catalog_settings();
    let manifest_acp_agent_catalog = state.acp_agent_store().catalog_settings();
    let prepared = match run_manifest::prepare_manifest_with_environment_defaults(
        manifest_run_defaults.as_ref(),
        manifest_environment_defaults.as_ref(),
        &manifest_mcp_server_catalog,
        &manifest_acp_agent_catalog,
        &req.manifest,
    ) {
        Ok(prepared) => prepared,
        Err(err) => return ApiError::bad_request(err.to_string()).into_response(),
    };
    let vars = match state.stores.variables.value_map().await {
        Ok(vars) => vars,
        Err(err) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
                .into_response();
        }
    };
    let (_, ready_providers) = state.resolve_llm_client_with_ready_ids().await;
    let check = match run_manifest::check_prepared_manifest(
        &state,
        &prepared,
        vars,
        &ready_providers,
    )
    .await
    {
        Ok(check) => check,
        Err(err) => return ApiError::bad_request(err.to_string()).into_response(),
    };
    if check.has_errors() {
        return ApiError::bad_request("Validation failed").into_response();
    }

    let direction = req.direction.as_ref().map(|direction| match direction {
        RenderWorkflowGraphDirection::Lr => "LR",
        RenderWorkflowGraphDirection::Tb => "TB",
    });
    let dot_source = run_manifest::graph_source(&prepared, direction);
    render_graph_bytes(&dot_source).await
}

#[expect(
    clippy::disallowed_methods,
    reason = "Render-graph subprocess startup resolves Cargo's test binary env override when present."
)]
fn render_graph_subprocess_exe(
    exe_override: Option<&std::path::Path>,
) -> Result<PathBuf, RenderSubprocessError> {
    if let Some(path) = exe_override {
        Ok(path.to_path_buf())
    } else {
        if let Some(path) = std::env::var_os(EnvVars::CARGO_BIN_EXE_FABRO).map(PathBuf::from) {
            return Ok(path);
        }

        let current = std::env::current_exe()
            .map_err(|err| RenderSubprocessError::SpawnFailed(err.to_string()))?;
        let current_name = current.file_stem().and_then(|name| name.to_str());
        if current_name == Some("fabro") {
            return Ok(current);
        }

        let candidate = current
            .parent()
            .and_then(|parent| parent.parent())
            .map(|parent| parent.join(if cfg!(windows) { "fabro.exe" } else { "fabro" }));
        if let Some(candidate) = candidate.filter(|path| path.is_file()) {
            return Ok(candidate);
        }

        Ok(current)
    }
}

fn render_subprocess_failure(
    status: std::process::ExitStatus,
    stderr: &[u8],
) -> RenderSubprocessError {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        if let Some(signal) = status.signal() {
            let stderr = String::from_utf8_lossy(stderr).trim().to_string();
            let detail = if stderr.is_empty() {
                format!("terminated by signal {signal}")
            } else {
                format!("terminated by signal {signal}: {stderr}")
            };
            return RenderSubprocessError::ChildCrashed(detail);
        }
    }

    let stderr = String::from_utf8_lossy(stderr).trim().to_string();
    let detail = match status.code() {
        Some(code) if stderr.is_empty() => format!("exited with status {code}"),
        Some(code) => format!("exited with status {code}: {stderr}"),
        None if stderr.is_empty() => "child exited unsuccessfully".to_string(),
        None => format!("child exited unsuccessfully: {stderr}"),
    };
    RenderSubprocessError::ChildCrashed(detail)
}

pub(in crate::server) async fn render_dot_subprocess(
    dot_source: &str,
    exe_override: Option<&std::path::Path>,
) -> Result<Vec<u8>, RenderSubprocessError> {
    let _permit = GRAPHVIZ_RENDER_SEMAPHORE
        .acquire()
        .await
        .map_err(|err| RenderSubprocessError::SpawnFailed(err.to_string()))?;
    let exe = render_graph_subprocess_exe(exe_override)?;
    let mut cmd = Command::new(exe);
    apply_render_graph_env(&mut cmd);
    cmd.arg("__render-graph")
        .env(EnvVars::FABRO_TELEMETRY, "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|err| RenderSubprocessError::SpawnFailed(err.to_string()))?;
    let mut stdin = child.stdin.take().ok_or_else(|| {
        RenderSubprocessError::SpawnFailed("render subprocess stdin was not piped".to_string())
    })?;
    if let Err(err) = stdin.write_all(dot_source.as_bytes()).await {
        drop(stdin);
        let output = child
            .wait_with_output()
            .await
            .map_err(|wait_err| RenderSubprocessError::SpawnFailed(wait_err.to_string()))?;
        return Err(RenderSubprocessError::ChildCrashed(format!(
            "failed writing DOT to child stdin: {err}; {}",
            render_subprocess_failure(output.status, &output.stderr)
        )));
    }
    drop(stdin);

    let output = child
        .wait_with_output()
        .await
        .map_err(|err| RenderSubprocessError::SpawnFailed(err.to_string()))?;

    if !output.status.success() {
        return Err(render_subprocess_failure(output.status, &output.stderr));
    }

    if let Some(error) = output.stdout.strip_prefix(RENDER_ERROR_PREFIX) {
        return Err(RenderSubprocessError::RenderFailed(
            String::from_utf8_lossy(error).trim().to_string(),
        ));
    }

    if output.stdout.starts_with(b"<?xml") || output.stdout.starts_with(b"<svg") {
        return Ok(output.stdout);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(RenderSubprocessError::ProtocolViolation(format!(
        "stdout did not contain SVG or error protocol (stdout: {:?}, stderr: {:?})",
        stdout.trim(),
        stderr.trim()
    )))
}

async fn render_graph_response(
    dot_source: &str,
    exe_override: Option<&std::path::Path>,
) -> Response {
    use fabro_graphviz::render::postprocess_svg;

    match render_dot_subprocess(dot_source, exe_override).await {
        Ok(raw) => {
            let bytes = postprocess_svg(raw);
            (StatusCode::OK, [("content-type", "image/svg+xml")], bytes).into_response()
        }
        Err(RenderSubprocessError::RenderFailed(err)) => {
            ApiError::new(StatusCode::BAD_REQUEST, err).into_response()
        }
        Err(err) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
        }
    }
}

pub(crate) async fn render_graph_bytes(dot_source: &str) -> Response {
    render_graph_response(dot_source, None).await
}

#[cfg(test)]
pub(in crate::server) async fn render_graph_bytes_with_exe_override(
    dot_source: &str,
    exe_override: Option<&std::path::Path>,
) -> Response {
    render_graph_response(dot_source, exe_override).await
}

#[derive(serde::Deserialize)]
struct GraphParams {
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    expand:    Option<String>,
}

/// The DOT source of a run the server is executing, when it holds one.
fn live_run_dot_source(state: &AppState, id: &RunId) -> Option<String> {
    let runs = state.runs.lock().expect("runs lock poisoned");
    runs.get(id)
        .map(|managed_run| managed_run.dot_source.clone())
        .filter(|dot| !dot.is_empty())
}

async fn load_run_dot_source(state: &AppState, id: &RunId) -> Result<String, Response> {
    let dot_source = if let Some(dot) = live_run_dot_source(state, id) {
        Some(dot)
    } else {
        state
            .load_run_projection(id)
            .await
            .map_err(IntoResponse::into_response)?
            .spec
            .graph_source
            .clone()
    };

    dot_source
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Graph not found.").into_response())
}

/// The DOT the run page draws: the admitted graph with its imported
/// subworkflows collapsed or expanded as `selection` says.
async fn load_run_graph_dot(
    state: &AppState,
    id: &RunId,
    selection: &ExpandSelection,
) -> Result<String, Response> {
    let live_source = live_run_dot_source(state, id);
    let projection = match state.load_run_projection(id).await {
        Ok(projection) => projection,
        Err(err) => return live_source.ok_or_else(|| err.into_response()),
    };
    let spec = &projection.spec;
    let root_source = live_source.or_else(|| spec.graph_source.clone());
    admitted_dot_or_source(state, id, &spec.admission, root_source, selection)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Graph not found.").into_response())
}

/// The admitted graph as DOT, or `root_source` as written when the
/// admission cannot be loaded. The admitted graph is unredacted, so its DOT
/// passes through the redaction stored events get before it is drawn.
async fn admitted_dot_or_source(
    state: &AppState,
    id: &RunId,
    admission: &PetriAdmission,
    root_source: Option<String>,
    selection: &ExpandSelection,
) -> Option<String> {
    let graphs = match admission::load(&state.store_ref().blobs(), admission).await {
        Ok(graphs) => graphs,
        Err(err) => {
            tracing::warn!(
                run_id = %id,
                error = %err,
                "Run admission did not load; drawing the graph source"
            );
            return root_source;
        }
    };
    let admitted = Admitted {
        graph:    graphs.graph,
        children: graphs.children,
        warnings: Vec::new(),
    };
    let dot = run_graph::render_admitted_dot(&admitted, root_source.as_deref(), selection);
    Some(fabro_redact::redact_string(&dot))
}

async fn get_graph(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<GraphParams>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };

    let selection = ExpandSelection::parse(params.expand.as_deref());
    let dot = match load_run_graph_dot(&state, &id, &selection).await {
        Ok(dot) => dot,
        Err(response) => return response,
    };

    let dot = match params.direction.as_deref() {
        Some(dir @ ("LR" | "TB" | "BT" | "RL")) => {
            use fabro_graphviz::render;
            render::apply_direction(&dot, dir).into_owned()
        }
        _ => dot,
    };

    render_graph_bytes(&dot).await
}

async fn get_graph_source(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };

    match load_run_dot_source(&state, &id).await {
        Ok(dot) => (StatusCode::OK, [("content-type", "text/vnd.graphviz")], dot).into_response(),
        Err(response) => response,
    }
}

/// The path a run's only graph file is served under when the run records no
/// definition to name it.
const FALLBACK_GRAPH_FILE_PATH: &str = "workflow.fabro";

async fn list_graph_files(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };

    let projection = match state.load_run_projection(&id).await {
        Ok(projection) => projection,
        Err(err) => return err.into_response(),
    };

    let definition = match projection.spec.definition_blob.as_ref() {
        Some(hash) => match state.store_ref().blobs().read(hash).await {
            Ok(Some(bytes)) => match serde_json::from_slice::<RunDefinition>(&bytes) {
                Ok(definition) => Some(definition),
                Err(err) => {
                    tracing::warn!(run_id = %id, error = %err, "Run definition blob did not parse; serving the graph source");
                    None
                }
            },
            Ok(None) => None,
            Err(err) => {
                return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
                    .into_response();
            }
        },
        None => None,
    };

    let files = if let Some(definition) = definition {
        graph_files_of(&definition)
    } else {
        match load_run_dot_source(&state, &id).await {
            Ok(dot) => vec![RunGraphFile {
                path:     FALLBACK_GRAPH_FILE_PATH.to_string(),
                contents: dot,
            }],
            Err(response) => return response,
        }
    };

    (StatusCode::OK, Json(RunGraphFilesResponse { files })).into_response()
}

/// Every workflow graph in `definition`, root first, then the rest by path:
/// the workflows themselves and the graphs they import, which the
/// definition holds among each workflow's other files (its prompts,
/// scripts and config). The definition blob is unredacted, so each source
/// passes through the redaction stored events get before it is served.
fn graph_files_of(definition: &RunDefinition) -> Vec<RunGraphFile> {
    let root = &definition.workflow_path;
    let mut graphs = HashMap::<ManifestPath, &str>::new();
    for (path, workflow) in &definition.workflows {
        graphs.insert(path.clone(), &workflow.source);
    }
    for (path, workflow) in &definition.workflows {
        let mut pending = imported_paths(path, &workflow.source);
        while let Some(import) = pending.pop() {
            if graphs.contains_key(&import) {
                continue;
            }
            if let Some(source) = workflow.files.get(&import) {
                pending.extend(imported_paths(&import, source));
                graphs.insert(import, source);
            }
        }
    }
    let mut graphs = graphs.into_iter().collect::<Vec<_>>();
    graphs.sort_by_cached_key(|(path, _)| (path != root, path.to_string()));
    graphs
        .into_iter()
        .map(|(path, source)| RunGraphFile {
            path:     path.to_string(),
            contents: fabro_redact::redact_string(source),
        })
        .collect()
}

/// The graph files the graph at `path` imports. A graph that does not parse
/// names none: its own source is still served.
fn imported_paths(path: &ManifestPath, source: &str) -> Vec<ManifestPath> {
    let Ok(graph) = WorkflowGraph::parse(&path.to_string(), source) else {
        return Vec::new();
    };
    // The references are the same at either position but for the
    // entrypoint's goal and stylesheet, which name no graph.
    let Ok(references) = graph.references(GraphPosition::Imported) else {
        return Vec::new();
    };
    references
        .into_iter()
        .filter_map(|reference| match reference.kind {
            GraphReferenceKind::Import { reference } => {
                ManifestPath::from_reference(path.parent_or_dot(), reference)
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod graph_files_tests {
    use std::collections::HashMap;

    use fabro_workflow::ManifestPath;
    use fabro_workflow::workflow_bundle::{BundledWorkflow, RunDefinition};

    use super::graph_files_of;

    fn workflow(path: &str, source: &str) -> (ManifestPath, BundledWorkflow) {
        let path = ManifestPath::from_wire(path).unwrap();
        (path.clone(), BundledWorkflow {
            path,
            source: source.to_string(),
            config: None,
            files: HashMap::new(),
        })
    }

    #[test]
    fn root_workflow_is_listed_first_then_others_by_path() {
        let definition = RunDefinition {
            workflow_path: ManifestPath::from_wire("workflow.fabro").unwrap(),
            workflows:     HashMap::from([
                workflow("lib/verify.fabro", "digraph verify {}"),
                workflow("workflow.fabro", "digraph root {}"),
                workflow("lib/checks.fabro", "digraph checks {}"),
            ]),
        };

        let files = graph_files_of(&definition);

        let paths = files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, [
            "workflow.fabro",
            "lib/checks.fabro",
            "lib/verify.fabro"
        ]);
        assert_eq!(files[0].contents, "digraph root {}");
    }

    #[test]
    fn imported_graphs_are_listed_and_other_files_are_not() {
        let path = |path: &str| ManifestPath::from_wire(path).unwrap();
        let (root, mut workflow) = workflow(
            "deliver/workflow.fabro",
            r#"digraph deliver { spec [import="../spec/workflow.fabro"] }"#,
        );
        workflow.files = HashMap::from([
            (
                path("spec/workflow.fabro"),
                r#"digraph spec {
                    draft [prompt="@prompts/draft.md"]
                    checks [import="../_shared/checks.fabro"]
                }"#
                .to_string(),
            ),
            // An import cycle is refused at admission; the walk still ends.
            (
                path("_shared/checks.fabro"),
                r#"digraph checks { again [import="../spec/workflow.fabro"] }"#.to_string(),
            ),
            (path("spec/prompts/draft.md"), "Draft it".to_string()),
            (path("unused.fabro"), "digraph unused {}".to_string()),
        ]);
        let definition = RunDefinition {
            workflow_path: root.clone(),
            workflows:     HashMap::from([(root, workflow)]),
        };

        let paths = graph_files_of(&definition)
            .into_iter()
            .map(|file| file.path)
            .collect::<Vec<_>>();

        assert_eq!(paths, [
            "deliver/workflow.fabro",
            "_shared/checks.fabro",
            "spec/workflow.fabro",
        ]);
    }
}

#[cfg(test)]
mod graph_route_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use fabro_petri::run_graph::ExpandSelection;
    use fabro_types::{BlobHash, RunId, WorkflowPath, WorkflowVersion, fixtures};
    use serde_json::json;
    use tower::ServiceExt as _;

    use super::{admitted_dot_or_source, load_run_graph_dot};
    use crate::server::AppState;
    use crate::test_support;

    const ROOT: &str = r#"digraph Deliver {
        graph [goal="Ship", rankdir=TB]
        start [shape=Mdiamond]
        implement [import="lib/implement.fabro"]
        exit [shape=Msquare]
        start -> implement -> exit
    }"#;

    const IMPLEMENT: &str = r#"digraph Implement {
        start [shape=Mdiamond]
        code [prompt="Write code"]
        checks [import="checks.fabro"]
        exit [shape=Msquare]
        start -> code -> checks -> exit
    }"#;

    const CHECKS: &str = r#"digraph Checks {
        start [shape=Mdiamond]
        verify [shape=parallelogram, script="make test"]
        report [shape=parallelogram, script="true"]
        exit [shape=Msquare]
        start -> verify -> report -> exit
    }"#;

    const FLAT: &str = r#"digraph Flat {
        graph [goal="Plan"]
        start [shape=Mdiamond]
        plan [prompt="Plan"]
        exit [shape=Msquare]
        start -> plan -> exit
    }"#;

    async fn create_run(app: &Router, files: &[(&str, &str)]) -> RunId {
        let entrypoint = WorkflowPath::new(files[0].0).unwrap();
        let files = files
            .iter()
            .map(|(path, source)| (WorkflowPath::new(*path).unwrap(), (*source).to_string()))
            .collect::<BTreeMap<_, _>>();
        let version = WorkflowVersion::new(entrypoint, files, BTreeMap::new()).unwrap();
        let version_id = test_support::test_register_workflow_version(app, &version, None).await;
        let intent =
            json!({"workflow_version_id": version_id, "target": {"kind": "none"}, "args": {}});
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/runs")
                    .header("content-type", "application/json")
                    .body(Body::from(intent.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn get(app: &Router, uri: &str) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn app() -> (Arc<AppState>, Router) {
        let state = test_support::test_app_state();
        let app = test_support::build_test_router(Arc::clone(&state));
        (state, app)
    }

    const NESTED: &[(&str, &str)] = &[
        ("workflow.fabro", ROOT),
        ("lib/implement.fabro", IMPLEMENT),
        ("lib/checks.fabro", CHECKS),
    ];

    #[tokio::test]
    async fn graph_dot_collapses_and_expands_imported_subworkflows() {
        let (state, app) = app();
        let run_id = create_run(&app, NESTED).await;

        let collapsed = load_run_graph_dot(&state, &run_id, &ExpandSelection::None)
            .await
            .unwrap_or_else(|_| panic!("the graph should load"));
        assert!(collapsed.contains("rankdir=TB"), "{collapsed}");
        assert!(
            collapsed.contains(r#""implement" [label="implement", class="subworkflow collapsed""#),
            "{collapsed}"
        );
        assert!(
            collapsed.contains(r#""start" -> "implement""#),
            "{collapsed}"
        );
        assert!(
            collapsed.contains(r#""implement" -> "exit""#),
            "{collapsed}"
        );

        let expanded = load_run_graph_dot(
            &state,
            &run_id,
            &ExpandSelection::parse(Some("implement.checks")),
        )
        .await
        .unwrap_or_else(|_| panic!("the graph should load"));
        assert!(
            expanded.contains(r#"subgraph "cluster_implement" {"#),
            "{expanded}"
        );
        assert!(
            expanded.contains(r#"subgraph "cluster_implement_checks" {"#),
            "{expanded}"
        );
        assert!(
            expanded.contains(r#""implement.code" -> "implement.checks.verify""#),
            "{expanded}"
        );
    }

    #[tokio::test]
    async fn graph_dot_of_a_flat_workflow_is_its_source() {
        let (state, app) = app();
        let run_id = create_run(&app, &[("workflow.fabro", FLAT)]).await;

        let dot = load_run_graph_dot(&state, &run_id, &ExpandSelection::All)
            .await
            .unwrap_or_else(|_| panic!("the graph should load"));
        assert_eq!(dot, FLAT);
    }

    #[tokio::test]
    async fn graph_dot_falls_back_to_the_source_without_an_admission() {
        let (state, app) = app();
        let run_id = create_run(&app, NESTED).await;
        let projection = state.load_run_projection(&run_id).await.unwrap();
        let mut admission = projection.spec.admission.clone();
        admission.graph.blob = BlobHash::new(b"never stored");

        let dot = admitted_dot_or_source(
            &state,
            &run_id,
            &admission,
            Some(ROOT.to_string()),
            &ExpandSelection::All,
        )
        .await;
        assert_eq!(dot.as_deref(), Some(ROOT));

        let dot =
            admitted_dot_or_source(&state, &run_id, &admission, None, &ExpandSelection::All).await;
        assert_eq!(dot, None);
    }

    #[tokio::test]
    async fn graph_svg_honours_expand() {
        let (_state, app) = app();
        let run_id = create_run(&app, NESTED).await;

        let (status, svg) = get(&app, &format!("/api/v1/runs/{run_id}/graph")).await;
        assert_eq!(status, StatusCode::OK, "{svg}");
        assert!(svg.contains("<title>implement</title>"), "{svg}");
        assert!(svg.contains("subworkflow collapsed"), "{svg}");
        assert!(!svg.contains("<title>implement.code</title>"), "{svg}");

        let (status, svg) = get(
            &app,
            &format!("/api/v1/runs/{run_id}/graph?expand=implement&direction=LR"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{svg}");
        assert!(svg.contains(r#"id="cluster_implement""#), "{svg}");
        assert!(svg.contains("subworkflow expanded"), "{svg}");
        assert!(svg.contains("<title>implement.code</title>"), "{svg}");
        assert!(svg.contains("<title>implement.checks</title>"), "{svg}");

        let (status, svg) = get(&app, &format!("/api/v1/runs/{run_id}/graph?expand=all")).await;
        assert_eq!(status, StatusCode::OK, "{svg}");
        assert!(svg.contains(r#"id="cluster_implement.checks""#), "{svg}");
        assert!(
            svg.contains("<title>implement.checks.verify</title>"),
            "{svg}"
        );
        assert!(!svg.contains("subworkflow collapsed"), "{svg}");
    }

    #[tokio::test]
    async fn graph_files_lists_the_root_workflow_first() {
        let (_state, app) = app();
        let run_id = create_run(&app, NESTED).await;

        let (status, body) = get(&app, &format!("/api/v1/runs/{run_id}/graph/files")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let files = body["files"].as_array().unwrap();
        let paths = files
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, [
            "workflow.fabro",
            "lib/checks.fabro",
            "lib/implement.fabro"
        ]);
        assert_eq!(files[0]["contents"], ROOT);
    }

    #[tokio::test]
    async fn graph_files_of_a_missing_run_is_not_found() {
        let (_state, app) = app();
        let (status, _) = get(
            &app,
            &format!("/api/v1/runs/{}/graph/files", fixtures::RUN_64),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
