use anyhow::{Result, anyhow};
use fabro_util::terminal::Styles;
use tracing::Instrument as _;

use crate::args::{AttachArgs, RunCommands, RunWorkerArgs, StartArgs};
use crate::command_context::CommandContext;
use crate::shared::print_json_pretty;
#[cfg(feature = "sleep_inhibitor")]
use crate::sleep_inhibitor;

mod acp_snapshot;
pub(crate) mod ask;
pub(crate) mod attach;
pub(crate) mod checkpoints;
pub(crate) mod command;
pub(crate) mod cp;
pub(crate) mod create;
pub(crate) mod diff;
pub(crate) mod events;
pub(crate) mod fork;
pub(crate) mod logs;
pub(crate) mod output;
pub(crate) mod overrides;
pub(crate) mod petri_stream;
mod petri_worker;
pub(crate) mod preview;
mod publish;
mod remote_workflow;
mod resolution;
pub(crate) mod resume;
pub(crate) mod retry;
pub(crate) mod rewind;
pub(crate) mod run_progress;
pub(crate) mod runner;
mod selection;
pub(crate) mod ssh;
mod stage_presentation;
pub(crate) mod start;
pub(crate) mod steer;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod timeline;
pub(crate) mod wait;

/// The credentials the server hands a run worker through its environment,
/// captured and scrubbed at startup: the worker's own token, and the run's
/// MCP token for its ACP agents when the run has Fabro's run tools.
#[derive(Default)]
pub(crate) struct WorkerCredentials {
    pub(crate) token:     Option<String>,
    pub(crate) mcp_token: Option<String>,
}

pub(crate) async fn dispatch(
    cmd: RunCommands,
    base_ctx: &CommandContext,
    worker_credentials: WorkerCredentials,
) -> Result<()> {
    let printer = base_ctx.printer();

    match cmd {
        RunCommands::Run(args) => Box::pin(command::execute(*args, base_ctx)).await,
        RunCommands::Create(args) => {
            let styles: &'static Styles = Box::leak(Box::new(Styles::detect_stderr()));
            let ctx = base_ctx.with_target(&args.target)?;
            let interruption = remote_workflow::Interruption::for_run_args(&args);
            let created_run = interruption
                .guard(Box::pin(create::create_run(
                    &ctx,
                    &args,
                    styles,
                    &interruption,
                )))
                .await?;
            if ctx.json_output() {
                print_json_pretty(&serde_json::json!({ "run_id": created_run.run_id }))?;
            } else {
                fabro_util::printout!(printer, "{}", created_run.run_id);
            }
            Ok(())
        }
        RunCommands::Start(StartArgs { server, run }) => {
            let ctx = base_ctx.with_target(&server)?;
            let client = ctx.server().await?;
            let run_id = client.resolve_run(&run).await?.id;
            start::start_run_with_client(client.as_ref(), &run_id, false).await?;
            if ctx.json_output() {
                print_json_pretty(&serde_json::json!({ "run_id": run_id }))?;
            }
            Ok(())
        }
        RunCommands::Attach(AttachArgs { server, run }) => {
            let styles: &'static Styles = Box::leak(Box::new(Styles::detect_stderr()));
            let ctx = base_ctx.with_target(&server)?;
            let client = ctx.server().await?;
            let run_id = client.resolve_run(&run).await?.id;
            let json = ctx.json_output();
            let exit_code = Box::pin(attach::attach_run_with_client(
                client.as_ref(),
                &run_id,
                false,
                styles,
                json,
                ctx.verbose(),
                printer,
            ))
            .await?;
            if exit_code != std::process::ExitCode::SUCCESS {
                std::process::exit(1);
            }
            Ok(())
        }
        RunCommands::RunWorker(RunWorkerArgs {
            server,
            storage_dir,
            run_dir,
            run_id,
            mode,
            fabro_home,
            dev_token_only,
        }) => {
            let mcp_token = worker_credentials
                .mcp_token
                .filter(|token| !token.trim().is_empty());
            let worker_token = worker_credentials
                .token
                .filter(|token| !token.trim().is_empty())
                .ok_or_else(|| {
                    anyhow!("FABRO_WORKER_TOKEN is required for worker subprocess auth")
                })?;
            let run_span = tracing::info_span!("run", id = %run_id);
            Box::pin(
                runner::execute(
                    run_id,
                    server,
                    storage_dir,
                    run_dir,
                    mode,
                    fabro_home,
                    dev_token_only,
                    &worker_token,
                    mcp_token.as_deref(),
                )
                .instrument(run_span),
            )
            .await
        }
        RunCommands::Diff(args) => Box::pin(diff::run(args, base_ctx)).await,
        RunCommands::Events(args) => {
            let styles = Styles::detect_stdout();
            Box::pin(events::run(&args, &styles, base_ctx)).await
        }
        RunCommands::Logs(args) => Box::pin(logs::run(&args, base_ctx)).await,
        RunCommands::Resume(args) => {
            let styles: &'static Styles = Box::leak(Box::new(Styles::detect_stderr()));
            #[cfg(feature = "sleep_inhibitor")]
            let _sleep_guard = {
                let ctx = base_ctx.with_target(&args.server)?;
                sleep_inhibitor::guard(ctx.user_settings().cli.exec.prevent_idle_sleep)
            };
            Box::pin(resume::resume_command(args, styles, base_ctx)).await
        }
        RunCommands::Retry(args) => retry::run(&args, base_ctx).await,
        RunCommands::Fork(args) => {
            let styles = Styles::detect_stderr();
            Box::pin(fork::run(&args, &styles, base_ctx)).await
        }
        RunCommands::Rewind(args) => {
            let styles = Styles::detect_stderr();
            Box::pin(rewind::run(&args, &styles, base_ctx)).await
        }
        RunCommands::Timeline(args) => {
            let styles = Styles::detect_stderr();
            timeline::run(&args, &styles, base_ctx).await
        }
        RunCommands::Wait(args) => {
            let styles = Styles::detect_stderr();
            Box::pin(wait::run(&args, &styles, base_ctx)).await
        }
        RunCommands::Steer(args) => steer::run(args, base_ctx).await,
        RunCommands::Ask(args) => ask::run(args, base_ctx).await,
    }
}
