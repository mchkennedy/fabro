use std::collections::{BTreeMap, BTreeSet, HashMap};

use fabro_types::GitHubRepositorySlug;
use fabro_types::settings::InterpString;
use fabro_types::settings::interp::ResolveCtx;
use fabro_types::settings::run::{
    AcpAgentCatalogEntry, AcpAgentSettings, ArtifactsSettings, GitAuthorSettings, HookDefinition,
    HookType, InterviewProviderSettings, McpServerSettings, McpTransport, MergeStrategy,
    NotificationProviderSettings, NotificationRouteSettings, PullRequestSettings, ResolvedMcpEntry,
    RunAgentSettings, RunBranchSettings, RunCheckpointSettings, RunCloneSettings,
    RunExecutionSettings, RunGitSettings, RunGoal, RunIntegrationsGithubSettings,
    RunIntegrationsSettings, RunInterviewsSettings, RunModelControls, RunModelSettings,
    RunNamespace, RunScmSettings, ScmGitHubSettings, TlsMode,
};
use fabro_util::workspace_glob::WorkspaceGlob;

use super::{ResolveError, resolve_run_environment};
use crate::{
    EnvironmentLayer, HookAgentMarker, HookEntry, HookTlsMode, InterviewProviderLayer,
    InterviewsLayer, McpEntryLayer, MergeMap, ModelRefOrSplice, NotificationProviderLayer,
    NotificationRouteLayer, RunAgentLayer, RunArtifactsLayer, RunCheckpointLayer, RunCloneLayer,
    RunExecutionLayer, RunGitLayer, RunGoalLayer, RunIntegrationsGithubLayer, RunIntegrationsLayer,
    RunLayer, RunModelLayer, RunPullRequestLayer, RunRunBranchLayer, RunScmLayer, StickyMap,
    StringOrSplice,
};

pub fn resolve_run(
    layer: &RunLayer,
    environments: &MergeMap<EnvironmentLayer>,
    mcp_server_catalog: &HashMap<String, McpServerSettings>,
    acp_agent_catalog: &HashMap<String, AcpAgentCatalogEntry>,
    errors: &mut Vec<ResolveError>,
) -> RunNamespace {
    let clone = resolve_clone(layer.clone.as_ref(), errors);
    let run_branch = resolve_run_branch(layer.run_branch.as_ref());
    let pull_request = resolve_pull_request(layer.pull_request.as_ref());
    if pull_request.is_some() && (!run_branch.enabled || !run_branch.push) {
        errors.push(ResolveError::Invalid {
            path:   "run.pull_request".to_string(),
            reason: "run.pull_request.enabled requires run.run_branch.enabled and \
                     run.run_branch.push"
                .to_string(),
        });
    }

    super::warn_if_demoted_template("run.working_dir", layer.working_dir.as_deref());

    RunNamespace {
        goal: resolve_goal(layer.goal.as_ref()),
        working_dir: layer.working_dir.clone(),
        metadata: layer.metadata.clone().into_inner(),
        inputs: layer.inputs.clone().unwrap_or_default(),
        model: resolve_model(layer.model.as_ref()),
        git: resolve_git(layer.git.as_ref()),
        execution: resolve_execution(layer.execution.as_ref()),
        checkpoint: resolve_checkpoint(layer.checkpoint.as_ref()),
        clone,
        run_branch,
        environment: resolve_run_environment(layer.environment.as_ref(), environments, errors),
        notifications: layer
            .notifications
            .iter()
            .map(|(name, route)| (name.clone(), resolve_notification_route(route)))
            .collect(),
        interviews: resolve_interviews(layer.interviews.as_ref()),
        agent: resolve_agent(
            layer.agent.as_ref(),
            mcp_server_catalog,
            acp_agent_catalog,
            errors,
        ),
        hooks: layer
            .hooks
            .iter()
            .enumerate()
            .map(|(index, hook)| resolve_hook(hook, index, acp_agent_catalog, errors))
            .collect(),
        scm: resolve_scm(layer.scm.as_ref()),
        pull_request,
        artifacts: resolve_artifacts(layer.artifacts.as_ref(), errors),
        integrations: resolve_integrations(layer.integrations.as_ref(), errors),
    }
}

fn resolve_integrations(
    layer: Option<&RunIntegrationsLayer>,
    errors: &mut Vec<ResolveError>,
) -> RunIntegrationsSettings {
    let github = layer
        .and_then(|integrations| integrations.github.as_ref())
        .map(|github| resolve_integrations_github(github, errors))
        .unwrap_or_default();
    RunIntegrationsSettings { github }
}

/// GitHub caps one installation token at 500 repositories; the implicit run
/// origin takes one slot.
const MAX_ADDITIONAL_REPOSITORIES: usize = 499;

fn resolve_integrations_github(
    github: &RunIntegrationsGithubLayer,
    errors: &mut Vec<ResolveError>,
) -> RunIntegrationsGithubSettings {
    // Collapse `Option<HashMap<...>>` -> `HashMap<...>`: both `None`
    // and `Some({})` resolve to an empty map (no token requested).
    // The presence distinction is only meaningful at merge time. The same
    // collapse applies to `additional_repositories` (`Some(vec![])` is an
    // explicit clear that resolves to the empty set).
    let permissions = github.permissions.clone().unwrap_or_default();
    let raw_repositories = github
        .additional_repositories
        .as_deref()
        .unwrap_or_default();

    if raw_repositories.len() > MAX_ADDITIONAL_REPOSITORIES {
        errors.push(ResolveError::Invalid {
            path:   "run.integrations.github.additional_repositories".to_string(),
            reason: format!(
                "at most {MAX_ADDITIONAL_REPOSITORIES} additional repositories are supported (the \
                 run origin takes the remaining slot of GitHub's 500-repository token limit), got \
                 {}",
                raw_repositories.len()
            ),
        });
    }

    let mut additional_repositories: BTreeSet<GitHubRepositorySlug> = BTreeSet::new();
    for (index, value) in raw_repositories.iter().enumerate() {
        let path = format!("run.integrations.github.additional_repositories[{index}]");
        let Ok(slug) = value.parse::<GitHubRepositorySlug>() else {
            errors.push(ResolveError::Invalid {
                path,
                reason: format!(
                    "`{value}` is not a full GitHub `owner/repository` slug (no scheme, host, \
                     ref, or extra path component)"
                ),
            });
            continue;
        };
        if let Some(existing) = additional_repositories.get(&slug) {
            errors.push(ResolveError::Invalid {
                path,
                reason: format!(
                    "`{value}` duplicates `{existing}` (repository identity is case-insensitive)"
                ),
            });
            continue;
        }
        if let Some(first) = additional_repositories.first() {
            if !first.same_owner(&slug) {
                errors.push(ResolveError::Invalid {
                    path,
                    reason: format!(
                        "`{value}` has owner `{}` but `{first}` has owner `{}`; all repositories \
                         must share one owner because one GitHub App installation covers one \
                         account",
                        slug.owner(),
                        first.owner()
                    ),
                });
                continue;
            }
        }
        additional_repositories.insert(slug);
    }

    if !additional_repositories.is_empty() {
        validate_additional_repository_permissions(&permissions, errors);
    }

    RunIntegrationsGithubSettings {
        permissions,
        additional_repositories,
    }
}

/// A non-empty additional-repository set needs a token that can reach
/// repository contents. Only a literal `contents` value is checked here; a
/// templated value is re-checked after interpolation at the runtime boundary.
fn validate_additional_repository_permissions(
    permissions: &HashMap<String, InterpString>,
    errors: &mut Vec<ResolveError>,
) {
    if permissions.is_empty() {
        errors.push(ResolveError::Invalid {
            path:   "run.integrations.github.additional_repositories".to_string(),
            reason: "additional repositories require [run.integrations.github.permissions] with \
                     a `contents` permission; a higher layer may have cleared the permissions"
                .to_string(),
        });
        return;
    }
    let Some(contents) = permissions.get("contents") else {
        errors.push(ResolveError::Invalid {
            path:   "run.integrations.github.permissions".to_string(),
            reason: "additional repositories require the `contents` permission (`read` or \
                     `write`)"
                .to_string(),
        });
        return;
    };
    if let Ok(literal) = contents.resolve_with(&mut ResolveCtx::new()) {
        if !RunIntegrationsGithubSettings::contents_permission_allows_repository_access(&literal) {
            errors.push(ResolveError::Invalid {
                path:   "run.integrations.github.permissions.contents".to_string(),
                reason: format!(
                    "additional repositories require `contents = \"read\"` or `contents = \
                     \"write\"`, got `{literal}`"
                ),
            });
        }
    }
}

fn resolve_goal(goal: Option<&RunGoalLayer>) -> Option<RunGoal> {
    match goal? {
        RunGoalLayer::Inline(value) => Some(RunGoal::Inline(value.clone())),
        RunGoalLayer::File { file } => Some(RunGoal::File(file.clone())),
    }
}

fn resolve_model(model: Option<&RunModelLayer>) -> RunModelSettings {
    let Some(model) = model else {
        return RunModelSettings::default();
    };

    super::warn_if_demoted_template("run.model.provider", model.provider.as_deref());
    super::warn_if_demoted_template("run.model.name", model.name.as_deref());

    RunModelSettings {
        provider:  model.provider.clone(),
        name:      model.name.clone(),
        fallbacks: model
            .fallbacks
            .iter()
            .map(|(requested_model, chain)| {
                let chain = chain
                    .iter()
                    .filter_map(|entry| match entry {
                        ModelRefOrSplice::ModelRef(model_ref) => Some(model_ref.clone()),
                        ModelRefOrSplice::Splice => None,
                    })
                    .collect();
                (requested_model.clone(), chain)
            })
            .collect::<BTreeMap<_, _>>(),
        controls:  model
            .controls
            .as_ref()
            .map(|c| RunModelControls {
                reasoning_effort: c.reasoning_effort.clone(),
                speed:            c.speed.clone(),
            })
            .unwrap_or_default(),
    }
}

fn resolve_git(git: Option<&RunGitLayer>) -> RunGitSettings {
    let author = git.and_then(|git| git.author.as_ref());
    if let Some(author) = author {
        super::warn_if_demoted_template("run.git.author.name", author.name.as_deref());
        super::warn_if_demoted_template("run.git.author.email", author.email.as_deref());
    }
    RunGitSettings {
        author: author.map(|author| GitAuthorSettings {
            name:  author.name.clone(),
            email: author.email.clone(),
        }),
    }
}

fn resolve_execution(execution: Option<&RunExecutionLayer>) -> RunExecutionSettings {
    let execution = execution.expect("defaults.toml should provide run.execution defaults");

    RunExecutionSettings {
        mode:     execution
            .mode
            .expect("defaults.toml should provide run.execution.mode"),
        approval: execution
            .approval
            .expect("defaults.toml should provide run.execution.approval"),
    }
}

fn resolve_checkpoint(checkpoint: Option<&RunCheckpointLayer>) -> RunCheckpointSettings {
    RunCheckpointSettings {
        exclude_globs:     checkpoint
            .map(|checkpoint| checkpoint.exclude_globs.clone())
            .unwrap_or_default(),
        skip_git_hooks:    checkpoint
            .and_then(|checkpoint| checkpoint.skip_git_hooks)
            .unwrap_or(false),
        commit_timeout_ms: checkpoint
            .and_then(|checkpoint| checkpoint.commit_timeout)
            .map_or(
                RunCheckpointSettings::DEFAULT_COMMIT_TIMEOUT_MS,
                |timeout| timeout.as_millis(),
            ),
    }
}

fn resolve_clone(
    clone: Option<&RunCloneLayer>,
    errors: &mut Vec<ResolveError>,
) -> RunCloneSettings {
    let mut depth = clone
        .and_then(|clone| clone.depth)
        .unwrap_or(RunCloneSettings::DEFAULT_DEPTH);
    if depth < 0 {
        errors.push(ResolveError::Invalid {
            path:   "run.clone.depth".to_string(),
            reason: "depth must be at least 0".to_string(),
        });
        depth = RunCloneSettings::DEFAULT_DEPTH;
    }

    RunCloneSettings {
        enabled: clone.and_then(|clone| clone.enabled).unwrap_or(true),
        depth,
    }
}

fn resolve_run_branch(run_branch: Option<&RunRunBranchLayer>) -> RunBranchSettings {
    RunBranchSettings {
        enabled: run_branch
            .and_then(|run_branch| run_branch.enabled)
            .unwrap_or(true),
        push:    run_branch
            .and_then(|run_branch| run_branch.push)
            .unwrap_or(true),
    }
}

fn resolve_notification_route(route: &NotificationRouteLayer) -> NotificationRouteSettings {
    NotificationRouteSettings {
        enabled:  route.enabled.unwrap_or(false),
        provider: route.provider.clone(),
        events:   route
            .events
            .iter()
            .filter_map(|event| match event {
                StringOrSplice::Value(value) => Some(value.clone()),
                StringOrSplice::Splice => None,
            })
            .collect(),
        slack:    route.slack.as_ref().map(resolve_notification_provider),
    }
}

fn resolve_notification_provider(
    provider: &NotificationProviderLayer,
) -> NotificationProviderSettings {
    NotificationProviderSettings {
        channel: provider.channel.clone(),
    }
}

fn resolve_interviews(interviews: Option<&InterviewsLayer>) -> RunInterviewsSettings {
    let Some(interviews) = interviews else {
        return RunInterviewsSettings::default();
    };

    RunInterviewsSettings {
        provider: interviews.provider.clone(),
        slack:    interviews.slack.as_ref().map(resolve_interview_provider),
    }
}

fn resolve_interview_provider(provider: &InterviewProviderLayer) -> InterviewProviderSettings {
    InterviewProviderSettings {
        channel: provider.channel.clone(),
    }
}

fn resolve_agent(
    agent: Option<&RunAgentLayer>,
    mcp_server_catalog: &HashMap<String, McpServerSettings>,
    acp_agent_catalog: &HashMap<String, AcpAgentCatalogEntry>,
    errors: &mut Vec<ResolveError>,
) -> RunAgentSettings {
    let Some(agent) = agent else {
        return RunAgentSettings::default();
    };

    let acp = agent.acp.as_ref().map(|acp| {
        // A table that names no agent only sets `model`, `reasoning_effort`,
        // `read_only_mode` or `fabro_mcp`; the run then has no agent of its
        // own, and each node on ACP names one.
        if acp.names_agent() {
            validate_acp_agent(acp, "run.agent.acp", errors);
        }
        validate_acp_agent_defaults(acp, "run.agent.acp", errors);
        if acp
            .read_only_mode
            .as_deref()
            .is_some_and(|mode| mode.trim().is_empty())
        {
            errors.push(ResolveError::Invalid {
                path:   "run.agent.acp.read_only_mode".to_string(),
                reason: "must name a session mode, such as \"plan\"".to_string(),
            });
        }
        resolve_acp_agent_reference(acp, "run.agent.acp", acp_agent_catalog, errors)
    });
    RunAgentSettings {
        fabro_tools: agent.fabro_tools.unwrap_or(false),
        mcps: resolve_mcp_entries(&agent.mcps, mcp_server_catalog, errors),
        backend: agent.backend,
        acp,
    }
}

/// An ACP agent names exactly one of a command line, a stdio config and a
/// catalog id, and the one it names has a program (or an id) to start.
pub(super) fn validate_acp_agent(
    acp: &AcpAgentSettings,
    path: &str,
    errors: &mut Vec<ResolveError>,
) {
    let reason = match (&acp.command, &acp.config, &acp.id) {
        (None, None, None) => "set `command`, a `config` table or `id`",
        (Some(command), None, None) => match shlex::split(command.trim()) {
            Some(words) if !words.is_empty() => return,
            _ => "`command` must be a non-empty command line with balanced quotes",
        },
        (None, Some(config), None) if config.command.trim().is_empty() => {
            "`config.command` must not be empty"
        }
        (None, None, Some(id)) if id.trim().is_empty() => "`id` must not be empty",
        (None, Some(_), None) | (None, None, Some(_)) => return,
        _ => "set exactly one of `command`, `config` and `id`",
    };
    errors.push(ResolveError::Invalid {
        path:   path.to_string(),
        reason: reason.to_string(),
    });
}

/// An agent's default `model` and `reasoning_effort` name a value when set.
pub(super) fn validate_acp_agent_defaults(
    acp: &AcpAgentSettings,
    path: &str,
    errors: &mut Vec<ResolveError>,
) {
    for (key, value) in [
        ("model", &acp.model),
        ("reasoning_effort", &acp.reasoning_effort),
    ] {
        if value
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.{key}"),
                reason: "must name one of the values the agent offers".to_string(),
            });
        }
    }
}

/// Replace a catalog reference (`id`) with the catalog entry's launch, with
/// the entry's `model`, `reasoning_effort` and `read_only_mode` as defaults
/// the values written beside `id` override. A table that names an agent
/// inline, or none, is returned as written. An id the catalog does not hold
/// (every id, when the resolver has no catalog) is an error at `{path}.id`,
/// and the reference is dropped so no `id` survives resolution.
pub(super) fn resolve_acp_agent_reference(
    acp: &AcpAgentSettings,
    path: &str,
    acp_agent_catalog: &HashMap<String, AcpAgentCatalogEntry>,
    errors: &mut Vec<ResolveError>,
) -> AcpAgentSettings {
    let Some(id) = &acp.id else {
        return acp.clone();
    };
    let mut resolved = AcpAgentSettings {
        id: None,
        catalog_id: Some(id.clone()),
        ..acp.clone()
    };
    if acp.command.is_some() || acp.config.is_some() {
        // Already refused by `validate_acp_agent`; keep the inline agent.
        resolved.catalog_id = None;
        return resolved;
    }
    match acp_agent_catalog.get(id.as_ref()) {
        Some(entry) => {
            resolved.config = Some(Box::new(entry.config.clone()));
            resolved.model = resolved.model.or_else(|| entry.model.clone());
            resolved.reasoning_effort = resolved
                .reasoning_effort
                .or_else(|| entry.reasoning_effort.clone());
            resolved.read_only_mode = resolved
                .read_only_mode
                .or_else(|| entry.read_only_mode.clone());
        }
        None => {
            resolved.catalog_id = None;
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.id"),
                reason: format!("unknown ACP agent: {id}"),
            });
        }
    }
    resolved
}

fn resolve_mcp_entries(
    mcps: &StickyMap<McpEntryLayer>,
    mcp_server_catalog: &HashMap<String, McpServerSettings>,
    errors: &mut Vec<ResolveError>,
) -> HashMap<String, ResolvedMcpEntry> {
    let mut resolved = HashMap::new();
    for (name, entry) in mcps.iter() {
        if !entry.is_enabled() {
            continue;
        }
        match entry {
            McpEntryLayer::Reference { id, .. } => match mcp_server_catalog.get(id) {
                Some(server) => {
                    resolved.insert(name.clone(), ResolvedMcpEntry::Resolved(server.clone()));
                }
                None => {
                    errors.push(ResolveError::Invalid {
                        path:   format!("run.agent.mcps.{name}.id"),
                        reason: format!("unknown MCP server: {id}"),
                    });
                }
            },
            _ => {
                resolved.insert(
                    name.clone(),
                    ResolvedMcpEntry::Resolved(resolve_mcp_entry(name, entry)),
                );
            }
        }
    }
    resolved
}

/// Resolve an agent layer's inline MCP entries into runtime settings, dropping
/// any entry with an explicit `enabled = false`. Shared by the `run.agent` and
/// `cli.exec.agent` resolution paths so the enable check lives in one place and
/// any future inline-MCP site inherits it for free.
pub(crate) fn resolve_enabled_mcps(
    mcps: &StickyMap<McpEntryLayer>,
    path: &str,
    errors: &mut Vec<ResolveError>,
) -> HashMap<String, McpServerSettings> {
    let mut resolved = HashMap::new();
    for (name, entry) in mcps.iter() {
        if !entry.is_enabled() {
            continue;
        }
        if matches!(entry, McpEntryLayer::Reference { .. }) {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.{name}.id"),
                reason: "MCP catalog references are only supported in run.agent.mcps".to_string(),
            });
            continue;
        }
        resolved.insert(name.clone(), resolve_mcp_entry(name, entry));
    }
    resolved
}

#[expect(
    clippy::disallowed_methods,
    reason = "intentional source preservation: MCP transport strings are carried in source form \
              so `fabro validate` stays portable; secret tokens resolve and unsupported tokens \
              fail at the run boundary in \
              fabro_workflow::operations::start::runtime_mcp_server"
)]
pub fn resolve_mcp_entry(name: &str, entry: &McpEntryLayer) -> McpServerSettings {
    let transport = match entry {
        McpEntryLayer::Stdio {
            script,
            command,
            env,
            ..
        } => McpTransport::Stdio {
            command: resolve_mcp_command(
                script.as_ref(),
                command.as_ref(),
                ScriptInterpreter::HostShell,
            ),
            env:     env
                .iter()
                .map(|(key, value)| (key.clone(), value.as_source()))
                .collect(),
        },
        McpEntryLayer::Http {
            protocol,
            url,
            headers,
            ..
        } => McpTransport::Http {
            protocol: *protocol,
            url:      url.as_source(),
            headers:  headers
                .iter()
                .map(|(key, value)| (key.clone(), value.as_source()))
                .collect(),
        },
        McpEntryLayer::Sandbox {
            protocol,
            script,
            command,
            port,
            env,
            ..
        } => McpTransport::Sandbox {
            protocol: *protocol,
            command:  resolve_mcp_command(
                script.as_ref(),
                command.as_ref(),
                ScriptInterpreter::SandboxBash,
            ),
            port:     *port,
            env:      env
                .iter()
                .map(|(key, value)| (key.clone(), value.as_source()))
                .collect(),
        },
        McpEntryLayer::Reference { .. } => {
            unreachable!("MCP catalog references are resolved before inline entry conversion")
        }
    };

    let (startup_timeout_secs, tool_timeout_secs) = match entry {
        McpEntryLayer::Http {
            startup_timeout,
            tool_timeout,
            ..
        }
        | McpEntryLayer::Stdio {
            startup_timeout,
            tool_timeout,
            ..
        }
        | McpEntryLayer::Sandbox {
            startup_timeout,
            tool_timeout,
            ..
        } => (
            startup_timeout.map_or(10, |timeout| timeout.as_std().as_secs()),
            tool_timeout.map_or(60, |timeout| timeout.as_std().as_secs()),
        ),
        McpEntryLayer::Reference { .. } => {
            unreachable!("MCP catalog references are resolved before inline entry conversion")
        }
    };

    McpServerSettings {
        name: name.to_string(),
        transport,
        current_dir: None,
        clear_env: false,
        startup_timeout_secs,
        tool_timeout_secs,
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "intentional source preservation: MCP transport strings are carried in source form \
              so `fabro validate` stays portable; secret tokens resolve and unsupported tokens \
              fail at the run boundary in \
              fabro_workflow::operations::start::runtime_mcp_server"
)]
fn resolve_mcp_command(
    script: Option<&InterpString>,
    command: Option<&Vec<InterpString>>,
    interpreter: ScriptInterpreter,
) -> Vec<String> {
    if let Some(script) = script {
        let executable: &'static str = interpreter.into();
        return vec![executable.to_string(), "-c".to_string(), script.as_source()];
    }
    command
        .map(|command| command.iter().map(InterpString::as_source).collect())
        .unwrap_or_default()
}

/// Which interpreter evaluates an MCP `script`.
///
/// The two transports run in different places, so they keep different
/// contracts: a stdio script runs on the host outside the sandbox API, while a
/// sandbox script is evaluated by the sandbox's Bash.
#[derive(Clone, Copy, strum::IntoStaticStr)]
enum ScriptInterpreter {
    /// Host shell, unchanged for `type = "stdio"` servers.
    #[strum(serialize = "sh")]
    HostShell,
    /// The sandbox's non-login Bash. Resolved through `PATH` rather than
    /// spelled `/bin/bash` so local sandboxes keep working on NixOS.
    #[strum(serialize = "bash")]
    SandboxBash,
}

fn resolve_hook(
    hook: &HookEntry,
    index: usize,
    acp_agent_catalog: &HashMap<String, AcpAgentCatalogEntry>,
    errors: &mut Vec<ResolveError>,
) -> HookDefinition {
    let variants = [
        hook.script.is_some() || hook.command.is_some(),
        hook.url.is_some(),
        hook.prompt.is_some() && hook.agent.is_none(),
        hook.agent == Some(HookAgentMarker::Enabled),
    ]
    .into_iter()
    .filter(|flag| *flag)
    .count();

    if variants != 1 {
        errors.push(ResolveError::Invalid {
            path:   format!("run.hooks[{index}]"),
            reason: "exactly one hook transport must be configured".to_string(),
        });
    }
    if (hook.backend.is_some() || hook.acp.is_some()) && hook.prompt.is_none() {
        errors.push(ResolveError::Invalid {
            path:   format!("run.hooks[{index}]"),
            reason: "only a prompt or agent hook may set `backend` or `acp`".to_string(),
        });
    }
    let acp = hook.acp.as_ref().map(|acp| {
        let path = format!("run.hooks[{index}].acp");
        validate_acp_agent(acp, &path, errors);
        validate_acp_agent_defaults(acp, &path, errors);
        if acp.read_only_mode.is_some() {
            errors.push(ResolveError::Invalid {
                path:   format!("run.hooks[{index}].acp.read_only_mode"),
                reason: "only `[run.agent.acp]` may set `read_only_mode` (Ask Fabro's mode)"
                    .to_string(),
            });
        }
        if acp.fabro_mcp.is_some() {
            errors.push(ResolveError::Invalid {
                path:   format!("run.hooks[{index}].acp.fabro_mcp"),
                reason: "only `[run.agent.acp]` may set `fabro_mcp`; hooks get no run tools"
                    .to_string(),
            });
        }
        resolve_acp_agent_reference(acp, &path, acp_agent_catalog, errors)
    });

    let hook_type = resolve_hook_type(hook, acp);
    let command = if let Some(script) = &hook.script {
        Some(script.clone())
    } else {
        hook.command.as_ref().map(|command| join_command(command))
    };

    HookDefinition {
        name: hook.name.clone().or_else(|| hook.id.clone()),
        event: hook.event,
        command,
        hook_type,
        matcher: hook.matcher.clone(),
        blocking: hook.blocking,
        timeout_ms: hook.timeout.map(|timeout| timeout.as_millis()),
        sandbox: hook.sandbox,
    }
}

/// Join an argv-style `command` into a single space-separated [`InterpString`],
/// preserving every `{{ ... }}` token so the executor resolves it at hook fire
/// time. The join reconstructs the source form once, in one audited place.
#[expect(
    clippy::disallowed_methods,
    reason = "deliberate source reconstruction: argv parts are reassembled into one InterpString \
              whose tokens stay typed for resolution at hook fire time"
)]
fn join_command(command: &[InterpString]) -> InterpString {
    InterpString::parse(
        &command
            .iter()
            .map(InterpString::as_source)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn resolve_hook_type(hook: &HookEntry, acp: Option<AcpAgentSettings>) -> Option<HookType> {
    if hook.script.is_some() || hook.command.is_some() {
        return None;
    }

    if let Some(url) = &hook.url {
        let headers = if hook.headers.is_empty() {
            None
        } else {
            Some(
                hook.headers
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            )
        };
        let tls = match hook.tls {
            Some(HookTlsMode::Verify) => TlsMode::Verify,
            Some(HookTlsMode::NoVerify) => TlsMode::NoVerify,
            Some(HookTlsMode::Off) => TlsMode::Off,
            None => TlsMode::default(),
        };
        return Some(HookType::Http {
            url: url.clone(),
            headers,
            tls,
        });
    }

    if hook.agent == Some(HookAgentMarker::Enabled) {
        return Some(HookType::Agent {
            prompt: hook
                .prompt
                .clone()
                .unwrap_or_else(|| InterpString::parse("")),
            model: hook.model.clone(),
            max_tool_rounds: hook.max_tool_rounds,
            backend: hook.backend,
            acp,
        });
    }

    hook.prompt.as_ref().map(|prompt| HookType::Prompt {
        prompt: prompt.clone(),
        model: hook.model.clone(),
        backend: hook.backend,
        acp,
    })
}

fn resolve_scm(scm: Option<&RunScmLayer>) -> RunScmSettings {
    let Some(scm) = scm else {
        return RunScmSettings::default();
    };

    super::warn_if_demoted_template("run.scm.owner", scm.owner.as_deref());
    super::warn_if_demoted_template("run.scm.repository", scm.repository.as_deref());

    RunScmSettings {
        provider:   scm.provider.clone(),
        owner:      scm.owner.clone(),
        repository: scm.repository.clone(),
        github:     scm.github.as_ref().map(|_| ScmGitHubSettings {}),
    }
}

fn resolve_pull_request(pull_request: Option<&RunPullRequestLayer>) -> Option<PullRequestSettings> {
    let pull_request = pull_request?;
    if !pull_request.enabled.unwrap_or(false) {
        return None;
    }

    // GitHub merges no draft, so asking for auto-merge asks for a pull
    // request that is ready.
    let auto_merge = pull_request.auto_merge.unwrap_or(false);
    Some(PullRequestSettings {
        enabled: true,
        draft: !auto_merge && pull_request.draft.unwrap_or(true),
        auto_merge,
        merge_strategy: pull_request.merge_strategy.unwrap_or(MergeStrategy::Squash),
    })
}

fn resolve_artifacts(
    artifacts: Option<&RunArtifactsLayer>,
    errors: &mut Vec<ResolveError>,
) -> ArtifactsSettings {
    if let Some(artifacts) = artifacts {
        for (index, pattern) in artifacts.include.iter().enumerate() {
            if let Err(error) = WorkspaceGlob::try_new(pattern) {
                errors.push(ResolveError::Invalid {
                    path:   format!("run.artifacts.include[{index}]"),
                    reason: error.to_string(),
                });
            }
        }
    }

    ArtifactsSettings {
        include: artifacts
            .map(|artifacts| artifacts.include.clone())
            .unwrap_or_default(),
    }
}
