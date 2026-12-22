//! `@fabro` commands in Slack. A channel bound to a project
//! (`ProjectSettings.slack.channel_id`) can ask for help, the project's active
//! runs and what needs a response, and start the workflows the project allows
//! (`trigger_workflows`) when `allow_start` is on. `@fabro projects` works in
//! any channel the bot is in.
//!
//! The reply goes in the thread under the mention. A run started from Slack
//! owns that thread (`slack_threads`): its lifecycle notifications and gate
//! questions are posted there.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::http::HeaderMap;
use chrono::Utc;
use fabro_api::types::AttentionItem;
use fabro_project::Project;
use fabro_slack::commands::{CommandKind, SlackCommand};
use fabro_store::platform_records::ActingUserChange;
use fabro_store::{RunSummaryListQuery, RunSummaryVisibility};
use fabro_types::{Principal, RepositoryProvider, RunId};
use serde_json::{Value, json};
use tracing::warn;

use super::handler::projects::{self, ProjectLaunch};
use super::{AppState, SlackService, github_triggers};
use crate::slack_links::{LINK_REQUEST_TTL_MINUTES, SlackLinkStore};

/// The most runs a status reply lists.
const STATUS_RUN_LIMIT: usize = 10;

/// What to answer a command with, and the run it started, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) text:    String,
    pub(crate) started: Option<RunId>,
    /// Seen by the sender alone (`chat.postEphemeral`): a one-time link must
    /// not be posted where the channel reads it.
    pub(crate) private: bool,
}

impl Reply {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text:    text.into(),
            started: None,
            private: false,
        }
    }

    fn private(text: impl Into<String>) -> Self {
        Self {
            private: true,
            ..Self::text(text)
        }
    }
}

/// The Slack team and user a command came from.
fn slack_sender(command: &SlackCommand) -> Option<(&str, &str)> {
    match &command.actor {
        Principal::Slack {
            team_id, user_id, ..
        } => Some((team_id.as_str(), user_id.as_str())),
        _ => None,
    }
}

/// Answer `command` in the thread under it.
pub(crate) async fn handle(
    state: Arc<AppState>,
    service: Arc<SlackService>,
    command: SlackCommand,
) {
    let reply = respond(&state, &command).await;
    let blocks = [section(&reply.text)];
    let posted = match slack_sender(&command) {
        Some((_, user_id)) if reply.private => {
            service
                .client
                .post_ephemeral(&command.channel, user_id, &blocks, Some(&command.ts))
                .await
        }
        // A private answer to no one is not posted at all.
        None if reply.private => Ok(()),
        _ => service
            .client
            .post_message(&command.channel, &blocks, Some(&command.ts))
            .await
            .map(|_| ()),
    };
    if let Err(err) = posted {
        warn!(error = %err, channel = %command.channel, "Replying to a Slack command failed");
    }
}

/// Work out the reply to `command`, starting a run when it asks for one.
pub(crate) async fn respond(state: &Arc<AppState>, command: &SlackCommand) -> Reply {
    let projects = match state.project_store().list().await {
        Ok(projects) => projects,
        Err(err) => {
            warn!(error = %err, "Listing projects for a Slack command failed");
            return Reply::text("Fabro could not read its projects. Try again in a moment.");
        }
    };
    let kind = command.kind();
    match kind {
        CommandKind::Projects => return Reply::text(projects_text(&projects)),
        CommandKind::Link => return link_reply(state, command).await,
        CommandKind::Unlink => return unlink_reply(state, command).await,
        _ => {}
    }
    let Some(project) = projects
        .into_iter()
        .find(|project| project.settings.slack.channel_id.as_deref() == Some(&command.channel))
    else {
        return Reply::text(
            "This channel is not bound to a Fabro project. Bind it in the project's settings, \
             or ask `@fabro projects` to see the projects and their channels.",
        );
    };
    match kind {
        CommandKind::Help => Reply::text(help_text(&project)),
        CommandKind::Status => Reply::text(status_text(state, &project, command).await),
        CommandKind::Waiting => Reply::text(waiting_text(state, &project, command).await),
        CommandKind::Run { workflow, request } => {
            launch(state, &project, command, workflow, request).await
        }
        CommandKind::Unknown(text) => {
            Reply::text(format!("I don't know `{text}`.\n\n{}", help_text(&project)))
        }
        CommandKind::Projects | CommandKind::Link | CommandKind::Unlink => {
            unreachable!("handled above")
        }
    }
}

async fn launch(
    state: &Arc<AppState>,
    project: &Project,
    command: &SlackCommand,
    workflow: String,
    request: String,
) -> Reply {
    if !project.settings.slack.allow_start {
        return Reply::text(format!(
            "Starting workflows from Slack is off for *{}*. Turn it on in the project's settings.",
            project.name
        ));
    }
    if !project.settings.trigger_workflows.contains(&workflow) {
        return Reply::text(format!(
            "`{workflow}` is not a workflow this project starts from Slack. It allows {}.",
            allowed_list(&project.settings.trigger_workflows)
        ));
    }
    if request.is_empty() {
        return Reply::text(format!(
            "Say what to work on: `@fabro {}`",
            if workflow == "brief" || workflow == "explore" {
                format!("{workflow} <request>")
            } else {
                format!("run {workflow} <request>")
            }
        ));
    }
    let mut inputs = serde_json::Map::new();
    inputs.insert("request".to_string(), Value::String(request));
    let launch = ProjectLaunch {
        workflow: workflow.clone(),
        inputs,
        goal: None,
        title: None,
        branch: None,
        sha: None,
        trigger: "slack",
    };
    // A run started from Slack acts for the sender's linked Fabro user; an
    // unlinked sender's run acts for nobody.
    let linked = match slack_sender(command) {
        Some((team_id, user_id)) => SlackLinkStore::new(state.db_pool.clone())
            .user_for(team_id, user_id)
            .await
            .unwrap_or_else(|err| {
                warn!(error = %err, "Reading a Slack user's link failed; the run acts for nobody");
                None
            }),
        None => None,
    };
    let unlinked = linked.is_none();
    let acting_user = ActingUserChange::Set { user: linked };
    let (run_id, response) = projects::launch_project_run(
        Arc::clone(state),
        project,
        launch,
        command.actor.clone(),
        acting_user,
        HeaderMap::new(),
    )
    .await;
    let Some(run_id) = run_id else {
        let detail = github_triggers::error_detail(response).await;
        return Reply::text(format!("`{workflow}` did not start: {detail}"));
    };
    // The run owns the thread before it can post its first notification.
    if let Err(err) = state
        .slack_thread_store()
        .put_run_thread(
            &command.channel,
            &command.ts,
            &run_id.to_string(),
            Utc::now(),
        )
        .await
    {
        warn!(error = %err, run_id = %run_id, "Recording a Slack run thread failed");
    }
    let link = state
        .run_web_url(&run_id)
        .map_or_else(|| format!("`{run_id}`"), |url| format!("<{url}|{run_id}>"));
    let mut text = format!(
        "Started `{workflow}` on *{}*: {link}. Updates and questions will be posted in this thread.",
        project.name
    );
    if unlinked {
        text.push_str(
            "\nYour Slack user is not linked to a Fabro user, so its ACP stages use the API \
             agent. Write `@fabro link` to link it.",
        );
    }
    Reply {
        text,
        started: Some(run_id),
        private: false,
    }
}

/// `@fabro link`: a one-time link to the web app, seen by the sender alone.
async fn link_reply(state: &AppState, command: &SlackCommand) -> Reply {
    let Some((team_id, user_id)) = slack_sender(command) else {
        return Reply::private("Fabro could not tell which Slack user asked.");
    };
    let user_name = match &command.actor {
        Principal::Slack { user_name, .. } => user_name.as_deref(),
        _ => None,
    };
    let Some(origin) = state
        .server_settings()
        .server
        .web
        .enabled
        .then(|| state.canonical_origin().ok())
        .flatten()
    else {
        return Reply::private(
            "Linking needs Fabro's web app, which is off on this server. Ask an admin.",
        );
    };
    let store = SlackLinkStore::new(state.db_pool.clone());
    match store.request(team_id, user_id, user_name, Utc::now()).await {
        Ok(token) => Reply::private(format!(
            "Open <{}/slack/link?token={token}|this link> while signed in to Fabro to link your \
             Slack user. Runs you start from Slack will then act for you and use your ACP \
             credentials. The link works once, for {} minutes.",
            origin.trim_end_matches('/'),
            LINK_REQUEST_TTL_MINUTES
        )),
        Err(err) => {
            warn!(error = %err, "Recording a Slack link request failed");
            Reply::private("Fabro could not make a link. Try again in a moment.")
        }
    }
}

/// `@fabro unlink`: remove the sender's link.
async fn unlink_reply(state: &AppState, command: &SlackCommand) -> Reply {
    let Some((team_id, user_id)) = slack_sender(command) else {
        return Reply::private("Fabro could not tell which Slack user asked.");
    };
    match SlackLinkStore::new(state.db_pool.clone())
        .unlink_slack_user(team_id, user_id)
        .await
    {
        Ok(true) => Reply::private("Your Slack user is no longer linked to a Fabro user."),
        Ok(false) => Reply::private("Your Slack user was not linked to a Fabro user."),
        Err(err) => {
            warn!(error = %err, "Removing a Slack link failed");
            Reply::private("Fabro could not remove the link. Try again in a moment.")
        }
    }
}

fn projects_text(projects: &[Project]) -> String {
    if projects.is_empty() {
        return "There are no projects yet. Add one in Fabro.".to_string();
    }
    let mut text = String::from("*Projects*");
    for project in projects {
        let channel = project
            .settings
            .slack
            .channel_id
            .as_deref()
            .map_or_else(|| "no channel".to_string(), |id| format!("<#{id}>"));
        let _ = write!(
            text,
            "\n• *{}* (`{}`) — {channel}",
            project.name, project.repository
        );
    }
    text
}

fn help_text(project: &Project) -> String {
    let mut text = format!(
        "*Fabro on {}*\n\
         • `@fabro status`: active runs and what needs a response\n\
         • `@fabro waiting`: only what needs a response\n\
         • `@fabro projects`: every project\n\
         • `@fabro link`: link your Slack user to your Fabro user, so your runs use your ACP \
           credentials",
        project.name
    );
    if project.settings.slack.allow_start && !project.settings.trigger_workflows.is_empty() {
        text.push_str(
            "\n• `@fabro brief <request>`, `@fabro explore <request>`, \
             `@fabro run <workflow> <request>`: start a workflow",
        );
        let _ = write!(
            text,
            "\nWorkflows you can start here: {}.",
            allowed_list(&project.settings.trigger_workflows)
        );
    } else {
        text.push_str("\nStarting workflows from this channel is off.");
    }
    text
}

async fn status_text(state: &AppState, project: &Project, command: &SlackCommand) -> String {
    let query = RunSummaryListQuery {
        repository: Some(project.repository.clone()),
        visibility: RunSummaryVisibility::Selected {
            statuses: github_triggers::ACTIVE_STATUSES.to_vec(),
            archived: false,
        },
        limit: 100,
        ..RunSummaryListQuery::default()
    };
    let runs = match state.stores.run_summaries.list(&query, Utc::now()).await {
        Ok(page) => page.data,
        Err(err) => {
            warn!(error = %err, "Listing runs for a Slack status failed");
            return "Fabro could not list the project's runs.".to_string();
        }
    };
    let runs: Vec<_> = runs
        .into_iter()
        .filter(|run| {
            run.repository
                .as_ref()
                .is_some_and(|repository| repository.provider == RepositoryProvider::Github)
        })
        .collect();
    let mut text = if runs.is_empty() {
        format!("No active runs on *{}*.", project.name)
    } else {
        let mut text = format!("*Active runs on {}* ({})", project.name, runs.len());
        for run in runs.iter().take(STATUS_RUN_LIMIT) {
            let status: &'static str = run.lifecycle.status.kind().into();
            let _ = write!(
                text,
                "\n• {} — {}",
                run_link(state, &run.id, &run.title),
                status
            );
        }
        if runs.len() > STATUS_RUN_LIMIT {
            let _ = write!(text, "\n…and {} more", runs.len() - STATUS_RUN_LIMIT);
        }
        text
    };
    text.push_str("\n\n");
    text.push_str(&waiting_text(state, project, command).await);
    text
}

async fn waiting_text(state: &AppState, project: &Project, command: &SlackCommand) -> String {
    let Ok(items) = projects::attention(
        state,
        std::slice::from_ref(project),
        Some(project.repository.clone()),
        &command.actor,
        false,
    )
    .await
    else {
        return "Fabro could not work out what needs a response.".to_string();
    };
    if items.is_empty() {
        return "Nothing needs a response.".to_string();
    }
    let mut text = format!("*Needs a response* ({})", items.len());
    for item in items.iter().take(STATUS_RUN_LIMIT) {
        let _ = write!(text, "\n• {}", attention_line(state, item));
    }
    text
}

fn attention_line(state: &AppState, item: &AttentionItem) -> String {
    // A release that is due or approved has no run.
    let run_id = item.run_id.as_ref().and_then(|id| id.parse::<RunId>().ok());
    let link = run_id.map_or_else(
        || item.title.clone(),
        |run_id| run_link(state, &run_id, &item.title),
    );
    format!("{} {link}: {}", item.kind, item.summary)
}

fn run_link(state: &AppState, run_id: &RunId, title: &str) -> String {
    match state.run_web_url(run_id) {
        Some(url) => format!("<{url}|{title}>"),
        None => title.to_string(),
    }
}

fn allowed_list(workflows: &[String]) -> String {
    if workflows.is_empty() {
        return "none".to_string();
    }
    workflows
        .iter()
        .map(|workflow| format!("`{workflow}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn section(text: &str) -> Value {
    json!({
        "type": "section",
        "text": { "type": "mrkdwn", "text": text },
    })
}

/// The project a run belongs to: by its `fabro.project` label, else by its
/// GitHub repository.
pub(crate) async fn run_project(state: &AppState, run_id: &RunId) -> Option<Project> {
    let run = state
        .stores
        .run_summaries
        .get(run_id, Utc::now())
        .await
        .ok()
        .flatten()?;
    let store = state.project_store();
    if let Some(id) = run.labels.get("fabro.project") {
        if let Ok(id) = id.parse() {
            if let Ok(Some(project)) = store.get(&id).await {
                return Some(project);
            }
        }
    }
    let repository = run.repository.as_ref()?;
    if repository.provider != RepositoryProvider::Github {
        return None;
    }
    store
        .get_by_repository(&repository.name)
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use fabro_project::{ProjectReplace, ProjectSettings};
    use fabro_slack::payload::SlackQuestionRef;
    use fabro_slack::threads::ThreadRegistry;
    use fabro_types::Principal;

    use super::*;
    use crate::server::github_triggers::tests::routed::{Fixture, fixture};
    use crate::server::slack_supervisor;

    const CHANNEL: &str = "C0SHIP";

    fn command(channel: &str, text: &str) -> SlackCommand {
        SlackCommand {
            channel: channel.to_string(),
            ts:      "1700000000.000100".to_string(),
            actor:   Principal::Slack {
                team_id:   "T1".to_string(),
                user_id:   "U1".to_string(),
                user_name: Some("ada".to_string()),
            },
            text:    text.to_string(),
        }
    }

    async fn bind(fixture: &Fixture, change: impl FnOnce(&mut ProjectSettings)) {
        let store = fixture.state.project_store();
        let project = store.get_by_repository("acme/app").await.unwrap().unwrap();
        let mut settings = project.settings.clone();
        settings.slack.channel_id = Some(CHANNEL.to_string());
        change(&mut settings);
        store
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

    #[tokio::test]
    async fn an_unbound_channel_is_told_so_but_can_list_projects() {
        let fixture = fixture().await;

        let reply = respond(&fixture.state, &command("C0OTHER", "brief look")).await;
        assert!(reply.text.contains("not bound"), "{}", reply.text);
        assert!(reply.started.is_none());
        assert!(fixture.materializer.captured_inputs().is_empty());

        let reply = respond(&fixture.state, &command("C0OTHER", "projects")).await;
        assert!(reply.text.contains("acme/app"), "{}", reply.text);
    }

    #[tokio::test]
    async fn a_bound_channel_starts_an_allowed_workflow_in_its_thread() {
        let fixture = fixture().await;
        bind(&fixture, |_| {}).await;

        let reply = respond(
            &fixture.state,
            &command(CHANNEL, "brief why is login slow?"),
        )
        .await;

        let run_id = reply.started.expect(&reply.text);
        let captured = fixture.materializer.captured_inputs();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].workflow, "brief");
        let summary = fixture
            .state
            .stores
            .run_summaries
            .get(&run_id, Utc::now())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.labels["fabro.trigger"], "slack");
        assert!(
            matches!(summary.created_by, Principal::Slack { ref user_id, .. } if user_id == "U1")
        );
        let thread = fixture
            .state
            .slack_thread_store()
            .run_thread(&run_id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(thread.channel_id, CHANNEL);
        assert_eq!(thread.thread_ts, "1700000000.000100");
        assert_eq!(
            run_project(&fixture.state, &run_id)
                .await
                .map(|project| project.repository),
            Some("acme/app".to_string())
        );
    }

    #[tokio::test]
    async fn starting_needs_allow_start_an_allowed_workflow_and_a_request() {
        let fixture = fixture().await;
        bind(&fixture, |settings| settings.slack.allow_start = false).await;
        let reply = respond(&fixture.state, &command(CHANNEL, "brief look")).await;
        assert!(reply.text.contains("off"), "{}", reply.text);
        let help = respond(&fixture.state, &command(CHANNEL, "help")).await;
        assert!(help.text.contains("off"), "{}", help.text);

        bind(&fixture, |settings| settings.slack.allow_start = true).await;
        let reply = respond(&fixture.state, &command(CHANNEL, "run deploy now")).await;
        assert!(reply.text.contains("not a workflow"), "{}", reply.text);
        let reply = respond(&fixture.state, &command(CHANNEL, "brief")).await;
        assert!(reply.text.contains("Say what to work on"), "{}", reply.text);
        assert!(fixture.materializer.captured_inputs().is_empty());

        let help = respond(&fixture.state, &command(CHANNEL, "")).await;
        assert!(help.text.contains("`brief`"), "{}", help.text);
    }

    async fn acting_login(fixture: &Fixture, run_id: RunId) -> Option<String> {
        crate::server::run_records::projection(&fixture.state, run_id)
            .await
            .unwrap()
            .expect("the run projects")
            .acting_user
            .as_ref()
            .map(|user| user.login.clone())
    }

    #[tokio::test]
    async fn a_linked_slack_user_starts_runs_that_act_for_them() {
        let fixture = fixture().await;
        bind(&fixture, |_| {}).await;

        // Unlinked: the run acts for nobody and the reply says how to link.
        let reply = respond(&fixture.state, &command(CHANNEL, "brief look")).await;
        let run_id = reply.started.expect(&reply.text);
        assert!(reply.text.contains("@fabro link"), "{}", reply.text);
        assert_eq!(acting_login(&fixture, run_id).await, None);

        // `@fabro link` answers the sender alone, in any channel.
        let link = respond(&fixture.state, &command("C0OTHER", "link")).await;
        assert!(link.private, "{link:?}");
        let store = SlackLinkStore::new(fixture.state.db_pool.clone());
        let alice = fabro_types::ActingUser::new(
            fabro_types::IdpIdentity::new("https://github.com", "1001").unwrap(),
            "alice",
        );
        let linked = match link.text.split_once("/slack/link?token=") {
            Some((_, rest)) => {
                let token = rest.split(['|', '>']).next().unwrap();
                store.confirm(token, &alice, Utc::now()).await.unwrap()
            }
            // A server without its web app cannot hand out a link.
            None => {
                assert!(link.text.contains("web app"), "{}", link.text);
                let token = store
                    .request("T1", "U1", Some("ada"), Utc::now())
                    .await
                    .unwrap();
                store.confirm(&token, &alice, Utc::now()).await.unwrap()
            }
        };
        assert!(linked.is_some());

        let reply = respond(&fixture.state, &command(CHANNEL, "brief look again")).await;
        let run_id = reply.started.expect(&reply.text);
        assert!(!reply.text.contains("@fabro link"), "{}", reply.text);
        assert_eq!(
            acting_login(&fixture, run_id).await.as_deref(),
            Some("alice")
        );

        let unlink = respond(&fixture.state, &command(CHANNEL, "unlink")).await;
        assert!(
            unlink.private && unlink.text.contains("no longer linked"),
            "{unlink:?}"
        );
        assert_eq!(store.user_for("T1", "U1").await.unwrap(), None);
    }

    #[tokio::test]
    async fn status_and_waiting_answer_in_a_bound_channel() {
        let fixture = fixture().await;
        bind(&fixture, |_| {}).await;
        let status = respond(&fixture.state, &command(CHANNEL, "status")).await;
        assert!(status.text.contains("No active runs"), "{}", status.text);
        assert!(
            status.text.contains("Nothing needs a response"),
            "{}",
            status.text
        );
        let waiting = respond(&fixture.state, &command(CHANNEL, "waiting")).await;
        assert_eq!(waiting.text, "Nothing needs a response.");
    }

    #[tokio::test]
    async fn question_threads_survive_a_service_restart() {
        let fixture = fixture().await;
        let store = fixture.state.slack_thread_store();
        store
            .put_question(CHANNEL, "200.1", "run-7", "q-7", Utc::now())
            .await
            .unwrap();

        // A new service starts with an empty registry and loads the table.
        let registry = ThreadRegistry::new();
        slack_supervisor::load_open_questions(&fixture.state, &registry).await;

        assert_eq!(
            registry.resolve("200.1"),
            Some(SlackQuestionRef {
                run_id: "run-7".to_string(),
                qid:    "q-7".to_string(),
            })
        );
    }

    #[tokio::test]
    async fn questions_and_notifications_go_to_the_run_thread_or_the_project_channel() {
        use fabro_project::ProjectNotifyEvent;
        use fabro_slack::client::SlackClient;

        use crate::server::{PROJECT_CHANNEL_ROUTE, SLACK_THREAD_ROUTE, SlackDestination};

        let fixture = fixture().await;
        bind(&fixture, |settings| {
            settings.slack.notify = vec![ProjectNotifyEvent::RunFailed];
        })
        .await;
        let service = SlackService::with_client(
            SlackClient::new("xoxb-test".to_string()),
            "xapp-test".to_string(),
            Some("C0DEFAULT".to_string()),
        );

        // A run started from Slack: its own thread, for every event.
        let from_slack = respond(&fixture.state, &command(CHANNEL, "brief look"))
            .await
            .started
            .unwrap();
        let thread = SlackDestination {
            channel:   CHANNEL.to_string(),
            thread_ts: Some("1700000000.000100".to_string()),
        };
        assert_eq!(
            service.destination(&fixture.state, from_slack).await,
            Some(thread.clone())
        );
        assert_eq!(
            service
                .project_notification(&fixture.state, from_slack, "run.started")
                .await,
            Some((SLACK_THREAD_ROUTE, thread))
        );

        // A project run started elsewhere: the project channel, and only the
        // events the project's notify names.
        let elsewhere = github_triggers::tests::routed::start_brief(&fixture).await;
        let channel = SlackDestination {
            channel:   CHANNEL.to_string(),
            thread_ts: None,
        };
        assert_eq!(
            service.destination(&fixture.state, elsewhere).await,
            Some(channel.clone())
        );
        assert_eq!(
            service
                .project_notification(&fixture.state, elsewhere, "run.failed")
                .await,
            Some((PROJECT_CHANNEL_ROUTE, channel))
        );
        assert_eq!(
            service
                .project_notification(&fixture.state, elsewhere, "run.started")
                .await,
            None
        );

        // A run on no project: the default channel.
        let unknown = RunId::new();
        assert_eq!(
            service.destination(&fixture.state, unknown).await,
            Some(SlackDestination {
                channel:   "C0DEFAULT".to_string(),
                thread_ts: None,
            })
        );
    }
}
