use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use fabro_types::usage_rollup::usage_rollup_from_projection;
use fabro_types::{
    ModelRef, RunGraph, RunProjection, StageHandler, StageId, StageProjection, StageState,
    StageTiming, usage_is_empty,
};

use super::super::{
    AppState, IntoResponse, Json, ListResponse, PaginationParams, Path, Query, RequiredUser,
    Response, Router, RunId, RunStage, RunUsage, RunUsageStage, RunUsageTotals, State, StatusCode,
    UsageByModel, UsageStageRef, get, parse_run_id_path,
};
use crate::error::ApiError;
use crate::server::sandbox_usage::{self, SandboxUsageStore};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runs/{id}/stages", get(list_run_stages))
        .route("/runs/{id}/usage", get(get_run_usage))
}

fn run_stage_from_projection(
    stage_id: &StageId,
    stage: &StageProjection,
    graph: &RunGraph,
    now: DateTime<Utc>,
) -> RunStage {
    let handler = stage.handler.unwrap_or_else(|| {
        graph
            .node(stage_id.node_id())
            .map_or(StageHandler::Agent, |node| node.kind)
    });
    let (parallel_group_id, parallel_branch_index) = stage
        .parallel_branch_id
        .as_ref()
        .map(|branch_id| (branch_id.group().clone(), branch_id.index()))
        .unzip();
    RunStage {
        id: stage_id.clone(),
        name: stage_display_name(graph, stage_id.node_id()),
        handler,
        usage: stage.usage,
        status: stage.effective_state(),
        wall_time_ms: stage.live_wall_time_ms(now),
        node_id: stage_id.node_id().to_owned(),
        visit: std::num::NonZeroU32::new(stage_id.visit())
            .expect("StageId stores a non-zero visit"),
        provider_used: stage.provider_used.clone(),
        credential_login: stage.credential_login.clone(),
        backend_fallback: stage.backend_fallback.clone(),
        started_at: stage.started_at,
        graph_visit: stage.graph_visit.and_then(std::num::NonZeroU32::new),
        resumed_from_stage_id: stage.resumed_from_stage_id.clone(),
        parallel_group_id,
        parallel_branch_index,
    }
}

/// The longest node label a stage shows as its name; a longer one is a
/// prompt or question, not a name.
const MAX_STAGE_NAME_CHARS: usize = 32;

/// The name a stage shows: its node's label, or the last segment of the
/// node id, humanized (`spec.gate` is `Gate`), when the label is no name:
/// a human gate's is its question, one over [`MAX_STAGE_NAME_CHARS`] is a
/// prompt, and an unlabelled imported stage's is its whole dotted id.
pub(in crate::server) fn stage_display_name(graph: &RunGraph, node_id: &str) -> String {
    let Some(node) = graph.node(node_id) else {
        return node_id.to_owned();
    };
    let label_is_name = node.kind != StageHandler::Human
        && !node.label.trim().is_empty()
        && node.label.chars().count() <= MAX_STAGE_NAME_CHARS
        && !(node.label == node_id && node_id.contains('.'));
    if label_is_name {
        node.label.clone()
    } else {
        humanize_segment(node_id.rsplit('.').next().unwrap_or(node_id))
    }
}

/// `gaps_review` as `Gaps review`: separators to spaces, the first letter
/// capitalized.
fn humanize_segment(segment: &str) -> String {
    let spaced = segment
        .split(['_', '-'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => segment.to_owned(),
    }
}

async fn list_run_stages(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(_pagination): Query<PaginationParams>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };

    let projection = match state.load_run_projection(&id).await {
        Ok(projection) => projection,
        Err(err) => return err.into_response(),
    };

    let now = Utc::now();
    let graph = projection.spec().graph();
    let stages = projection
        .iter_stages()
        .map(|(stage_id, stage)| run_stage_from_projection(stage_id, stage, graph, now))
        .collect::<Vec<_>>();

    (StatusCode::OK, Json(ListResponse::new(stages))).into_response()
}

async fn get_run_usage(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<RunId>,
) -> Response {
    let projection = match state.load_run_projection(&id).await {
        Ok(projection) => projection,
        Err(err) => return err.into_response(),
    };

    let rollup = usage_rollup_from_projection(&projection);
    let graph = projection.spec().graph();
    let by_model = rollup
        .by_model
        .iter()
        .map(|model| UsageByModel {
            model:  model.model.clone(),
            stages: model.stages,
            usage:  model.usage,
        })
        .collect::<Vec<_>>();

    let rollup_by_node = rollup
        .stages
        .iter()
        .map(|stage| (stage.node_id.as_str(), stage))
        .collect::<HashMap<_, _>>();
    let live_rows = live_usage_rows(&projection, Utc::now());
    let totals_timing = live_rows.iter().fold(StageTiming::default(), |acc, row| {
        acc.saturating_add(&row.timing)
    });
    let stages = live_rows
        .into_iter()
        .map(|row| {
            let rollup_stage = rollup_by_node.get(row.node_id.as_str());
            RunUsageStage {
                usage:      rollup_stage.map(|stage| stage.usage).unwrap_or_default(),
                // The rollup's model when it has one; else what the latest
                // visit already names, so a stage in flight that has
                // reported nothing yet shows its model.
                model:      rollup_stage
                    .and_then(|stage| stage.model.clone())
                    .or(row.model),
                timing:     row.timing,
                stage:      UsageStageRef {
                    name: stage_display_name(graph, &row.node_id),
                    id:   row.node_id,
                },
                started_at: row.started_at,
                state:      row.state,
            }
        })
        .collect::<Vec<_>>();

    let sandboxes = match SandboxUsageStore::new(state.db_pool.clone())
        .for_run(id)
        .await
    {
        Ok(rows) => rows.into_iter().map(|row| row.usage).collect::<Vec<_>>(),
        Err(err) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"))
                .into_response();
        }
    };
    let response = RunUsage {
        sandbox_cost: sandbox_usage::total_cost(&sandboxes),
        sandboxes,
        by_model,
        stages,
        totals: RunUsageTotals {
            timing: totals_timing.into(),
            usage:  rollup.totals,
        },
    };

    (StatusCode::OK, Json(response)).into_response()
}

struct LiveUsageRow {
    node_id:      String,
    timing:       StageTiming,
    started_at:   Option<DateTime<Utc>>,
    state:        Option<StageState>,
    /// The latest visit's [`usage_model`](StageProjection::usage_model).
    model:        Option<ModelRef>,
    latest_visit: u32,
}

fn live_usage_rows(projection: &RunProjection, now: DateTime<Utc>) -> Vec<LiveUsageRow> {
    let mut row_indices = HashMap::<String, usize>::new();
    let mut rows = Vec::<LiveUsageRow>::new();

    for (stage_id, stage) in projection.iter_stages() {
        let node_id = stage_id.node_id();
        if projection.is_boundary_stage(node_id) || !stage_has_usage_row(stage) {
            continue;
        }

        let index = *row_indices.entry(node_id.to_string()).or_insert_with(|| {
            let index = rows.len();
            rows.push(LiveUsageRow {
                node_id:      node_id.to_string(),
                timing:       StageTiming::default(),
                started_at:   None,
                state:        None,
                model:        None,
                latest_visit: 0,
            });
            index
        });
        let row = &mut rows[index];
        let stage_timing = stage.live_timing(now);
        row.timing = row.timing.saturating_add(&stage_timing);

        if stage_id.visit() >= row.latest_visit {
            row.latest_visit = stage_id.visit();
            row.started_at = stage.started_at;
            row.state = Some(stage.effective_state());
            row.model = stage.usage_model();
        }
    }

    rows
}

fn stage_has_usage_row(stage: &StageProjection) -> bool {
    stage.completion.is_some()
        || stage.timing.is_some()
        || !usage_is_empty(&stage.usage)
        || stage.started_at.is_some()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use fabro_types::{
        ModelRef, RunGraph, RunGraphNode, RunProjection, StageHandler, StageModelUsage, StageState,
        first_event_seq, test_support,
    };

    use super::{humanize_segment, live_usage_rows, stage_display_name};

    /// A stage in flight that has reported nothing yet names the model the
    /// projection knows, old (only `provider_used`) or new (`model`).
    #[test]
    fn an_in_flight_acp_stage_names_its_model_before_any_usage() {
        let now = Utc::now();
        let mut projection =
            RunProjection::new("Test run".to_string(), test_support::test_run_spec(), now);
        let stage = projection.stage_entry("review", 1, first_event_seq(1));
        stage.started_at = Some(now);
        stage.state = StageState::Running;
        stage.model = Some(ModelRef::acp("claude-sonnet-5-5"));
        let stage = projection.stage_entry("plan", 1, first_event_seq(2));
        stage.started_at = Some(now);
        stage.state = StageState::Running;
        stage.provider_used = Some(StageModelUsage::new(
            StageModelUsage::MODE_ACP,
            Some("acp".to_string()),
            Some("claude-code-acp".to_string()),
        ));

        let rows = live_usage_rows(&projection, now);

        let models: Vec<_> = rows
            .iter()
            .map(|row| (row.node_id.as_str(), row.model.clone()))
            .collect();
        assert_eq!(models, [
            ("review", Some(ModelRef::acp("claude-sonnet-5-5"))),
            ("plan", Some(ModelRef::acp("claude-code-acp"))),
        ]);
    }

    fn graph(nodes: &[(&str, &str, StageHandler)]) -> RunGraph {
        let mut graph = RunGraph::new("deliver");
        for (id, label, kind) in nodes {
            graph.nodes.insert((*id).to_string(), RunGraphNode {
                label: (*label).to_string(),
                kind:  *kind,
            });
        }
        graph
    }

    #[test]
    fn stage_names_use_short_labels_and_humanize_gates_and_long_prompts() {
        let graph = graph(&[
            ("plan", "Plan rollout", StageHandler::Agent),
            ("implement.code", "implement.code", StageHandler::Agent),
            ("spec.gate", "Approve the spec?", StageHandler::Human),
            (
                "architecture.gaps_review",
                "Review the architecture for gaps and list each one",
                StageHandler::Agent,
            ),
            (
                "implement.inputs_ok",
                "implement.inputs_ok",
                StageHandler::Command,
            ),
            ("spec.inputs_ok", "Check inputs", StageHandler::Command),
            ("blank", "   ", StageHandler::Command),
            ("fan_out", "fan_out", StageHandler::Parallel),
        ]);

        assert_eq!(stage_display_name(&graph, "plan"), "Plan rollout");
        assert_eq!(stage_display_name(&graph, "implement.code"), "Code");
        assert_eq!(stage_display_name(&graph, "spec.gate"), "Gate");
        assert_eq!(
            stage_display_name(&graph, "architecture.gaps_review"),
            "Gaps review"
        );
        assert_eq!(
            stage_display_name(&graph, "implement.inputs_ok"),
            "Inputs ok"
        );
        assert_eq!(stage_display_name(&graph, "spec.inputs_ok"), "Check inputs");
        assert_eq!(stage_display_name(&graph, "blank"), "Blank");
        assert_eq!(stage_display_name(&graph, "fan_out"), "fan_out");
        assert_eq!(stage_display_name(&graph, "missing.node"), "missing.node");
    }

    #[test]
    fn humanize_segment_spaces_separators_and_capitalizes() {
        assert_eq!(humanize_segment("gaps_review"), "Gaps review");
        assert_eq!(humanize_segment("fix-up"), "Fix up");
        assert_eq!(humanize_segment("gate"), "Gate");
        assert_eq!(humanize_segment("_"), "_");
    }
}
