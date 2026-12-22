//! GitHub triggers for team projects: a `/fabro <workflow> <text>` comment
//! on an issue or pull request, or a `fabro:<workflow>` label on an issue,
//! starts a workflow on the project that tracks the repository.
//!
//! Webhook deliveries and polled comments and events (`github_poller`) are
//! normalized into a
//! [`TriggerEvent`] and handed to [`handle`], which dedupes, authorizes the
//! sender, checks the project's allowlist, catalog and run cap, starts the run
//! through the project launch path, and answers on the issue.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use fabro_github::issues;
use fabro_project::{Project, TriggerOutcome};
use fabro_store::platform_records::ActingUserChange;
use fabro_store::{RunSummaryListQuery, RunSummaryVisibility};
use fabro_types::{Principal, RunStatusKind};
use serde_json::Value;

use super::handler::projects::{self, ProjectLaunch};
use super::{AppState, releases};
use crate::server::acting_user;

/// What a webhook delivery or polled item carries, normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TriggerEvent {
    /// The dedupe key: the delivery id, or the polled item's id.
    pub(crate) key:          String,
    pub(crate) kind:         TriggerKind,
    /// `owner/name` as GitHub sent it.
    pub(crate) repository:   String,
    pub(crate) sender:       String,
    /// The sender's numeric GitHub id: a Fabro user's identity when they
    /// signed in with GitHub.
    pub(crate) sender_id:    Option<u64>,
    pub(crate) sender_bot:   bool,
    pub(crate) issue_number: u64,
    pub(crate) issue_url:    String,
    pub(crate) issue_title:  String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TriggerKind {
    /// A new comment; `body` is its text.
    Comment { body: String },
    /// A label added to an issue.
    Label { name: String },
}

impl TriggerKind {
    /// The GitHub event name, as stored on the event row.
    fn event_name(&self) -> &'static str {
        match self {
            Self::Comment { .. } => "issue_comment",
            Self::Label { .. } => "issues",
        }
    }
}

/// A webhook delivery after the signature check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebhookEvent {
    Trigger(TriggerEvent),
    /// A push to `branch` of `repository`.
    Push {
        repository: String,
        branch:     String,
    },
    /// A tag of `repository` was pushed, moved or deleted.
    TagPush {
        repository: String,
    },
    /// A deployment of `repository` got a status.
    DeploymentStatus {
        repository: String,
    },
    Other,
}

/// Normalize a verified delivery of `event_type`.
pub(crate) fn normalize_webhook(event_type: &str, delivery_id: &str, body: &[u8]) -> WebhookEvent {
    let Ok(payload) = serde_json::from_slice::<Value>(body) else {
        return WebhookEvent::Other;
    };
    let text = |pointer: &str| {
        payload
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let repository = text("/repository/full_name");
    let action = text("/action");
    match event_type {
        "push" => match text("/ref").strip_prefix("refs/heads/") {
            Some(branch) => WebhookEvent::Push {
                repository,
                branch: branch.to_string(),
            },
            None if text("/ref").starts_with("refs/tags/") => WebhookEvent::TagPush { repository },
            None => WebhookEvent::Other,
        },
        "deployment_status" => WebhookEvent::DeploymentStatus { repository },
        "issue_comment" if action == "created" => WebhookEvent::Trigger(TriggerEvent {
            key: format!("delivery:{delivery_id}"),
            kind: TriggerKind::Comment {
                body: text("/comment/body"),
            },
            repository,
            sender: text("/sender/login"),
            sender_id: payload.pointer("/sender/id").and_then(Value::as_u64),
            sender_bot: is_bot(&payload),
            issue_number: payload
                .pointer("/issue/number")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            issue_url: text("/issue/html_url"),
            issue_title: text("/issue/title"),
        }),
        "issues" if action == "labeled" => WebhookEvent::Trigger(TriggerEvent {
            key: format!("delivery:{delivery_id}"),
            kind: TriggerKind::Label {
                name: text("/label/name"),
            },
            repository,
            sender: text("/sender/login"),
            sender_id: payload.pointer("/sender/id").and_then(Value::as_u64),
            sender_bot: is_bot(&payload),
            issue_number: payload
                .pointer("/issue/number")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            issue_url: text("/issue/html_url"),
            issue_title: text("/issue/title"),
        }),
        _ => WebhookEvent::Other,
    }
}

fn is_bot(payload: &Value) -> bool {
    payload.pointer("/sender/type").and_then(Value::as_str) == Some("Bot")
        || payload
            .pointer("/sender/login")
            .and_then(Value::as_str)
            .is_some_and(|login| login.ends_with("[bot]"))
}

/// A `/fabro <workflow> [text]` command on a comment's first line: the
/// workflow and the text after it (the rest of the first line and every line
/// below). `None` when the comment is not a command; `Some(None)` workflow
/// when it is `/fabro` with nothing after it.
pub(crate) fn parse_command(body: &str) -> Option<(Option<String>, String)> {
    let body = body.trim_start();
    let (first, rest) = body.split_once('\n').unwrap_or((body, ""));
    let first = first.trim();
    let after = first.strip_prefix("/fabro")?;
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    let after = after.trim();
    let (workflow, text) = after.split_once(char::is_whitespace).unwrap_or((after, ""));
    let workflow = (!workflow.is_empty()).then(|| workflow.to_ascii_lowercase());
    let text = [text.trim(), rest.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Some((workflow, text))
}

/// The workflow a `fabro:<workflow>` label names.
pub(crate) fn parse_label(name: &str) -> Option<String> {
    let workflow = name.trim().strip_prefix("fabro:")?.trim();
    (!workflow.is_empty()).then(|| workflow.to_ascii_lowercase())
}

/// The GitHub calls a trigger makes.
#[async_trait]
pub(crate) trait TriggerHost: Send + Sync {
    /// The sender's permission on `repository`: `admin`, `maintain`,
    /// `write`, `triage`, `read` or `none`.
    async fn permission(&self, repository: &str, user: &str) -> anyhow::Result<String>;
    /// Post `body` on issue or pull request `number`.
    async fn comment(&self, repository: &str, number: u64, body: &str) -> anyhow::Result<()>;
}

/// The host over the server's GitHub credentials.
pub(super) struct ServerTriggerHost {
    credentials: fabro_github::GitHubCredentials,
    base_url:    String,
    http_client: Option<fabro_http::HttpClient>,
}

impl ServerTriggerHost {
    pub(super) fn credentials(&self) -> &fabro_github::GitHubCredentials {
        &self.credentials
    }

    pub(super) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(super) fn http_client(&self) -> anyhow::Result<fabro_http::HttpClient> {
        match &self.http_client {
            Some(client) => Ok(client.clone()),
            None => Ok(fabro_http::http_client()?),
        }
    }

    pub(super) fn context(&self) -> fabro_github::GitHubContext<'_> {
        match &self.http_client {
            Some(client) => fabro_github::GitHubContext::with_http_client(
                &self.credentials,
                &self.base_url,
                client.clone(),
            ),
            None => fabro_github::GitHubContext::new(&self.credentials, &self.base_url),
        }
    }
}

pub(super) fn split(repository: &str) -> anyhow::Result<(&str, &str)> {
    repository
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("repository is not owner/name"))
}

#[async_trait]
impl TriggerHost for ServerTriggerHost {
    async fn permission(&self, repository: &str, user: &str) -> anyhow::Result<String> {
        let (owner, repo) = split(repository)?;
        issues::collaborator_permission(&self.context(), owner, repo, user).await
    }

    async fn comment(&self, repository: &str, number: u64, body: &str) -> anyhow::Result<()> {
        let (owner, repo) = split(repository)?;
        issues::create_issue_comment(&self.context(), owner, repo, number, body).await
    }
}

/// The trigger host: a test's, or one over the server's credentials.
async fn trigger_host(state: &AppState) -> anyhow::Result<Option<Arc<dyn TriggerHost>>> {
    #[cfg(test)]
    if let Some(host) = state
        .github_trigger_host
        .lock()
        .expect("trigger host lock")
        .clone()
    {
        return Ok(Some(host));
    }
    Ok(server_trigger_host(state)
        .await?
        .map(|host| Arc::new(host) as Arc<dyn TriggerHost>))
}

/// A host over the server's GitHub credentials; `None` without any.
pub(super) async fn server_trigger_host(
    state: &AppState,
) -> anyhow::Result<Option<ServerTriggerHost>> {
    let settings = state.server_settings();
    let Some(credentials) = state
        .github_credentials(&settings.server.integrations.github)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(ServerTriggerHost {
        credentials,
        base_url: state.github_api_base_url.clone(),
        http_client: state.http_client().ok(),
    }))
}

/// How a trigger ended, as stored on its event row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Handled {
    pub(crate) outcome: TriggerOutcome,
    pub(crate) detail:  String,
}

impl Handled {
    fn new(outcome: TriggerOutcome, detail: impl Into<String>) -> Self {
        Self {
            outcome,
            detail: detail.into(),
        }
    }
}

/// A push to a repository: forget what its branches and tags were, and, when
/// it is to a project's default branch, the project's cached catalog.
pub(crate) async fn handle_push(state: &AppState, repository: &str, branch: &str) {
    state.releases.forget(repository);
    if let Ok(Some(project)) = state.project_store().get_by_repository(repository).await {
        if project.default_branch == branch {
            state.project_catalogs.forget(&project.id);
        }
        releases::publish::look_after_push(state, &project.id).await;
    }
}

/// A tag was pushed, moved or deleted: forget the repository's tags, and have
/// the next round tell of a release that came with it.
pub(crate) async fn handle_tag_push(state: &AppState, repository: &str) {
    state.releases.forget(repository);
    if let Ok(Some(project)) = state.project_store().get_by_repository(repository).await {
        releases::notify::look_for_news(state, &project.id);
    }
}

/// Handle one trigger event: `None` when the repository is not a project's
/// or the event was handled before.
pub(crate) async fn handle(
    state: Arc<AppState>,
    event: TriggerEvent,
    actor: Principal,
) -> Option<Handled> {
    let project = match state
        .project_store()
        .get_by_repository(&event.repository)
        .await
    {
        Ok(Some(project)) => project,
        Ok(None) => return None,
        Err(err) => {
            tracing::error!(error = %err, "Looking up a project for a GitHub event failed");
            return None;
        }
    };
    let events = state.trigger_event_store();
    let now = Utc::now();
    match events
        .claim(&event.key, &project.id, event.kind.event_name(), now)
        .await
    {
        Ok(true) => {}
        Ok(false) => return None,
        Err(err) => {
            tracing::error!(error = %err, "Recording a GitHub event failed");
            return None;
        }
    }
    if let Err(err) = events.prune(now).await {
        tracing::warn!(error = %err, "Pruning old GitHub events failed");
    }
    let handled = decide_and_launch(&state, &project, &event, actor).await;
    tracing::info!(
        project = %project.id,
        outcome = %handled.outcome,
        "GitHub trigger handled"
    );
    if let Err(err) = events
        .finish(&event.key, handled.outcome, Some(&handled.detail))
        .await
    {
        tracing::error!(error = %err, "Recording a GitHub event outcome failed");
    }
    Some(handled)
}

async fn decide_and_launch(
    state: &Arc<AppState>,
    project: &Project,
    event: &TriggerEvent,
    actor: Principal,
) -> Handled {
    let github = &project.settings.github;
    let (workflow, request) = match &event.kind {
        TriggerKind::Comment { body } => {
            let Some(command) = parse_command(body) else {
                return Handled::new(TriggerOutcome::Ignored, "not a /fabro command");
            };
            if !github.comment_commands {
                return Handled::new(TriggerOutcome::Ignored, "comment commands are off");
            }
            command
        }
        TriggerKind::Label { name } => {
            let Some(workflow) = parse_label(name) else {
                return Handled::new(TriggerOutcome::Ignored, "not a fabro: label");
            };
            if !github.label_triggers {
                return Handled::new(TriggerOutcome::Ignored, "label triggers are off");
            }
            (Some(workflow), String::new())
        }
    };
    if event.sender_bot {
        return Handled::new(TriggerOutcome::Ignored, "sent by a bot");
    }
    let host = match trigger_host(state).await {
        Ok(Some(host)) => host,
        Ok(None) => return Handled::new(TriggerOutcome::Refused, "GitHub is not configured"),
        Err(err) => {
            tracing::error!(error = %format!("{err:#}"), "Loading GitHub credentials failed");
            return Handled::new(
                TriggerOutcome::Refused,
                "GitHub credentials could not be loaded",
            );
        }
    };
    // Authorize before anything is said on the issue, so a person without
    // write access cannot make the bot post.
    match host.permission(&event.repository, &event.sender).await {
        Ok(permission) if issues::permission_allows_triggers(&permission) => {}
        Ok(permission) => {
            return Handled::new(
                TriggerOutcome::Refused,
                format!("{} has {permission} access, not write", event.sender),
            );
        }
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), "Checking a GitHub sender's permission failed");
            return Handled::new(
                TriggerOutcome::Refused,
                "the sender's access could not be checked",
            );
        }
    }

    let decided = authorized(state, project, event, workflow, request, actor).await;
    if let Some(reply) = &decided.reply {
        if let Err(err) = host
            .comment(&event.repository, event.issue_number, reply)
            .await
        {
            tracing::warn!(error = %format!("{err:#}"), "Commenting on a GitHub issue failed");
        }
    }
    Handled::new(decided.outcome, decided.detail)
}

struct Decided {
    outcome: TriggerOutcome,
    detail:  String,
    reply:   Option<String>,
}

impl Decided {
    fn refused(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            outcome: TriggerOutcome::Refused,
            reply:   Some(format!("Fabro did not start anything: {reason}")),
            detail:  reason,
        }
    }
}

pub(super) const ACTIVE_STATUSES: [RunStatusKind; 7] = [
    RunStatusKind::Submitted,
    RunStatusKind::Pending,
    RunStatusKind::Runnable,
    RunStatusKind::Starting,
    RunStatusKind::Running,
    RunStatusKind::Blocked,
    RunStatusKind::Paused,
];

async fn authorized(
    state: &Arc<AppState>,
    project: &Project,
    event: &TriggerEvent,
    workflow: Option<String>,
    request: String,
    actor: Principal,
) -> Decided {
    let allowed = &project.settings.trigger_workflows;
    let Some(workflow) = workflow else {
        return Decided::refused(format!(
            "name a workflow, for example `/fabro {} <what you want to know>`. Allowed: {}.",
            allowed.first().map_or("brief", String::as_str),
            allowed_list(allowed)
        ));
    };
    if !allowed.contains(&workflow) {
        return Decided::refused(format!(
            "`{workflow}` cannot be started from GitHub on this project. Allowed: {}.",
            allowed_list(allowed)
        ));
    }
    match projects::load_catalog(state, project, false).await {
        Ok(catalog) if catalog.workflows.iter().any(|w| w.slug == workflow) => {}
        Ok(_) => {
            return Decided::refused(format!(
                "`{workflow}` is not on the default branch `{}`.",
                project.default_branch
            ));
        }
        Err(err) => {
            tracing::warn!(error = %err, "Reading the catalog for a GitHub trigger failed");
            return Decided::refused("the repository's workflows could not be read. Try again.");
        }
    }
    match active_triggered_runs(state, project).await {
        Ok(active) if active >= u64::from(project.settings.github.max_active_triggered_runs) => {
            return Decided::refused(format!(
                "this project already has {active} runs started from GitHub in progress. Try \
                 again when one finishes."
            ));
        }
        Ok(_) => {}
        Err(()) => return Decided::refused("active runs could not be counted. Try again."),
    }

    let request = if request.is_empty() {
        event.issue_title.clone()
    } else {
        request
    };
    let inputs = serde_json::Map::from_iter([
        (
            "issue_number".to_string(),
            Value::String(event.issue_number.to_string()),
        ),
        (
            "issue_url".to_string(),
            Value::String(event.issue_url.clone()),
        ),
        ("request".to_string(), Value::String(request)),
        (
            "trigger_user".to_string(),
            Value::String(event.sender.clone()),
        ),
    ]);
    let launch = ProjectLaunch {
        workflow: workflow.clone(),
        inputs,
        goal: None,
        title: None,
        branch: None,
        sha: None,
        trigger: "github",
    };
    let acting_user = ActingUserChange::Set {
        user: acting_user::github_sender(state, event.sender_id, project.run_as.as_ref()).await,
    };
    let (run_id, response) = projects::launch_project_run(
        Arc::clone(state),
        project,
        launch,
        actor,
        acting_user,
        HeaderMap::new(),
    )
    .await;
    match run_id {
        Some(run_id) => {
            let link = state.run_web_url(&run_id).map_or_else(
                || format!("run `{run_id}`"),
                |url| format!("[{run_id}]({url})"),
            );
            Decided {
                outcome: TriggerOutcome::Started,
                detail:  run_id.to_string(),
                reply:   Some(format!(
                    "Fabro started `{workflow}` for @{}: {link}",
                    event.sender
                )),
            }
        }
        None => Decided::refused(error_detail(response).await),
    }
}

fn allowed_list(allowed: &[String]) -> String {
    if allowed.is_empty() {
        "none".to_string()
    } else {
        allowed
            .iter()
            .map(|workflow| format!("`{workflow}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

async fn active_triggered_runs(state: &AppState, project: &Project) -> Result<u64, ()> {
    let query = RunSummaryListQuery {
        repository: Some(project.repository.clone()),
        visibility: RunSummaryVisibility::Selected {
            statuses: ACTIVE_STATUSES.to_vec(),
            archived: false,
        },
        limit: 1000,
        ..RunSummaryListQuery::default()
    };
    let page = state
        .stores
        .run_summaries
        .list(&query, Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "Counting GitHub-triggered runs failed");
        })?;
    Ok(page
        .data
        .iter()
        .filter(|run| run.labels.get("fabro.trigger").map(String::as_str) == Some("github"))
        .count() as u64)
}

/// The `detail` of an API error response, for the issue reply.
pub(super) async fn error_detail(response: Response) -> String {
    let fallback = format!("the run could not be created ({})", response.status());
    let Ok(bytes) = body::to_bytes(response.into_body(), 64 * 1024).await else {
        return fallback;
    };
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| {
            body.pointer("/errors/0/detail")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or(fallback)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn commands_are_read_from_the_first_line() {
        assert_eq!(
            parse_command("/fabro brief why is login slow?\nmore detail"),
            Some((
                Some("brief".to_string()),
                "why is login slow?\nmore detail".to_string()
            ))
        );
        assert_eq!(
            parse_command("  /fabro Explore"),
            Some((Some("explore".to_string()), String::new()))
        );
        assert_eq!(parse_command("/fabro"), Some((None, String::new())));
        assert_eq!(parse_command("/fabrolous brief"), None);
        assert_eq!(parse_command("please /fabro brief"), None);
        assert_eq!(parse_command("thanks\n/fabro brief"), None);
    }

    #[test]
    fn labels_name_a_workflow() {
        assert_eq!(parse_label("fabro:brief"), Some("brief".to_string()));
        assert_eq!(parse_label("fabro:"), None);
        assert_eq!(parse_label("bug"), None);
    }

    #[test]
    fn webhook_payloads_are_normalized() {
        let comment = serde_json::json!({
            "action": "created",
            "repository": {"full_name": "Acme/App"},
            "sender": {"login": "ada", "id": 1001, "type": "User"},
            "issue": {"number": 7, "html_url": "https://github.com/Acme/App/issues/7", "title": "Login is slow"},
            "comment": {"body": "/fabro brief why?"},
        });
        let event = normalize_webhook("issue_comment", "d-1", comment.to_string().as_bytes());
        assert_eq!(
            event,
            WebhookEvent::Trigger(TriggerEvent {
                key:          "delivery:d-1".to_string(),
                kind:         TriggerKind::Comment {
                    body: "/fabro brief why?".to_string(),
                },
                repository:   "Acme/App".to_string(),
                sender:       "ada".to_string(),
                sender_id:    Some(1001),
                sender_bot:   false,
                issue_number: 7,
                issue_url:    "https://github.com/Acme/App/issues/7".to_string(),
                issue_title:  "Login is slow".to_string(),
            })
        );

        let bot = serde_json::json!({
            "action": "labeled",
            "repository": {"full_name": "acme/app"},
            "sender": {"login": "fabro[bot]", "type": "Bot"},
            "issue": {"number": 8, "html_url": "u", "title": "t"},
            "label": {"name": "fabro:explore"},
        });
        let WebhookEvent::Trigger(event) =
            normalize_webhook("issues", "d-2", bot.to_string().as_bytes())
        else {
            panic!("a label event is a trigger");
        };
        assert!(event.sender_bot);
        assert_eq!(event.kind, TriggerKind::Label {
            name: "fabro:explore".to_string(),
        });

        let push =
            serde_json::json!({"ref": "refs/heads/main", "repository": {"full_name": "acme/app"}});
        assert_eq!(
            normalize_webhook("push", "d-3", push.to_string().as_bytes()),
            WebhookEvent::Push {
                repository: "acme/app".to_string(),
                branch:     "main".to_string(),
            }
        );
        let tag =
            serde_json::json!({"ref": "refs/tags/v1.4.0", "repository": {"full_name": "acme/app"}});
        assert_eq!(
            normalize_webhook("push", "d-5", tag.to_string().as_bytes()),
            WebhookEvent::TagPush {
                repository: "acme/app".to_string(),
            }
        );
        let edited =
            serde_json::json!({"action": "edited", "repository": {"full_name": "acme/app"}});
        assert_eq!(
            normalize_webhook(
                "deployment_status",
                "d-6",
                serde_json::json!({
                    "action": "created",
                    "deployment_status": { "state": "success" },
                    "repository": { "full_name": "acme/app" }
                })
                .to_string()
                .as_bytes()
            ),
            WebhookEvent::DeploymentStatus {
                repository: "acme/app".to_string(),
            }
        );
        assert_eq!(
            normalize_webhook("issue_comment", "d-4", edited.to_string().as_bytes()),
            WebhookEvent::Other
        );
    }

    pub(in crate::server) mod routed {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use fabro_project::{ProjectReplace, TriggerOutcome};
        use fabro_static::EnvVars;
        use fabro_types::GitRunTarget;
        use serde_json::json;
        use tower::ServiceExt;

        use super::super::*;
        use crate::github_webhooks::{WEBHOOK_SECRET_ENV, compute_signature};
        use crate::project_setup::test_support::{FakeRepoHost, empty_upstream, push_commit};
        use crate::test_support::{
            TestAppStateBuilder, TestAutomationRunMaterializer, build_test_router,
        };

        const SECRET: &str = "trigger-webhook-secret";

        const BRIEF_TOML: &str = "_version = 1\n[workflow]\ngraph = \"workflow.fabro\"\n[run.inputs]\nissue_number = \"\"\n";
        const BRIEF_GRAPH: &str = r#"digraph Brief {
            start [shape=Mdiamond]
            work [prompt="Look into {{ inputs.request }}"]
            exit [shape=Msquare]
            start -> work -> exit
        }"#;

        #[derive(Default)]
        pub(in crate::server) struct FakeHost {
            pub(in crate::server) permissions: HashMap<String, String>,
            pub(in crate::server) comments:    Mutex<Vec<(String, u64, String)>>,
        }

        #[async_trait]
        impl TriggerHost for FakeHost {
            async fn permission(&self, _repository: &str, user: &str) -> anyhow::Result<String> {
                Ok(self
                    .permissions
                    .get(user)
                    .cloned()
                    .unwrap_or_else(|| "none".to_string()))
            }

            async fn comment(
                &self,
                repository: &str,
                number: u64,
                body: &str,
            ) -> anyhow::Result<()> {
                self.comments.lock().unwrap().push((
                    repository.to_string(),
                    number,
                    body.to_string(),
                ));
                Ok(())
            }
        }

        pub(in crate::server) struct Fixture {
            pub(in crate::server) state: Arc<AppState>,
            pub(in crate::server) host: Arc<FakeHost>,
            pub(in crate::server) materializer: TestAutomationRunMaterializer,
            _dir: tempfile::TempDir,
        }

        impl Fixture {
            pub(in crate::server) fn comments(&self) -> Vec<(String, u64, String)> {
                self.host.comments.lock().unwrap().clone()
            }

            pub(in crate::server) async fn set_github(
                &self,
                change: impl FnOnce(&mut fabro_project::GithubProjectSettings),
            ) {
                let project = self
                    .state
                    .project_store()
                    .get_by_repository("acme/app")
                    .await
                    .unwrap()
                    .unwrap();
                let mut settings = project.settings.clone();
                change(&mut settings.github);
                self.state
                    .project_store()
                    .replace(
                        &project.id,
                        &project.revision,
                        ProjectReplace {
                            name: project.name.clone(),
                            default_branch: project.default_branch.clone(),
                            environment_id: project.environment_id.clone(),
                            settings,
                        },
                        None,
                        Utc::now(),
                    )
                    .await
                    .unwrap();
            }
        }

        pub(in crate::server) async fn fixture() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let upstream = empty_upstream(dir.path());
            let head = push_commit(
                &upstream,
                &[
                    (".fabro/workflows/brief/workflow.toml", BRIEF_TOML),
                    (".fabro/workflows/brief/workflow.fabro", BRIEF_GRAPH),
                    (".fabro/workflows/deploy/workflow.toml", BRIEF_TOML),
                    (".fabro/workflows/deploy/workflow.fabro", BRIEF_GRAPH),
                ],
                &[],
            );
            let materializer = TestAutomationRunMaterializer::succeed(GitRunTarget {
                repo:   "acme/app".to_string(),
                branch: "main".to_string(),
                tag:    None,
                sha:    Some(head),
            });
            let state = TestAppStateBuilder::new()
                .active_config_path(dir.path().join("settings.toml"))
                .vault_path(dir.path().join("secrets.json"))
                .vault_entries([
                    (EnvVars::OPENAI_API_KEY, "test-openai-api-key"),
                    (WEBHOOK_SECRET_ENV, SECRET),
                ])
                .automation_materializer(materializer.clone())
                .build();
            state
                .project_setup
                .set_host_override(Arc::new(FakeRepoHost::new(upstream)));
            let host = Arc::new(FakeHost {
                permissions: HashMap::from([
                    ("ada".to_string(), "write".to_string()),
                    ("tri".to_string(), "triage".to_string()),
                ]),
                ..FakeHost::default()
            });
            *state.github_trigger_host.lock().unwrap() =
                Some(Arc::clone(&host) as Arc<dyn TriggerHost>);
            state
                .project_store()
                .create(
                    fabro_project::ProjectDraft {
                        id:             None,
                        name:           None,
                        repository:     "acme/app".to_string(),
                        default_branch: "main".to_string(),
                        environment_id: "default".to_string(),
                        settings:       None,
                    },
                    Principal::System {
                        system_kind: fabro_types::SystemActorKind::Engine,
                    },
                    Utc::now(),
                )
                .await
                .unwrap();
            Fixture {
                state,
                host,
                materializer,
                _dir: dir,
            }
        }

        fn comment(key: &str, sender: &str, body: &str) -> TriggerEvent {
            TriggerEvent {
                key:          key.to_string(),
                kind:         TriggerKind::Comment {
                    body: body.to_string(),
                },
                repository:   "Acme/App".to_string(),
                sender:       sender.to_string(),
                sender_id:    None,
                sender_bot:   false,
                issue_number: 7,
                issue_url:    "https://github.com/acme/app/issues/7".to_string(),
                issue_title:  "Login is slow".to_string(),
            }
        }

        fn actor() -> Principal {
            Principal::Webhook {
                delivery_id: "d".to_string(),
            }
        }

        async fn run(fixture: &Fixture, event: TriggerEvent) -> Option<Handled> {
            handle(Arc::clone(&fixture.state), event, actor()).await
        }

        /// Start `brief` on the fixture's project from a GitHub comment.
        pub(in crate::server) async fn start_brief(fixture: &Fixture) -> fabro_types::RunId {
            let handled = run(fixture, comment("start-brief", "ada", "/fabro brief look"))
                .await
                .unwrap();
            assert_eq!(handled.outcome, TriggerOutcome::Started, "{handled:?}");
            handled.detail.parse().unwrap()
        }

        #[tokio::test]
        async fn a_command_from_a_writer_starts_the_workflow_and_replies_once() {
            let fixture = fixture().await;

            let handled = run(
                &fixture,
                comment("k1", "ada", "/fabro brief why is login slow?"),
            )
            .await
            .unwrap();

            assert_eq!(handled.outcome, TriggerOutcome::Started, "{handled:?}");
            let captured = fixture.materializer.captured_inputs();
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].workflow, "brief");
            let comments = fixture.comments();
            assert_eq!(comments.len(), 1);
            assert_eq!(comments[0].0, "Acme/App");
            assert_eq!(comments[0].1, 7);
            assert!(
                comments[0].2.contains("started `brief` for @ada"),
                "{}",
                comments[0].2
            );
            let run_id: fabro_types::RunId = handled.detail.parse().unwrap();
            let summary = fixture
                .state
                .stores
                .run_summaries
                .get(&run_id, Utc::now())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(summary.labels["fabro.trigger"], "github");
            assert_eq!(summary.labels["fabro.project"], "app");

            // The same delivery again does nothing.
            assert!(
                run(
                    &fixture,
                    comment("k1", "ada", "/fabro brief why is login slow?")
                )
                .await
                .is_none()
            );
            assert_eq!(fixture.materializer.captured_inputs().len(), 1);
            let latest = fixture
                .state
                .trigger_event_store()
                .latest(&summary.labels["fabro.project"].parse().unwrap())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(latest.outcome, TriggerOutcome::Started);
        }

        async fn acting_user_of(fixture: &Fixture, handled: &Handled) -> Option<String> {
            assert_eq!(handled.outcome, TriggerOutcome::Started, "{handled:?}");
            let run_id: fabro_types::RunId = handled.detail.parse().unwrap();
            crate::server::run_records::projection(&fixture.state, run_id)
                .await
                .unwrap()
                .expect("the run projects")
                .acting_user
                .as_ref()
                .map(|user| user.login.clone())
        }

        #[tokio::test]
        async fn a_github_run_acts_for_its_sender_when_they_are_a_fabro_user_else_the_projects_run_as_user()
         {
            let fixture = fixture().await;
            let github =
                |id: &str| fabro_types::IdpIdentity::new("https://github.com", id).unwrap();
            fixture
                .state
                .stores
                .users
                .record_sign_in(&github("1001"), "ada", Utc::now(), false)
                .await
                .unwrap();
            let from = |key: &str, sender_id: u64| TriggerEvent {
                sender_id: Some(sender_id),
                ..comment(key, "ada", "/fabro brief look")
            };

            let known = run(&fixture, from("k1", 1001)).await.unwrap();
            assert_eq!(
                acting_user_of(&fixture, &known).await.as_deref(),
                Some("ada")
            );

            let unknown = run(&fixture, from("k2", 2002)).await.unwrap();
            assert_eq!(acting_user_of(&fixture, &unknown).await, None);

            let project = fixture
                .state
                .project_store()
                .get_by_repository("acme/app")
                .await
                .unwrap()
                .unwrap();
            let bob = fabro_types::ActingUser::new(github("1002"), "bob");
            fixture
                .state
                .project_store()
                .set_run_as(&project.id, Some(&bob))
                .await
                .unwrap();
            let unknown = run(&fixture, from("k3", 2002)).await.unwrap();
            assert_eq!(
                acting_user_of(&fixture, &unknown).await.as_deref(),
                Some("bob")
            );
        }

        #[tokio::test]
        async fn senders_without_write_access_and_bots_are_not_answered() {
            let fixture = fixture().await;

            let triage = run(&fixture, comment("k1", "tri", "/fabro brief x"))
                .await
                .unwrap();
            let stranger = run(&fixture, comment("k2", "eve", "/fabro brief x"))
                .await
                .unwrap();
            let mut bot = comment("k3", "ada", "/fabro brief x");
            bot.sender_bot = true;
            let bot = run(&fixture, bot).await.unwrap();

            assert_eq!(triage.outcome, TriggerOutcome::Refused);
            assert_eq!(stranger.outcome, TriggerOutcome::Refused);
            assert_eq!(bot.outcome, TriggerOutcome::Ignored);
            assert!(fixture.comments().is_empty());
            assert!(fixture.materializer.captured_inputs().is_empty());
        }

        #[tokio::test]
        async fn untracked_repositories_and_plain_comments_start_nothing() {
            let fixture = fixture().await;
            let mut other = comment("k1", "ada", "/fabro brief x");
            other.repository = "acme/other".to_string();

            assert!(run(&fixture, other).await.is_none());
            let plain = run(&fixture, comment("k2", "ada", "Thanks!"))
                .await
                .unwrap();
            assert_eq!(plain.outcome, TriggerOutcome::Ignored);
            assert!(fixture.comments().is_empty());
        }

        #[tokio::test]
        async fn a_workflow_outside_the_allowlist_is_refused_with_a_reply() {
            let fixture = fixture().await;

            let handled = run(&fixture, comment("k1", "ada", "/fabro deploy now"))
                .await
                .unwrap();

            assert_eq!(handled.outcome, TriggerOutcome::Refused);
            assert!(fixture.materializer.captured_inputs().is_empty());
            let comments = fixture.comments();
            assert_eq!(comments.len(), 1);
            assert!(
                comments[0]
                    .2
                    .contains("`deploy` cannot be started from GitHub")
            );
        }

        #[tokio::test]
        async fn the_active_run_cap_is_enforced() {
            let fixture = fixture().await;
            fixture
                .set_github(|github| github.max_active_triggered_runs = 1)
                .await;

            let first = run(&fixture, comment("k1", "ada", "/fabro brief one"))
                .await
                .unwrap();
            let second = run(&fixture, comment("k2", "ada", "/fabro brief two"))
                .await
                .unwrap();

            assert_eq!(first.outcome, TriggerOutcome::Started, "{first:?}");
            assert_eq!(second.outcome, TriggerOutcome::Refused);
            assert!(
                second.detail.contains("already has 1 runs"),
                "{}",
                second.detail
            );
        }

        #[tokio::test]
        async fn label_triggers_follow_their_switch() {
            let fixture = fixture().await;
            let label = |key: &str| TriggerEvent {
                kind: TriggerKind::Label {
                    name: "fabro:brief".to_string(),
                },
                ..comment(key, "ada", "")
            };

            let off = run(&fixture, label("k1")).await.unwrap();
            fixture
                .set_github(|github| github.label_triggers = true)
                .await;
            let on = run(&fixture, label("k2")).await.unwrap();

            assert_eq!(off.outcome, TriggerOutcome::Ignored);
            assert_eq!(on.outcome, TriggerOutcome::Started, "{on:?}");
        }

        fn delivery(
            event: &str,
            id: &str,
            body: &serde_json::Value,
            secret: &str,
        ) -> Request<Body> {
            let bytes = body.to_string().into_bytes();
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/github")
                .header("x-github-event", event)
                .header("x-github-delivery", id)
                .header(
                    "x-hub-signature-256",
                    compute_signature(secret.as_bytes(), &bytes),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap()
        }

        #[tokio::test]
        async fn a_signed_delivery_reaches_the_router() {
            let fixture = fixture().await;
            let app = build_test_router(Arc::clone(&fixture.state));
            let payload = json!({
                "action": "created",
                "repository": {"full_name": "acme/app"},
                "sender": {"login": "ada", "type": "User"},
                "issue": {"number": 7, "html_url": "https://github.com/acme/app/issues/7", "title": "t"},
                "comment": {"body": "/fabro brief why?"},
            });

            let forged = app
                .clone()
                .oneshot(delivery("issue_comment", "d-0", &payload, "wrong"))
                .await
                .unwrap();
            assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);

            let response = app
                .oneshot(delivery("issue_comment", "d-1", &payload, SECRET))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);

            let events = fixture.state.trigger_event_store();
            let mut outcome = None;
            for _ in 0..200 {
                if let Some(event) = events.get("delivery:d-1").await.unwrap() {
                    if event.outcome != TriggerOutcome::Received {
                        outcome = Some(event.outcome);
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            assert_eq!(outcome, Some(TriggerOutcome::Started));
            assert!(events.get("delivery:d-0").await.unwrap().is_none());
        }

        #[tokio::test]
        async fn without_a_secret_the_webhook_is_not_found() {
            let state = TestAppStateBuilder::new().env_lookup(|_| None).build();
            let app = build_test_router(state);

            let response = app
                .oneshot(delivery("issue_comment", "d-1", &json!({}), SECRET))
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
}
