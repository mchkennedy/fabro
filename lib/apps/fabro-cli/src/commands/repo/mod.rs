pub(crate) mod analyze;
pub(crate) mod deinit;
pub(crate) mod init;

use anyhow::Result;

use crate::args::{RepoCommand, RepoInitArgs, RepoNamespace};
use crate::command_context::CommandContext;
use crate::shared::print_json_pretty;

pub(crate) async fn dispatch(ns: RepoNamespace, base_ctx: &CommandContext) -> Result<()> {
    match ns.command {
        RepoCommand::Init(args) => init(&args, base_ctx).await,
        RepoCommand::Analyze(args) => analyze::run(&args, base_ctx),
        RepoCommand::Deinit => {
            let removed = deinit::run_deinit(base_ctx)?;
            if base_ctx.json_output() {
                print_json_pretty(&serde_json::json!({ "removed": removed }))?;
            }
            Ok(())
        }
    }
}

/// `fabro repo init`, also reachable as `fabro init`.
pub(crate) async fn init(args: &RepoInitArgs, base_ctx: &CommandContext) -> Result<()> {
    let outcome = init::run_init(args, base_ctx).await?;
    if base_ctx.json_output() {
        let mut json = serde_json::json!({ "created": outcome.created });
        if !outcome.overwritten.is_empty() {
            json["overwritten"] = serde_json::json!(outcome.overwritten);
        }
        if !outcome.skipped.is_empty() {
            json["skipped"] = serde_json::json!(outcome.skipped);
        }
        if let Some(pack) = outcome
            .pack
            .filter(|pack| *pack != fabro_scaffold::Pack::Minimal)
        {
            json["pack"] = serde_json::json!(pack);
        }
        if outcome.dry_run {
            json["dry_run"] = serde_json::json!(true);
        }
        print_json_pretty(&json)?;
    }
    Ok(())
}
