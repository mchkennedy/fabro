//! GitHub polling for team projects, for a server GitHub cannot reach: every
//! minute, each project's new issue comments (and, with label triggers on,
//! issue events) are listed with `If-None-Match`, so an unchanged poll costs
//! no rate limit, and handed to the trigger router as [`TriggerEvent`]s.
//!
//! A cursor per project and stream keeps the time polled from and the last
//! `ETag`; the router's event table dedupes, so a restart neither replays nor
//! skips a comment. A project's cursor starts at its creation time, and
//! anything created before the project is skipped.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fabro_github::issues::{self, IssueComment, IssueEvent, IssueRef, Polled};
use fabro_project::{PollCursor, PollStream, Project};
use fabro_types::Principal;
use fabro_types::settings::server::WebhookStrategy;
use tokio::time::sleep;
use tracing::{debug, warn};

use super::AppState;
use super::github_triggers::{self, TriggerEvent, TriggerKind};

/// How often the poller runs.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_mins(1);

/// How GitHub events reach the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum DeliveryMode {
    /// Webhooks to the server's public URL.
    Webhook,
    /// Webhooks through a Tailscale funnel.
    Funnel,
    /// The poller.
    Poll,
}

/// The effective delivery mode: the configured strategy, or, with none set,
/// webhooks when the server's public origin is HTTPS and polling otherwise.
pub(crate) fn delivery_mode(
    strategy: Option<WebhookStrategy>,
    public_origin: Option<&str>,
) -> DeliveryMode {
    match strategy {
        Some(WebhookStrategy::ServerUrl) => DeliveryMode::Webhook,
        Some(WebhookStrategy::TailscaleFunnel) => DeliveryMode::Funnel,
        Some(WebhookStrategy::Poll) => DeliveryMode::Poll,
        None => {
            if public_origin.is_some_and(|origin| origin.starts_with("https://")) {
                DeliveryMode::Webhook
            } else {
                DeliveryMode::Poll
            }
        }
    }
}

/// The server's current delivery mode.
pub(crate) fn current_delivery_mode(state: &AppState) -> DeliveryMode {
    let settings = state.server_settings();
    let strategy = settings
        .server
        .integrations
        .github
        .webhooks
        .as_ref()
        .and_then(|webhooks| webhooks.strategy);
    delivery_mode(strategy, state.canonical_origin().ok().as_deref())
}

/// The GitHub calls the poller makes.
#[async_trait]
pub(crate) trait PollHost: Send + Sync {
    /// Comments updated at or after `since`, oldest update first.
    async fn comments(
        &self,
        repository: &str,
        since: DateTime<Utc>,
        etag: Option<&str>,
    ) -> anyhow::Result<Polled<IssueComment>>;
    /// The most recent issue events, newest first.
    async fn events(
        &self,
        repository: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Polled<IssueEvent>>;
    /// Issue or pull request `number`.
    async fn issue(&self, repository: &str, number: u64) -> anyhow::Result<IssueRef>;
}

#[async_trait]
impl PollHost for github_triggers::ServerTriggerHost {
    async fn comments(
        &self,
        repository: &str,
        since: DateTime<Utc>,
        etag: Option<&str>,
    ) -> anyhow::Result<Polled<IssueComment>> {
        let (owner, repo) = github_triggers::split(repository)?;
        issues::list_issue_comments_since(&self.context(), owner, repo, since, etag).await
    }

    async fn events(
        &self,
        repository: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Polled<IssueEvent>> {
        let (owner, repo) = github_triggers::split(repository)?;
        issues::list_issue_events(&self.context(), owner, repo, etag).await
    }

    async fn issue(&self, repository: &str, number: u64) -> anyhow::Result<IssueRef> {
        let (owner, repo) = github_triggers::split(repository)?;
        issues::get_issue(&self.context(), owner, repo, number).await
    }
}

/// The poll host: a test's, or one over the server's credentials.
async fn poll_host(state: &AppState) -> anyhow::Result<Option<Arc<dyn PollHost>>> {
    #[cfg(test)]
    if let Some(host) = state
        .github_poll_host
        .lock()
        .expect("poll host lock")
        .clone()
    {
        return Ok(Some(host));
    }
    Ok(github_triggers::server_trigger_host(state)
        .await?
        .map(|host| Arc::new(host) as Arc<dyn PollHost>))
}

pub(crate) fn spawn_github_poller(state: Arc<AppState>) {
    tokio::spawn(async move {
        let shutdown = state.shutdown_token();
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = sleep(POLL_INTERVAL) => {}
            }
            poll_once(&state).await;
        }
    });
}

/// One pass over every project, when the server polls.
pub(crate) async fn poll_once(state: &Arc<AppState>) {
    if current_delivery_mode(state) != DeliveryMode::Poll {
        return;
    }
    let host = match poll_host(state).await {
        Ok(Some(host)) => host,
        Ok(None) => {
            debug!("GitHub polling is on but no GitHub credentials are configured");
            return;
        }
        Err(err) => {
            warn!(error = %err, "GitHub credentials for polling are invalid");
            return;
        }
    };
    let projects = match state.project_store().list().await {
        Ok(projects) => projects,
        Err(err) => {
            warn!(error = %err, "Listing projects to poll failed");
            return;
        }
    };
    for project in projects {
        if let Err(err) = poll_project(state, host.as_ref(), &project).await {
            warn!(project = %project.id, error = %err, "Polling GitHub failed");
        }
    }
}

/// Poll one project's streams and hand what is new to the router.
pub(crate) async fn poll_project(
    state: &Arc<AppState>,
    host: &dyn PollHost,
    project: &Project,
) -> anyhow::Result<()> {
    let github = &project.settings.github;
    if github.comment_commands {
        poll_comments(state, host, project).await?;
    }
    if github.label_triggers {
        poll_events(state, host, project).await?;
    }
    Ok(())
}

async fn poll_comments(
    state: &Arc<AppState>,
    host: &dyn PollHost,
    project: &Project,
) -> anyhow::Result<()> {
    let cursors = state.poll_cursor_store();
    let cursor = cursors
        .get(&project.id, PollStream::Comments)
        .await?
        .unwrap_or_default();
    let since = cursor.since.unwrap_or(project.created_at);
    let Polled::Changed { items, etag } = host
        .comments(&project.repository, since, cursor.etag.as_deref())
        .await?
    else {
        return Ok(());
    };
    let mut next = since;
    for comment in items {
        next = next.max(comment.updated_at);
        if comment.created_at < project.created_at {
            continue;
        }
        // The list returns the newest comment of the last poll again (and
        // any comment edited since); skip what was handled before the
        // issue lookup. The router dedupes as well.
        if state
            .trigger_event_store()
            .get(&comment_key(comment.id))
            .await?
            .is_some()
        {
            continue;
        }
        let Some(event) = comment_event(host, project, comment).await? else {
            continue;
        };
        let actor = actor(&event.key);
        github_triggers::handle(Arc::clone(state), event, actor).await;
    }
    cursors
        .put(&project.id, PollStream::Comments, &PollCursor {
            etag,
            since: Some(next),
        })
        .await?;
    Ok(())
}

fn comment_key(id: u64) -> String {
    format!("comment:{id}")
}

async fn comment_event(
    host: &dyn PollHost,
    project: &Project,
    comment: IssueComment,
) -> anyhow::Result<Option<TriggerEvent>> {
    let Some(issue_number) = comment.issue_number() else {
        return Ok(None);
    };
    // Only a command needs the issue's link and title; other comments are
    // recorded as ignored without another call.
    let (issue_url, issue_title) = if github_triggers::parse_command(&comment.body).is_some() {
        let issue = host.issue(&project.repository, issue_number).await?;
        (issue.html_url, issue.title)
    } else {
        (String::new(), String::new())
    };
    Ok(Some(TriggerEvent {
        key: comment_key(comment.id),
        kind: TriggerKind::Comment { body: comment.body },
        repository: project.repository.clone(),
        sender_bot: comment.user.is_bot(),
        sender: comment.user.login,
        issue_number,
        issue_url,
        issue_title,
    }))
}

async fn poll_events(
    state: &Arc<AppState>,
    host: &dyn PollHost,
    project: &Project,
) -> anyhow::Result<()> {
    let cursors = state.poll_cursor_store();
    let cursor = cursors
        .get(&project.id, PollStream::Events)
        .await?
        .unwrap_or_default();
    let since = cursor.since.unwrap_or(project.created_at);
    let Polled::Changed { items, etag } = host
        .events(&project.repository, cursor.etag.as_deref())
        .await?
    else {
        return Ok(());
    };
    let mut next = since;
    // Oldest first, so runs start in the order the labels were added.
    for event in items.into_iter().rev() {
        next = next.max(event.created_at);
        if event.created_at < since || event.created_at < project.created_at {
            continue;
        }
        let Some(event) = label_event(project, event) else {
            continue;
        };
        let actor = actor(&event.key);
        github_triggers::handle(Arc::clone(state), event, actor).await;
    }
    cursors
        .put(&project.id, PollStream::Events, &PollCursor {
            etag,
            since: Some(next),
        })
        .await?;
    Ok(())
}

fn label_event(project: &Project, event: IssueEvent) -> Option<TriggerEvent> {
    if event.event != "labeled" {
        return None;
    }
    let label = event.label?;
    let issue = event.issue?;
    let actor = event.actor?;
    Some(TriggerEvent {
        key:          format!("event:{}", event.id),
        kind:         TriggerKind::Label { name: label.name },
        repository:   project.repository.clone(),
        sender_bot:   actor.is_bot(),
        sender:       actor.login,
        issue_number: issue.number,
        issue_url:    issue.html_url,
        issue_title:  issue.title,
    })
}

/// The actor a polled event acts as: the GitHub event, by its key.
fn actor(key: &str) -> Principal {
    Principal::Webhook {
        delivery_id: key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chrono::Duration as ChronoDuration;
    use fabro_github::issues::{EventLabel, GitHubUser};
    use fabro_project::TriggerOutcome;

    use super::*;
    use crate::server::github_triggers::tests::routed::{Fixture, fixture};

    #[test]
    fn with_no_strategy_an_https_server_expects_webhooks_and_others_poll() {
        assert_eq!(
            delivery_mode(None, Some("https://fabro.example.com")),
            DeliveryMode::Webhook
        );
        assert_eq!(
            delivery_mode(None, Some("http://fabro.tailnet:32276")),
            DeliveryMode::Poll
        );
        assert_eq!(delivery_mode(None, None), DeliveryMode::Poll);
        assert_eq!(
            delivery_mode(
                Some(WebhookStrategy::Poll),
                Some("https://fabro.example.com")
            ),
            DeliveryMode::Poll
        );
        assert_eq!(
            delivery_mode(Some(WebhookStrategy::TailscaleFunnel), None),
            DeliveryMode::Funnel
        );
        assert_eq!(
            delivery_mode(Some(WebhookStrategy::ServerUrl), None),
            DeliveryMode::Webhook
        );
    }

    /// A GitHub that answers every poll with the same items. With `etag`
    /// set, it sends that `ETag` and answers `304` when it is sent back.
    struct FakePollHost {
        etag:           Option<&'static str>,
        comments:       Vec<IssueComment>,
        events:         Vec<IssueEvent>,
        sent_etags:     Mutex<Vec<Option<String>>>,
        sent_since:     Mutex<Vec<DateTime<Utc>>>,
        issues_fetched: Mutex<u32>,
    }

    impl FakePollHost {
        fn new(etag: Option<&'static str>) -> Self {
            Self {
                etag,
                comments: Vec::new(),
                events: Vec::new(),
                sent_etags: Mutex::new(Vec::new()),
                sent_since: Mutex::new(Vec::new()),
                issues_fetched: Mutex::new(0),
            }
        }

        fn answer<T: Clone>(&self, etag: Option<&str>, items: &[T]) -> Polled<T> {
            self.sent_etags
                .lock()
                .unwrap()
                .push(etag.map(str::to_string));
            if etag.is_some() && etag == self.etag {
                return Polled::NotModified;
            }
            Polled::Changed {
                items: items.to_vec(),
                etag:  self.etag.map(str::to_string),
            }
        }
    }

    #[async_trait]
    impl PollHost for FakePollHost {
        async fn comments(
            &self,
            _repository: &str,
            since: DateTime<Utc>,
            etag: Option<&str>,
        ) -> anyhow::Result<Polled<IssueComment>> {
            self.sent_since.lock().unwrap().push(since);
            Ok(self.answer(etag, &self.comments))
        }

        async fn events(
            &self,
            _repository: &str,
            etag: Option<&str>,
        ) -> anyhow::Result<Polled<IssueEvent>> {
            Ok(self.answer(etag, &self.events))
        }

        async fn issue(&self, _repository: &str, number: u64) -> anyhow::Result<IssueRef> {
            *self.issues_fetched.lock().unwrap() += 1;
            Ok(IssueRef {
                number,
                title: "Login is slow".to_string(),
                html_url: format!("https://github.com/acme/app/issues/{number}"),
            })
        }
    }

    fn user(login: &str) -> GitHubUser {
        GitHubUser {
            login:     login.to_string(),
            user_type: "User".to_string(),
        }
    }

    fn comment(id: u64, body: &str, at: DateTime<Utc>) -> IssueComment {
        IssueComment {
            id,
            body: body.to_string(),
            user: user("ada"),
            issue_url: "https://api.github.com/repos/acme/app/issues/7".to_string(),
            created_at: at,
            updated_at: at,
        }
    }

    async fn project(fixture: &Fixture) -> Project {
        fixture
            .state
            .project_store()
            .get_by_repository("acme/app")
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn an_unchanged_poll_sends_the_last_etag() {
        let fixture = fixture().await;
        let project = project(&fixture).await;
        let host = FakePollHost::new(Some("W/\"one\""));

        poll_project(&fixture.state, &host, &project).await.unwrap();
        poll_project(&fixture.state, &host, &project).await.unwrap();

        assert_eq!(*host.sent_etags.lock().unwrap(), vec![
            None,
            Some("W/\"one\"".to_string())
        ]);
        // A new project's cursor starts at its creation time.
        assert_eq!(host.sent_since.lock().unwrap()[0], project.created_at);
    }

    #[tokio::test]
    async fn a_comment_is_delivered_once_across_restarts() {
        let fixture = fixture().await;
        let project = project(&fixture).await;
        let at = project.created_at + ChronoDuration::seconds(5);
        let mut host = FakePollHost::new(None);
        host.comments = vec![
            comment(41, "/fabro brief why is login slow?", at),
            comment(42, "Thanks!", at),
        ];

        poll_project(&fixture.state, &host, &project).await.unwrap();
        // A restarted server keeps nothing in memory: the next pass reads the
        // stored cursor and is answered with the same comments.
        poll_project(&fixture.state, &host, &project).await.unwrap();

        assert_eq!(fixture.materializer.captured_inputs().len(), 1);
        assert_eq!(fixture.comments().len(), 1);
        assert_eq!(*host.issues_fetched.lock().unwrap(), 1);
        let events = fixture.state.trigger_event_store();
        let started = events.get("comment:41").await.unwrap().unwrap();
        assert_eq!(started.outcome, TriggerOutcome::Started);
        let plain = events.get("comment:42").await.unwrap().unwrap();
        assert_eq!(plain.outcome, TriggerOutcome::Ignored);
        // The second pass read from the newest comment it had seen.
        assert_eq!(host.sent_since.lock().unwrap()[1], at);
    }

    #[tokio::test]
    async fn comments_older_than_the_project_are_skipped() {
        let fixture = fixture().await;
        let project = project(&fixture).await;
        let mut host = FakePollHost::new(None);
        // Edited after the project was created, so the list returns it, but
        // written before.
        let mut old = comment(
            40,
            "/fabro brief old request",
            project.created_at - ChronoDuration::hours(1),
        );
        old.updated_at = project.created_at + ChronoDuration::seconds(1);
        host.comments = vec![old];

        poll_project(&fixture.state, &host, &project).await.unwrap();

        assert!(fixture.materializer.captured_inputs().is_empty());
        assert!(fixture.comments().is_empty());
        assert!(
            fixture
                .state
                .trigger_event_store()
                .get("comment:40")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn label_events_are_polled_only_with_label_triggers_on() {
        let fixture = fixture().await;
        let mut host = FakePollHost::new(None);
        host.events = vec![IssueEvent {
            id:         77,
            event:      "labeled".to_string(),
            actor:      Some(user("ada")),
            label:      Some(EventLabel {
                name: "fabro:brief".to_string(),
            }),
            issue:      Some(IssueRef {
                number:   7,
                title:    "Login is slow".to_string(),
                html_url: "https://github.com/acme/app/issues/7".to_string(),
            }),
            created_at: Utc::now() + ChronoDuration::seconds(5),
        }];

        let before = project(&fixture).await;
        poll_project(&fixture.state, &host, &before).await.unwrap();
        assert!(fixture.materializer.captured_inputs().is_empty());

        fixture
            .set_github(|github| github.label_triggers = true)
            .await;
        let after = project(&fixture).await;
        poll_project(&fixture.state, &host, &after).await.unwrap();

        let captured = fixture.materializer.captured_inputs();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].workflow, "brief");
    }
}
