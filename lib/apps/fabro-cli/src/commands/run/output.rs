use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result};
use cli_table::format::{Border, Justify, Separator};
use cli_table::{Cell, CellStruct, Style, Table};
use fabro_api::types;
use fabro_types::diagnostic::{Diagnostic, RelatedDiagnostic, Severity};
use fabro_types::{
    BlobRefEncoding, Conclusion, PullRequestLink, RunId, StageId, StageOutcome,
    parse_blob_ref_encoded,
};
use fabro_util::check_report::{CheckDetail, CheckReport, CheckResult, CheckSection, CheckStatus};
use fabro_util::error::render_with_causes;
use fabro_util::printer::Printer;
use fabro_util::terminal::Styles;
use fabro_util::text::strip_goal_decoration;
use indicatif::HumanDuration;
use lithos_llm::types::Usage;

use crate::server_client;
use crate::shared::{format_tokens_human, format_usd_micros, print_diagnostics, relative_path};

pub(crate) fn print_workflow_summary(
    workflow: &types::PreflightWorkflowSummary,
    graph_path_override: Option<&Path>,
    styles: &Styles,
    printer: Printer,
) {
    let graph_path = graph_path_override
        .map(relative_path)
        .or_else(|| {
            workflow.graph_path.as_deref().map(|path| {
                let path = Path::new(path);
                if path.is_absolute() {
                    relative_path(path)
                } else {
                    path.display().to_string()
                }
            })
        })
        .unwrap_or_else(|| "<inline>".to_string());
    let diagnostics = workflow
        .diagnostics
        .iter()
        .map(api_diagnostic_to_local)
        .collect::<Vec<_>>();

    fabro_util::printerr!(
        printer,
        "{} {} {}",
        styles.bold.apply_to("Workflow:"),
        workflow.name,
        styles.dim.apply_to(format!(
            "({} nodes, {} edges)",
            workflow.nodes, workflow.edges
        )),
    );
    fabro_util::printerr!(
        printer,
        "{} {}",
        styles.dim.apply_to("Graph:"),
        styles.dim.apply_to(graph_path),
    );

    if !workflow.goal.is_empty() {
        let stripped = strip_goal_decoration(&workflow.goal);
        fabro_util::printerr!(printer, "{} {stripped}\n", styles.bold.apply_to("Goal:"));
    }

    print_diagnostics(&diagnostics, styles, printer);
}

fn api_diagnostic_to_local(diagnostic: &types::WorkflowDiagnostic) -> Diagnostic {
    Diagnostic {
        rule:        diagnostic.rule.clone(),
        severity:    match diagnostic.severity {
            types::WorkflowDiagnosticSeverity::Error => Severity::Error,
            types::WorkflowDiagnosticSeverity::Warning => Severity::Warning,
            types::WorkflowDiagnosticSeverity::Info => Severity::Info,
        },
        message:     diagnostic.message.clone(),
        node_id:     diagnostic.node_id.clone(),
        edge:        diagnostic
            .edge
            .as_ref()
            .map(|edge| (edge[0].clone(), edge[1].clone())),
        fix:         diagnostic.fix.clone(),
        source_path: diagnostic.source_path.clone(),
        line:        diagnostic.line.and_then(|value| u32::try_from(value).ok()),
        column:      diagnostic
            .column
            .and_then(|value| u32::try_from(value).ok()),
        span_start:  diagnostic
            .span_start
            .and_then(|value| usize::try_from(value).ok()),
        span_len:    diagnostic
            .span_len
            .and_then(|value| usize::try_from(value).ok()),
        related:     diagnostic
            .related
            .iter()
            .map(|related| RelatedDiagnostic {
                message:     related.message.clone(),
                source_path: related.source_path.clone(),
                line:        related.line.and_then(|value| u32::try_from(value).ok()),
                column:      related.column.and_then(|value| u32::try_from(value).ok()),
            })
            .collect(),
    }
}

pub(crate) fn api_diagnostics_to_local(
    diagnostics: &[types::WorkflowDiagnostic],
) -> Vec<Diagnostic> {
    diagnostics.iter().map(api_diagnostic_to_local).collect()
}

pub(crate) fn api_check_report_to_local(report: &types::PreflightCheckReport) -> CheckReport {
    CheckReport {
        title:    report.title.clone(),
        sections: report
            .sections
            .iter()
            .map(|section| CheckSection {
                title:  section.title.clone(),
                checks: section
                    .checks
                    .iter()
                    .map(|check| CheckResult {
                        name:        check.name.clone(),
                        status:      match check.status {
                            types::PreflightCheckResultStatus::Pass => CheckStatus::Pass,
                            types::PreflightCheckResultStatus::Warning => CheckStatus::Warning,
                            types::PreflightCheckResultStatus::Error => CheckStatus::Error,
                        },
                        summary:     check.summary.clone(),
                        details:     check
                            .details
                            .iter()
                            .map(|detail| CheckDetail {
                                text: detail.text.clone(),
                                warn: detail.warn,
                            })
                            .collect(),
                        remediation: check.remediation.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

pub(crate) async fn print_run_summary_with_client(
    client: &server_client::Client,
    run_id: &fabro_types::RunId,
    styles: &Styles,
    printer: Printer,
) -> Result<()> {
    let run_state = client.get_run_state(run_id).await?;
    let conclusion = run_state.conclusion.clone();
    let pr_url = run_state
        .pull_request
        .as_ref()
        .map(PullRequestLink::html_url);
    let Some(conclusion) = conclusion else {
        return Ok(());
    };

    // The sandbox lines are extra: a server that cannot answer gets none.
    let sandbox = client
        .retrieve_run_usage(run_id)
        .await
        .map(|usage| sandbox_lines(&usage, conclusion.usage.as_ref()))
        .unwrap_or_default();
    print_run_conclusion(
        &conclusion,
        run_id,
        None,
        pr_url.as_deref(),
        &sandbox,
        styles,
        printer,
    );
    let final_output = resolve_final_output_with_client(client, run_id, &run_state).await?;
    print_final_output(final_output.as_deref(), styles, printer);
    print_assets_with_client(client, run_id, styles, printer).await?;
    Ok(())
}

pub(crate) fn print_run_conclusion(
    conclusion: &Conclusion,
    run_id: impl std::fmt::Display,
    pushed_branch: Option<&str>,
    pr_url: Option<&str>,
    sandbox_lines: &[String],
    styles: &Styles,
    printer: Printer,
) {
    let run_id = run_id.to_string();
    fabro_util::printerr!(printer, "\n{}", styles.bold.apply_to("=== Run Result ==="));
    fabro_util::printerr!(
        printer,
        "{}",
        styles.dim.apply_to(format!("Run:       {run_id}"))
    );

    let status_str = conclusion.status.to_string().to_uppercase();
    let status_color = match conclusion.status {
        StageOutcome::Succeeded | StageOutcome::PartiallySucceeded => &styles.bold_green,
        _ => &styles.bold_red,
    };
    fabro_util::printerr!(printer, "Status:    {}", status_color.apply_to(&status_str));
    fabro_util::printerr!(
        printer,
        "Duration:  {}",
        HumanDuration(Duration::from_millis(conclusion.timing.wall_time_ms))
    );

    if let Some(usage) = conclusion.usage {
        for line in usage_lines(&usage) {
            fabro_util::printerr!(printer, "{}", styles.dim.apply_to(line));
        }
    }
    for line in sandbox_lines {
        fabro_util::printerr!(printer, "{}", styles.dim.apply_to(line));
    }

    if let Some(ref failure) = conclusion.failure {
        let rendered = render_with_causes(&failure.detail.message, &failure.detail.causes);
        fabro_util::printerr!(printer, "Failure:   {}", styles.red.apply_to(rendered));
    }

    if pushed_branch.is_some() || pr_url.is_some() {
        fabro_util::printerr!(printer, "");
        if let Some(branch) = pushed_branch {
            fabro_util::printerr!(
                printer,
                "{} {branch}",
                styles.bold.apply_to("Pushed branch:")
            );
        }
        if let Some(url) = pr_url {
            fabro_util::printerr!(printer, "{} {url}", styles.bold.apply_to("Pull request:"));
        }
    }
}

/// The run summary's usage lines: the cost with the tokens, or the cost
/// alone when the run reported a cost and no tokens (an ACP agent may), or
/// the tokens alone when nothing priced them; then the cache and reasoning
/// breakdowns.
fn usage_lines(usage: &Usage) -> Vec<String> {
    let total_tokens = usage.total_tokens();
    let cost_usd_micros = usage
        .cost
        .map(|cost| cost.usd_micros)
        .filter(|micros| *micros > 0);
    let mut lines = Vec::new();
    match (total_tokens > 0, cost_usd_micros) {
        (true, Some(micros)) => lines.push(format!(
            "Cost:      {} ({} toks)",
            format_usd_micros(micros),
            format_tokens_human(total_tokens)
        )),
        (false, Some(micros)) => lines.push(format!("Cost:      {}", format_usd_micros(micros))),
        (_, None) if usage.cost.is_none() => {
            lines.push(format!("Toks:      {}", format_tokens_human(total_tokens)));
        }
        (_, None) => {}
    }
    if total_tokens > 0 {
        if usage.tokens.cache_read > 0 || usage.tokens.cache_write > 0 {
            lines.push(format!(
                "Cache:     {} read, {} write",
                format_tokens_human(usage.tokens.cache_read),
                format_tokens_human(usage.tokens.cache_write),
            ));
        }
        if usage.tokens.reasoning > 0 {
            lines.push(format!(
                "Reasoning: {} tokens",
                format_tokens_human(usage.tokens.reasoning),
            ));
        }
    }
    lines
}

/// The run summary's sandbox lines, beside the models' `Cost:`: what the
/// run's sandboxes billed, and the run's total when both parts have a known
/// cost. A run with no recorded sandbox usage (any provider but Boat) gets
/// none.
fn sandbox_lines(usage: &types::RunUsage, models: Option<&Usage>) -> Vec<String> {
    if usage.sandboxes.is_empty() {
        return Vec::new();
    }
    let count = usage.sandboxes.len();
    let machines = if count == 1 {
        "1 machine".to_string()
    } else {
        format!("{count} machines")
    };
    let billed: u64 = usage
        .sandboxes
        .iter()
        .map(|sandbox| sandbox.billed_seconds)
        .sum();
    let billed = HumanDuration(Duration::from_secs(billed));
    let mut lines = vec![match usage.sandbox_cost {
        Some(cost) => format!(
            "Sandbox:   {} ({machines}, {billed} billed)",
            format_usd_micros(cost.usd_micros)
        ),
        None => format!("Sandbox:   {billed} billed ({machines}, cost unknown)"),
    }];
    let model_cost = match models {
        None => Some(0),
        Some(models) if models.total_tokens() == 0 && models.cost.is_none() => Some(0),
        Some(models) => models.cost.map(|cost| cost.usd_micros),
    };
    if let (Some(sandboxes), Some(models)) = (usage.sandbox_cost, model_cost) {
        lines.push(format!(
            "Total:     {} (models and sandboxes)",
            format_usd_micros(models + sandboxes.usd_micros)
        ));
    }
    lines
}

pub(crate) fn print_final_output(output: Option<&str>, styles: &Styles, printer: Printer) {
    let Some(output) = output else {
        return;
    };
    let text = output.trim();
    if !text.is_empty() {
        fabro_util::printerr!(printer, "\n{}", styles.bold.apply_to("=== Output ==="));
        fabro_util::printerr!(printer, "{}", styles.render_markdown(text));
    }
}

/// The run's final output: the response of the last stage that produced
/// one, resolved from the blob table when the projection holds a blob
/// reference in its place.
async fn resolve_final_output_with_client(
    client: &server_client::Client,
    run_id: &RunId,
    run_state: &server_client::RunProjection,
) -> Result<Option<String>> {
    let responses = run_state
        .iter_stages()
        .filter_map(|(_, stage)| stage.response.clone())
        .collect::<Vec<_>>();
    for response in responses.iter().rev() {
        let Some(output) = resolve_response_string(client, run_id, response).await? else {
            continue;
        };
        if !output.trim().is_empty() {
            return Ok(Some(output));
        }
    }

    Ok(None)
}

async fn resolve_response_string(
    client: &server_client::Client,
    run_id: &RunId,
    response: &str,
) -> Result<Option<String>> {
    let Some((blob_hash, encoding)) = parse_blob_ref_encoded(response) else {
        return Ok(Some(response.to_string()));
    };

    let Some(bytes) = client.read_run_blob(run_id, &blob_hash).await? else {
        return Ok(None);
    };
    match encoding {
        BlobRefEncoding::Text => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        BlobRefEncoding::Json => {
            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .context("blob-backed final output should be valid JSON")?;
            Ok(Some(match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            }))
        }
    }
}

async fn list_artifact_display_entries_with_client(
    client: &server_client::Client,
    run_id: &RunId,
) -> Result<Vec<(StageId, u32, String)>> {
    let mut entries = Vec::new();
    for entry in client.list_run_artifacts(run_id).await? {
        let retry = u32::try_from(entry.retry)
            .context("server returned invalid negative artifact retry")?;
        let stage_id = entry
            .stage_id
            .parse()
            .context("server returned invalid artifact stage ID")?;
        entries.push((stage_id, retry, entry.relative_path));
    }
    entries.sort();
    Ok(entries)
}

async fn print_assets_with_client(
    client: &server_client::Client,
    run_id: &RunId,
    styles: &Styles,
    printer: Printer,
) -> Result<()> {
    let entries = list_artifact_display_entries_with_client(client, run_id).await?;
    if entries.is_empty() {
        return Ok(());
    }

    let use_color = styles.use_color;

    let title: Vec<CellStruct> = vec![
        "STAGE".cell().bold(use_color),
        "RETRY".cell().bold(use_color).justify(Justify::Right),
        "PATH".cell().bold(use_color),
    ];

    let rows: Vec<Vec<CellStruct>> = entries
        .iter()
        .map(|(stage_id, retry, relative_path)| {
            vec![
                stage_id.to_string().cell().bold(use_color),
                retry.cell().justify(Justify::Right),
                relative_path.clone().cell(),
            ]
        })
        .collect();

    let color_choice = if use_color {
        cli_table::ColorChoice::Auto
    } else {
        cli_table::ColorChoice::Never
    };
    let table = rows
        .table()
        .title(title)
        .color_choice(color_choice)
        .border(Border::builder().build())
        .separator(Separator::builder().build());

    fabro_util::printerr!(printer, "\n{}", styles.bold.apply_to("=== Artifacts ==="));
    fabro_util::printerr!(
        printer,
        "{}",
        table
            .display()
            .expect("rendering the artifacts table should succeed")
    );
    fabro_util::printerr!(
        printer,
        "{}",
        styles.dim.apply_to(format!(
            "Copy with: fabro artifact cp {run_id}:<path> <dest> --stage <node@visit> --retry <retry>"
        ))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use fabro_api::types;
    use fabro_types::{SandboxProviderKind, SandboxUsage};
    use lithos_llm::types::{Cost, CostSource, TokenCounts, Usage};

    use super::{sandbox_lines, usage_lines};

    fn cost(usd_micros: u64) -> Cost {
        Cost {
            usd_micros,
            source: CostSource::Provider,
        }
    }

    /// An ACP agent may report a cost and no tokens: the summary prints it.
    #[test]
    fn a_cost_with_no_tokens_is_printed() {
        let usage = Usage {
            tokens: TokenCounts::default(),
            cost:   Some(cost(250_000)),
        };
        assert_eq!(usage_lines(&usage), ["Cost:      $0.25"]);
    }

    #[test]
    fn tokens_print_with_their_cost_or_alone() {
        let tokens = TokenCounts {
            input: 1_000,
            output: 500,
            ..TokenCounts::default()
        };
        let priced = Usage {
            tokens,
            cost: Some(cost(250_000)),
        };
        assert_eq!(usage_lines(&priced), ["Cost:      $0.25 (1.5k toks)"]);
        let unpriced = Usage::from(tokens);
        assert_eq!(usage_lines(&unpriced), ["Toks:      1.5k"]);
    }

    fn run_usage(sandboxes: &[(u64, Option<u64>)]) -> types::RunUsage {
        let sandboxes: Vec<SandboxUsage> = sandboxes
            .iter()
            .enumerate()
            .map(|(index, (billed, cost_micros))| SandboxUsage {
                provider:          SandboxProviderKind::BOAT,
                sandbox_id:        format!("bx_{index}"),
                size:              None,
                billed_seconds:    *billed,
                machine_seconds:   None,
                cost:              cost_micros.map(cost),
                peak_cpu:          None,
                peak_memory_bytes: None,
                oom_kills:         None,
                running:           false,
                captured_at:       chrono::Utc::now(),
            })
            .collect();
        let sandbox_cost = sandboxes
            .iter()
            .map(|sandbox| sandbox.cost.map(|cost| cost.usd_micros))
            .sum::<Option<u64>>()
            .map(cost);
        serde_json::from_value(serde_json::json!({
            "stages": [],
            "totals": { "timing": { "wall_time_ms": 0, "inference_time_ms": 0, "tool_time_ms": 0, "active_time_ms": 0 }, "usage": { "tokens": TokenCounts::default() } },
            "by_model": [],
            "sandboxes": sandboxes,
            "sandbox_cost": sandbox_cost,
        }))
        .expect("a run usage")
    }

    #[test]
    fn a_run_without_sandbox_usage_prints_no_sandbox_line() {
        assert!(sandbox_lines(&run_usage(&[]), None).is_empty());
    }

    #[test]
    fn sandbox_usage_prints_beside_the_models_cost_with_the_runs_total() {
        let models = Usage {
            tokens: TokenCounts {
                input: 1_000,
                ..TokenCounts::default()
            },
            cost:   Some(cost(250_000)),
        };
        assert_eq!(
            sandbox_lines(
                &run_usage(&[(1800, Some(18_000)), (600, Some(6_000))]),
                Some(&models)
            ),
            [
                "Sandbox:   $0.02 (2 machines, 40 minutes billed)",
                "Total:     $0.27 (models and sandboxes)",
            ]
        );
    }

    /// An ACP agent's tokens with no cost: the sandbox line still prints,
    /// and no total is made up.
    #[test]
    fn no_total_is_printed_when_a_part_has_no_known_cost() {
        let unpriced = Usage::from(TokenCounts {
            input: 1_000,
            ..TokenCounts::default()
        });
        assert_eq!(
            sandbox_lines(&run_usage(&[(600, Some(6_000))]), Some(&unpriced)),
            ["Sandbox:   $0.01 (1 machine, 10 minutes billed)"]
        );
        assert_eq!(sandbox_lines(&run_usage(&[(60, None)]), None), [
            "Sandbox:   60 seconds billed (1 machine, cost unknown)"
        ]);
    }
}
