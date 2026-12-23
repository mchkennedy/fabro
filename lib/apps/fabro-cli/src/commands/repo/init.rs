#![expect(
    clippy::disallowed_methods,
    reason = "sync CLI `repo init` command: interactive prompts read from std::io::stdin"
)]

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use dialoguer::console::Term;
use dialoguer::theme::ColorfulTheme;
use dialoguer::{Input, Select};
use fabro_scaffold::preset::{self, Stack};
use fabro_scaffold::{
    ChangelogPath, Command, CommandSource, Confidence, GatePolicy, Gates, Pack, Profile,
    RenderedFile, ScaffoldRequest, WriteReport, detect, render,
};
use fabro_server::project_setup;
use tokio::process::Command as TokioCommand;
use tokio::task::spawn_blocking;

use crate::args::{RepoInitArgs, ServerTargetArgs};
use crate::command_context::CommandContext;

pub(super) fn git_repo_root() -> Result<PathBuf> {
    git_toplevel(None)?.context("not a git repository — run `git init` first")
}

/// The repository containing `dir` (the working directory when `None`), or
/// `None` when it is not inside one.
#[expect(
    clippy::disallowed_methods,
    reason = "Synchronous git helper for the sync parts of repo init; async callers use spawn_blocking."
)]
fn git_toplevel(dir: Option<&Path>) -> Result<Option<PathBuf>> {
    let mut command = std::process::Command::new("git");
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = command
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("failed to run git")?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(
        String::from_utf8(output.stdout)
            .context("git output was not valid UTF-8")?
            .trim(),
    )))
}

/// One line of git output, or `None` when the command fails or prints nothing.
#[expect(
    clippy::disallowed_methods,
    reason = "Synchronous git helper for the sync parts of repo init; async callers use spawn_blocking."
)]
fn git_line(root: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    let line = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !line.is_empty()).then_some(line)
}

/// What `repo init` did.
#[derive(Debug, Default)]
pub(crate) struct InitOutcome {
    pub(crate) pack:        Option<Pack>,
    pub(crate) created:     Vec<String>,
    pub(crate) overwritten: Vec<String>,
    pub(crate) skipped:     Vec<String>,
    pub(crate) dry_run:     bool,
}

/// Find the repository to initialize. A `path` that is not yet a git
/// repository is returned as it is: nothing is created until
/// [`prepare_root`], so a cancelled prompt leaves no empty repository behind.
fn resolve_root(args: &RepoInitArgs, base_ctx: &CommandContext) -> Result<PathBuf> {
    let Some(path) = args.path.as_ref() else {
        return git_repo_root();
    };
    let dir = base_ctx.cwd().join(path);
    if dir.is_dir() {
        if let Some(root) = git_toplevel(Some(&dir))? {
            return Ok(root);
        }
    }
    Ok(dir)
}

/// Create `root` and its git repository when either is missing. Called just
/// before the first file is written.
fn prepare_root(root: &Path) -> Result<()> {
    std::fs::create_dir_all(root)
        .with_context(|| format!("failed to create {}", root.display()))?;
    if git_toplevel(Some(root))?.is_some() {
        return Ok(());
    }
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(["init", "--quiet"])
        .output()
        .context("failed to run git")?;
    if !output.status.success() {
        bail!(
            "git init failed in {}: {}",
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn interactive(args: &RepoInitArgs, base_ctx: &CommandContext) -> bool {
    !args.yes
        && !args.dry_run
        && !base_ctx.json_output()
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal()
}

fn select(prompt: &str, items: &[&str], default: usize) -> Result<usize> {
    Ok(Select::with_theme(&ColorfulTheme::default())
        .with_prompt(prompt)
        .default(default)
        .items(items)
        .interact_on(&Term::stderr())?)
}

fn choose_pack(args: &RepoInitArgs, interactive: bool) -> Result<Pack> {
    if let Some(pack) = args.pack {
        return Ok(pack);
    }
    // Any sdlc-only flag is a choice of that pack.
    if args.stack.is_some() || args.gates.is_some() || args.changelog.is_some() {
        return Ok(Pack::Sdlc);
    }
    if !interactive {
        return Ok(Pack::Minimal);
    }
    let choice = select(
        "Which workflows should this project start with?",
        &[
            "Full delivery: spec, architecture review, implement, test, review",
            "Minimal: one hello workflow",
        ],
        0,
    )?;
    Ok(if choice == 0 {
        Pack::Sdlc
    } else {
        Pack::Minimal
    })
}

fn choose_gates(args: &RepoInitArgs, interactive: bool) -> Result<Gates> {
    if let Some(gates) = args.gates {
        return Ok(gates);
    }
    let mut gates = Gates::default();
    if !interactive {
        return Ok(gates);
    }
    let policies = [GatePolicy::Required, GatePolicy::Optional, GatePolicy::Off];
    let items = [
        "Required: always ask",
        "Optional: ask unless a run turns it off",
        "Off: never ask",
    ];
    for (prompt, gate) in [
        ("Human approval of each spec?", &mut gates.spec),
        ("Human approval of each plan?", &mut gates.architecture),
        (
            "Human approval before each pull request?",
            &mut gates.pre_pr,
        ),
    ] {
        let default = policies
            .iter()
            .position(|policy| policy == gate)
            .unwrap_or(0);
        *gate = policies[select(prompt, &items, default)?];
    }
    Ok(gates)
}

/// Where the changelog is kept beside the GitHub Releases. Only the team knows
/// whether its readers look in the repository, so nothing is assumed for them.
fn choose_changelog(args: &RepoInitArgs, interactive: bool) -> Result<Option<ChangelogPath>> {
    if args.changelog.is_some() || !interactive {
        return Ok(args.changelog.clone());
    }
    let choice = select(
        "Keep the changelog in the repository too? Each release then opens a pull request with its entry",
        &[
            "No, in the GitHub Releases only",
            "Yes, in one file",
            "Yes, a file for each release",
        ],
        0,
    )?;
    let suggested = match choice {
        0 => return Ok(None),
        1 => "CHANGELOG.md",
        _ => "docs/changelog/{version}.md",
    };
    let path = Input::<ChangelogPath>::with_theme(&ColorfulTheme::default())
        .with_prompt("Path of the changelog, where {date} and {version} are filled in")
        .with_initial_text(suggested)
        .interact_text_on(&Term::stderr())?;
    Ok(Some(path))
}

/// The repository's build tooling and git facts.
pub(super) fn profile_of(root: &Path, stack: Option<Stack>) -> Profile {
    let mut profile = match stack {
        Some(stack) => Profile {
            ecosystems: stack.ecosystem().into_iter().collect(),
            ..detect::detect(root)
        },
        None => detect::detect(root),
    };
    profile.repo.github_remote = git_line(root, &["remote", "get-url", "origin"])
        .map(|url| fabro_github::ssh_url_to_https(&url))
        .is_some_and(|url| fabro_github::parse_github_owner_repo(&url).is_ok());
    let branch = git_line(root, &[
        "symbolic-ref",
        "--short",
        "refs/remotes/origin/HEAD",
    ])
    .and_then(|head| head.strip_prefix("origin/").map(str::to_string))
    .or_else(|| git_line(root, &["symbolic-ref", "--short", "HEAD"]));
    if let Some(branch) = branch.filter(|branch| branch.split('/').all(preset::is_safe_name)) {
        profile.repo.default_branch = branch;
    }
    profile
}

/// Print the detected commands, one line each.
pub(super) fn print_profile(profile: &Profile, base_ctx: &CommandContext) {
    let printer = base_ctx.printer();
    let dim = console::Style::new().dim();
    let bold = console::Style::new().bold();
    if profile.is_generic() {
        fabro_util::printerr!(
            printer,
            "  No build tooling detected. The checks will run .fabro/checks.sh."
        );
        return;
    }
    for ecosystem in &profile.ecosystems {
        let manager = ecosystem.package_manager.as_deref().unwrap_or("");
        fabro_util::printerr!(
            printer,
            "  {} {}",
            bold.apply_to(format!("{} ({manager})", ecosystem.kind)),
            dim.apply_to(format!("in {}", ecosystem.root))
        );
        for (name, command) in ecosystem.commands.slots() {
            // The toolchain installer is long; its first words say enough.
            let shown = if name == "toolchain" {
                "install if missing"
            } else {
                command.run.as_str()
            };
            let note = if command.confidence == Confidence::Low {
                " (a guess)"
            } else {
                ""
            };
            fabro_util::printerr!(printer, "    {name:<13}{shown}{}", dim.apply_to(note));
        }
    }
}

/// Let the user replace or drop each detected command.
fn edit_commands(profile: &mut Profile) -> Result<()> {
    for ecosystem in &mut profile.ecosystems {
        let label = format!("{} in {}", ecosystem.kind, ecosystem.root);
        for (name, slot) in ecosystem.commands.slots_mut() {
            if name == "toolchain" {
                continue;
            }
            let current = slot.as_ref().map(|command| command.run.clone());
            let answer: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt(format!("{label}: {name} command (empty for none)"))
                .with_initial_text(current.clone().unwrap_or_default())
                .allow_empty(true)
                .interact_text_on(&Term::stderr())?;
            let answer = answer.trim();
            if Some(answer) == current.as_deref() {
                continue;
            }
            *slot = (!answer.is_empty())
                .then(|| Command::new(answer, CommandSource::User, Confidence::High));
        }
    }
    Ok(())
}

/// Check every rendered workflow with the engine, away from the repository,
/// so nothing is written unless all of them are valid. The server's web
/// setup runs the same check.
fn validate_rendered(files: &[RenderedFile]) -> Result<Vec<String>> {
    let diagnostics = project_setup::validate::validate_rendered(files)?;
    Ok(project_setup::validate::error_lines(&diagnostics))
}

fn print_written(report: &WriteReport, base_ctx: &CommandContext) {
    if base_ctx.json_output() {
        return;
    }
    let printer = base_ctx.printer();
    let green = console::Style::new().green();
    let yellow = console::Style::new().yellow();
    let dim = console::Style::new().dim();
    for path in report.created.iter().chain(&report.overwritten) {
        fabro_util::printerr!(printer, "  {} {}", green.apply_to("✔"), dim.apply_to(path));
    }
    for path in &report.skipped {
        fabro_util::printerr!(
            printer,
            "  {} {}",
            yellow.apply_to("-"),
            dim.apply_to(format!("{path} (exists, kept)"))
        );
    }
}

pub(crate) async fn run_init(
    args: &RepoInitArgs,
    base_ctx: &CommandContext,
) -> Result<InitOutcome> {
    let interactive = interactive(args, base_ctx);
    let pack = choose_pack(args, interactive)?;
    let repo_root = resolve_root(args, base_ctx)?;
    match pack {
        Pack::Minimal => init_minimal(args, &repo_root, base_ctx).await,
        Pack::Sdlc => init_sdlc(args, &repo_root, interactive, base_ctx).await,
    }
}

/// The original `repo init`: a project file, one hello workflow and the
/// sandbox bootstrap script. In a project that is already initialized it
/// writes only the files that are missing, such as a bootstrap script added
/// since, and fails when none are.
async fn init_minimal(
    args: &RepoInitArgs,
    repo_root: &Path,
    base_ctx: &CommandContext,
) -> Result<InitOutcome> {
    let printer = base_ctx.printer();
    let project_toml = repo_root.join(".fabro/project.toml");
    let initialized = project_toml.exists();
    // Detection runs only for the bootstrap script's toolchains.
    let files = render(&ScaffoldRequest {
        pack:          Pack::Minimal,
        project_name:  String::new(),
        gates:         Gates::default(),
        pull_requests: fabro_scaffold::PullRequests::default(),
        changelog:     None,
        profile:       profile_of(repo_root, args.stack),
    })?;
    if args.dry_run {
        return Ok(dry_run(
            Pack::Minimal,
            repo_root,
            &files,
            args.force,
            base_ctx,
        ));
    }
    prepare_root(repo_root)?;
    let report = fabro_scaffold::write_files(repo_root, &files, args.force)?;
    if initialized && report.created.is_empty() && report.overwritten.is_empty() {
        bail!(
            "already initialized — .fabro/project.toml exists at {}",
            project_toml.display()
        );
    }
    print_written(&report, base_ctx);

    if !base_ctx.json_output() {
        fabro_util::printerr!(
            printer,
            "\n{} Run a workflow with:\n\n  {}",
            console::Style::new()
                .bold()
                .apply_to("Project initialized!"),
            console::Style::new()
                .cyan()
                .bold()
                .apply_to("fabro run hello")
        );
        print_boat_next_step(base_ctx);
        check_github_app_installation(&args.target, base_ctx).await;
    }
    Ok(outcome(Pack::Minimal, report))
}

/// How to run on Boat, whose machines `.fabro/sandbox/bootstrap.sh` prepares.
fn print_boat_next_step(base_ctx: &CommandContext) {
    fabro_util::printerr!(
        base_ctx.printer(),
        "\nTo run on Boat, create a Boat environment in Settings → Environments and run with\n  {}\n.fabro/sandbox/bootstrap.sh prepares each new Boat machine.",
        console::Style::new()
            .cyan()
            .bold()
            .apply_to("--environment <id>")
    );
}

async fn init_sdlc(
    args: &RepoInitArgs,
    repo_root: &Path,
    interactive: bool,
    base_ctx: &CommandContext,
) -> Result<InitOutcome> {
    let printer = base_ctx.printer();
    let bold = console::Style::new().bold();
    let yellow = console::Style::new().yellow();
    let cyan = console::Style::new().cyan().bold();
    let quiet = base_ctx.json_output();

    let mut profile = profile_of(repo_root, args.stack);
    if !quiet {
        fabro_util::printerr!(printer, "{}", bold.apply_to("Project commands"));
        print_profile(&profile, base_ctx);
        fabro_util::printerr!(printer, "");
    }
    if interactive && !profile.is_generic() {
        // A list, not a yes/no: a yes/no shows its default as if it were
        // already answered.
        let keep = select(
            "Use these commands for the project's setup and checks?",
            &["Yes, use them", "No, let me edit them"],
            0,
        )? == 0;
        if !keep {
            edit_commands(&mut profile)?;
        }
    }
    let gates = choose_gates(args, interactive)?;
    let changelog = choose_changelog(args, interactive)?;
    let project_name = repo_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Project")
        .to_string();
    let github_remote = profile.repo.github_remote;
    let warnings = render::warnings(&profile);
    let files = render(&ScaffoldRequest {
        pack: Pack::Sdlc,
        project_name,
        gates,
        pull_requests: args.pull_requests.unwrap_or_default(),
        changelog,
        profile,
    })?;

    let errors = validate_rendered(&files)?;
    if !errors.is_empty() {
        bail!(
            "the generated workflows did not validate, so nothing was written:\n  {}",
            errors.join("\n  ")
        );
    }
    if args.dry_run {
        return Ok(dry_run(Pack::Sdlc, repo_root, &files, args.force, base_ctx));
    }

    prepare_root(repo_root)?;
    let report = fabro_scaffold::write_files(repo_root, &files, args.force)?;
    print_written(&report, base_ctx);
    if report.created.is_empty() && report.overwritten.is_empty() {
        bail!(
            "nothing to write — all {} files already exist; pass --force to overwrite them",
            report.skipped.len()
        );
    }

    if !quiet {
        for warning in &warnings {
            fabro_util::printerr!(printer, "\n  {} {warning}", yellow.apply_to("!"));
        }
        if !github_remote {
            fabro_util::printerr!(
                printer,
                "\n  {} No GitHub remote, so pull requests are off in each workflow.toml.\n    Runs in a Docker or Daytona environment clone from GitHub; add a remote and push,\n    then set `enabled = true` under [run.pull_request].",
                yellow.apply_to("!")
            );
        }
        fabro_util::printerr!(
            printer,
            "\n{} Commit the new files, then start a piece of work with:\n\n  {}\n\nSee .fabro/README.md for each workflow and the review gates.",
            bold.apply_to("Project initialized!"),
            cyan.apply_to("fabro run deliver -I slug=<name> -I request=\"<what you want>\"")
        );
        print_boat_next_step(base_ctx);
        if github_remote {
            check_github_app_installation(&args.target, base_ctx).await;
        }
    }
    Ok(outcome(Pack::Sdlc, report))
}

fn outcome(pack: Pack, report: WriteReport) -> InitOutcome {
    InitOutcome {
        pack:        Some(pack),
        created:     report.created,
        overwritten: report.overwritten,
        skipped:     report.skipped,
        dry_run:     false,
    }
}

/// Report what a real run would write, touching nothing.
fn dry_run(
    pack: Pack,
    repo_root: &Path,
    files: &[RenderedFile],
    force: bool,
    base_ctx: &CommandContext,
) -> InitOutcome {
    let mut outcome = InitOutcome {
        pack: Some(pack),
        dry_run: true,
        ..InitOutcome::default()
    };
    for file in files {
        let exists = repo_root.join(&file.path).exists();
        match (exists, force) {
            (false, _) => outcome.created.push(file.path.clone()),
            (true, true) => outcome.overwritten.push(file.path.clone()),
            (true, false) => outcome.skipped.push(file.path.clone()),
        }
    }
    if !base_ctx.json_output() {
        let printer = base_ctx.printer();
        let dim = console::Style::new().dim();
        fabro_util::printerr!(printer, "Would write to {}:", repo_root.display());
        for path in &outcome.created {
            fabro_util::printerr!(printer, "  + {}", dim.apply_to(path));
        }
        for path in &outcome.overwritten {
            fabro_util::printerr!(
                printer,
                "  ~ {}",
                dim.apply_to(format!("{path} (overwrite)"))
            );
        }
        for path in &outcome.skipped {
            fabro_util::printerr!(
                printer,
                "  - {}",
                dim.apply_to(format!("{path} (exists, kept)"))
            );
        }
    }
    outcome
}

async fn check_github_app_installation(target: &ServerTargetArgs, base_ctx: &CommandContext) {
    let printer = base_ctx.printer();
    // Get the git remote origin URL
    let output = match TokioCommand::new("git")
        .args(["remote", "get-url", "origin"])
        .output()
        .await
    {
        Ok(o) if o.status.success() => o,
        _ => {
            let yellow = console::Style::new().yellow();
            let dim = console::Style::new().dim();
            fabro_util::printerr!(
                printer,
                "\n  {} No git remote found — skipping GitHub check",
                yellow.apply_to("!")
            );
            fabro_util::printerr!(
                printer,
                "  {}",
                dim.apply_to(
                    "Run `git remote add origin <url>`, then `gh auth login` or `fabro install` to configure GitHub access"
                )
            );
            return;
        }
    };

    let remote_url = match String::from_utf8(output.stdout) {
        Ok(s) => s.trim().to_string(),
        Err(_) => return,
    };

    // Convert SSH URL to HTTPS and parse owner/repo
    let https_url = fabro_github::ssh_url_to_https(&remote_url);
    let Ok((owner, repo)) = fabro_github::parse_github_owner_repo(&https_url) else {
        return; // Not a GitHub repo — skip silently
    };

    let ctx = match base_ctx.with_target(target) {
        Ok(ctx) => ctx,
        Err(err) => {
            fabro_util::printerr!(
                printer,
                "\n  Warning: could not resolve fabro server settings: {err}"
            );
            return;
        }
    };

    let server = match ctx.server().await {
        Ok(server) => server,
        Err(err) => {
            fabro_util::printerr!(
                printer,
                "\n  Warning: could not connect to fabro server: {err}"
            );
            return;
        }
    };

    let check = match server.get_github_repo(&owner, &repo).await {
        Ok(response) => response,
        Err(err) => {
            fabro_util::printerr!(printer, "\n  Warning: could not check GitHub access: {err}");
            return;
        }
    };

    if check.accessible {
        let green = console::Style::new().green();
        fabro_util::printerr!(
            printer,
            "\n  {} GitHub access is configured for {owner}/{repo}",
            green.apply_to("✔")
        );
        return;
    }

    let yellow = console::Style::new().yellow();
    fabro_util::printerr!(
        printer,
        "\n  {} GitHub access is not available for {owner}/{repo}",
        yellow.apply_to("!")
    );
    if let Some(url) = &check.install_url {
        fabro_util::printerr!(printer, "  Install at: {url}");
    } else {
        fabro_util::printerr!(
            printer,
            "  Run `gh auth login` or `fabro install`, then try again."
        );
    }

    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        fabro_util::printerr!(printer, "  Press Enter to continue after installing...");
        let _ = spawn_blocking(|| {
            let mut buf = String::new();
            let _ = std::io::stdin().read_line(&mut buf);
        })
        .await;

        match server.get_github_repo(&owner, &repo).await {
            Ok(response) => {
                if response.accessible {
                    let green = console::Style::new().green();
                    fabro_util::printerr!(
                        printer,
                        "  {} GitHub access is configured for {owner}/{repo}",
                        green.apply_to("✔")
                    );
                } else {
                    fabro_util::printerr!(printer, "  GitHub access is still unavailable.");
                    if let Some(url) = &check.install_url {
                        fabro_util::printerr!(printer, "  Install at: {url}");
                    }
                }
            }
            Err(err) => {
                fabro_util::printerr!(
                    printer,
                    "  Warning: could not re-check GitHub access: {err}"
                );
            }
        }
    }
}
