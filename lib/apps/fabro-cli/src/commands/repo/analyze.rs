use anyhow::Result;
use fabro_scaffold::render;

use super::init::{git_repo_root, print_profile, profile_of};
use crate::args::RepoAnalyzeArgs;
use crate::command_context::CommandContext;
use crate::shared::print_json_pretty;

/// Print what `repo init` would detect in a repository. Reads files only.
pub(crate) fn run(args: &RepoAnalyzeArgs, base_ctx: &CommandContext) -> Result<()> {
    let root = match args.path.as_ref() {
        Some(path) => base_ctx.cwd().join(path),
        None => git_repo_root()?,
    };
    let profile = profile_of(&root, None);
    if base_ctx.json_output() {
        return print_json_pretty(&profile);
    }
    let printer = base_ctx.printer();
    print_profile(&profile, base_ctx);
    for warning in render::warnings(&profile) {
        fabro_util::printerr!(
            printer,
            "  {} {warning}",
            console::Style::new().yellow().apply_to("!")
        );
    }
    let repo = &profile.repo;
    fabro_util::printerr!(
        printer,
        "\n  GitHub remote: {}   default branch: {}",
        if repo.github_remote { "yes" } else { "no" },
        repo.default_branch
    );
    if !repo.agent_docs.is_empty() {
        fabro_util::printerr!(printer, "  Guidance files: {}", repo.agent_docs.join(", "));
    }
    if !repo.private_registries.is_empty() {
        fabro_util::printerr!(
            printer,
            "  Private registry config: {}",
            repo.private_registries.join(", ")
        );
    }
    Ok(())
}
