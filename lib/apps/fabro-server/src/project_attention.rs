//! What needs a response on a project: derived from run summaries on each
//! request, never stored and never read from GitHub.

use chrono::{DateTime, Duration, Utc};
use fabro_api::types::{AttentionItem, AttentionKind};
use fabro_project::Project;
use fabro_types::{
    IdpIdentity, PendingReason, Principal, RepositoryProvider, Run, RunStatus, RunStatusKind,
};

/// A failed run is listed for this long after it completed.
const FAILED_WINDOW: Duration = Duration::days(7);

/// The statuses that can need a response; the store filters on these first.
pub(crate) const ATTENTION_STATUSES: [RunStatusKind; 3] = [
    RunStatusKind::Blocked,
    RunStatusKind::Pending,
    RunStatusKind::Failed,
];

/// The attention items among `runs`, each matched to its project in
/// `projects` by GitHub repository, newest first. A run on no project is left
/// out. With `mine`, only runs that user created are kept.
pub(crate) fn attention_items(
    runs: &[Run],
    projects: &[Project],
    mine: Option<&IdpIdentity>,
    now: DateTime<Utc>,
) -> Vec<AttentionItem> {
    let mut items = runs
        .iter()
        .filter(|run| !run.lifecycle.archived)
        .filter(|run| mine.is_none_or(|identity| created_by(run, identity)))
        .filter_map(|run| {
            let project = project_of(run, projects)?;
            let (kind, summary, at) = attention_of(run, now)?;
            Some(AttentionItem {
                run_id: Some(run.id.to_string()),
                release_id: None,
                rollback: false,
                project_id: project.id.to_string(),
                kind,
                title: run.title.clone(),
                workflow: run
                    .workflow
                    .display_name()
                    .map(str::to_string)
                    .unwrap_or_default(),
                summary,
                at,
            })
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|item| std::cmp::Reverse(item.at));
    items
}

fn created_by(run: &Run, identity: &IdpIdentity) -> bool {
    matches!(&run.created_by, Principal::User(user) if &user.identity == identity)
}

/// The project whose GitHub repository `run` is on, if any.
pub(crate) fn project_of<'a>(run: &Run, projects: &'a [Project]) -> Option<&'a Project> {
    let repository = run.repository.as_ref()?;
    if repository.provider != RepositoryProvider::Github {
        return None;
    }
    projects
        .iter()
        .find(|project| project.repository.eq_ignore_ascii_case(&repository.name))
}

fn attention_of(run: &Run, now: DateTime<Utc>) -> Option<(AttentionKind, String, DateTime<Utc>)> {
    let last_seen = run
        .timestamps
        .last_event_at
        .unwrap_or(run.timestamps.created_at);
    match run.lifecycle.status {
        RunStatus::Blocked { .. } => {
            let question = run.current_question.as_ref()?;
            Some((AttentionKind::Question, one_line(&question.text), last_seen))
        }
        RunStatus::Pending {
            reason: PendingReason::ApprovalRequired,
        } => {
            let at = run
                .lifecycle
                .approval
                .as_ref()
                .map_or(run.timestamps.created_at, |approval| approval.requested_at);
            Some((
                AttentionKind::Approval,
                "Waiting for approval to start".to_string(),
                at,
            ))
        }
        RunStatus::Failed { reason } => {
            if run.superseded_by.is_some() {
                return None;
            }
            let completed = run.timestamps.completed_at.unwrap_or(last_seen);
            if now.signed_duration_since(completed) > FAILED_WINDOW {
                return None;
            }
            let summary = run
                .lifecycle
                .error
                .as_ref()
                .map(|error| one_line(&error.message))
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| format!("Failed: {}", reason.to_string().replace('_', " ")));
            Some((AttentionKind::Failed, summary, completed))
        }
        _ => None,
    }
}

/// The first line of `text`, trimmed and at most 200 characters.
fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() > 200 {
        let mut short = line.chars().take(199).collect::<String>();
        short.push('…');
        short
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use fabro_types::{BlockedReason, FailureReason, InterviewQuestionRecord, RunError, RunId};

    use super::*;

    fn project() -> Project {
        serde_json::from_value(serde_json::json!({
            "id": "web-app",
            "revision": "a".repeat(64),
            "name": "Web app",
            "repository": "acme/web-app",
            "default_branch": "main",
            "environment_id": "default",
            "settings": {},
            "created_by": {"kind": "system", "system_kind": "engine"},
            "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:00:00Z",
        }))
        .unwrap()
    }

    fn identity(subject: &str) -> IdpIdentity {
        serde_json::from_value(serde_json::json!({"issuer": "fabro:dev", "subject": subject}))
            .unwrap()
    }

    fn run(status: RunStatus, created_by: Principal) -> Run {
        let mut run: Run = serde_json::from_value(serde_json::json!({
            "id": RunId::new().to_string(),
            "children_count": 0,
            "title": "Investigate login",
            "goal": "Investigate login",
            "workflow": {"slug": "brief"},
            "repository": {"name": "Acme/Web-App", "origin_url": null, "provider": "github"},
            "created_by": {"kind": "system", "system_kind": "engine"},
            "origin": {"kind": "api"},
            "labels": {},
            "lifecycle": {"status": {"kind": "running"}, "archived": false},
            "models": [],
            "timestamps": {
                "created_at": "2026-12-14T10:00:00Z",
                "last_event_at": "2026-12-14T10:05:00Z",
                "completed_at": "2026-12-14T10:06:00Z",
            },
            "usage": {"tokens": {"input": 0, "output": 0, "reasoning": 0, "cache_read": 0, "cache_write": 0}},
            "size": "XS",
            "ask_fabro": {"available": false, "unavailable_reason": "sandbox_not_ready", "default_model": "m", "backend": "api"},
            "links": {"web": null},
        }))
        .unwrap();
        run.lifecycle.status = status;
        run.created_by = created_by;
        run
    }

    fn user(subject: &str) -> Principal {
        serde_json::from_value(serde_json::json!({
            "kind": "user",
            "identity": {"issuer": "fabro:dev", "subject": subject},
            "login": subject,
            "auth_method": "dev_token",
        }))
        .unwrap()
    }

    fn now() -> DateTime<Utc> {
        "2026-12-15T12:00:00Z".parse().unwrap()
    }

    fn blocked_with_question() -> Run {
        let mut run = run(
            RunStatus::Blocked {
                blocked_reason: BlockedReason::HumanInputRequired,
            },
            user("ada"),
        );
        run.current_question = Some(InterviewQuestionRecord {
            text: "Known enough to build?\nMore text".to_string(),
            ..InterviewQuestionRecord::default()
        });
        run
    }

    #[test]
    fn questions_approvals_and_recent_failures_need_a_response() {
        let question = blocked_with_question();
        let approval = run(
            RunStatus::Pending {
                reason: PendingReason::ApprovalRequired,
            },
            user("ada"),
        );
        let mut failed = run(
            RunStatus::Failed {
                reason: FailureReason::WorkflowError,
            },
            user("ada"),
        );
        failed.lifecycle.error = Some(RunError {
            message: "the checks failed".to_string(),
        });
        let running = run(RunStatus::Running, user("ada"));

        let items = attention_items(
            &[question.clone(), approval, failed, running],
            &[project()],
            None,
            now(),
        );

        let kinds = items.iter().map(|item| item.kind).collect::<Vec<_>>();
        assert_eq!(kinds, [
            AttentionKind::Failed,
            AttentionKind::Question,
            AttentionKind::Approval
        ]);
        assert!(items.iter().all(|item| item.project_id == "web-app"));
        assert_eq!(items[0].summary, "the checks failed");
        assert_eq!(items[1].summary, "Known enough to build?");
        assert_eq!(items[1].run_id, Some(question.id.to_string()));
        assert_eq!(items[1].workflow, "brief");
    }

    #[test]
    fn the_workflow_is_named_by_its_display_name() {
        let mut named = blocked_with_question();
        named.workflow.name = Some("Deliver".to_string());
        named.workflow.slug = Some("deliver".to_string());
        let mut graph_only = blocked_with_question();
        graph_only.workflow.slug = None;
        graph_only.workflow.graph_name = Some("Brief".to_string());
        graph_only.timestamps.last_event_at = Some("2026-12-14T10:04:00Z".parse().unwrap());

        let items = attention_items(&[named, graph_only], &[project()], None, now());

        let workflows = items
            .iter()
            .map(|item| item.workflow.as_str())
            .collect::<Vec<_>>();
        assert_eq!(workflows, ["Deliver", "Brief"]);
    }

    #[test]
    fn old_retried_and_archived_failures_and_unanswerable_blocks_are_left_out() {
        let failed = || {
            run(
                RunStatus::Failed {
                    reason: FailureReason::Cancelled,
                },
                user("ada"),
            )
        };
        let mut old = failed();
        old.timestamps.completed_at = Some("2026-12-01T00:00:00Z".parse().unwrap());
        let mut retried = failed();
        retried.superseded_by = Some(RunId::new());
        let mut archived = failed();
        archived.lifecycle.archived = true;
        let mut no_question = blocked_with_question();
        no_question.current_question = None;

        let items = attention_items(
            &[old, retried, archived, no_question, failed()],
            &[project()],
            None,
            now(),
        );

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].summary, "Failed: cancelled");
    }

    #[test]
    fn runs_on_other_repositories_or_hosts_are_left_out() {
        let mut other = blocked_with_question();
        other.repository.as_mut().unwrap().name = "acme/other".to_string();
        let mut gitlab = blocked_with_question();
        gitlab.repository = serde_json::from_value(serde_json::json!(
            {"name": "acme/web-app", "origin_url": null, "provider": "git"}
        ))
        .unwrap();

        assert!(attention_items(&[other, gitlab], &[project()], None, now()).is_empty());
    }

    #[test]
    fn mine_keeps_only_runs_the_caller_created_as_a_user() {
        let mut slack = blocked_with_question();
        slack.created_by = serde_json::from_value(serde_json::json!(
            {"kind": "slack", "team_id": "T1", "user_id": "U1"}
        ))
        .unwrap();
        let mut someone_else = blocked_with_question();
        someone_else.created_by = user("grace");
        let mine = blocked_with_question();

        let items = attention_items(
            &[slack, someone_else, mine.clone()],
            &[project()],
            Some(&identity("ada")),
            now(),
        );

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].run_id, Some(mine.id.to_string()));
    }
}
