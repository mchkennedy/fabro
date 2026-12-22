//! Demo releases: `api-server` has one release in every status, one that is
//! due, some made outside Fabro and a tag that fits no track, and
//! `web-dashboard` releases from an integration branch, `next`: one release
//! has landed on `main`, one waits for its landing pull request, and the two
//! branches have moved apart. `api-server` has a beta track too:
//! betas run on staging and are promoted to production. One release is being
//! rolled back, and one was.
//! Writes are acknowledged but never stored. The runs of the releases have a
//! page too, and the one that waits can be answered.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::TimeDelta;
use fabro_api::types::{
    AttentionItem, AttentionKind, CutReleaseRequest, PaginatedReleaseList, PaginationMeta,
    PromoteReleaseRequest, ReleaseTrackListResponse, RollbackReleaseRequest,
    SetReleaseCarryOverRequest, UntrackedTags,
};
use fabro_project::Project;
use fabro_release::{
    BranchDivergence, DeployedRevision, DeploymentMatch, DeploymentState, DeploymentsUnavailable,
    DeploymentsUnavailableCode, LevelMethod, PullRequestState, Release, ReleaseChange,
    ReleaseChangeAuthor, ReleaseChangeList, ReleaseChangePullRequest, ReleaseChangeRun,
    ReleaseDeployment, ReleaseDeployments, ReleaseDraft, ReleaseLanding, ReleaseLandingState,
    ReleaseLevel, ReleasePublication, ReleasePullRequest, ReleaseReference, ReleaseReplace,
    ReleaseRevision, ReleaseRollback, ReleaseRun, ReleaseRunStage, ReleaseSchedule, ReleaseStatus,
    ReleaseTrack, ReleaseTrackDraft, ReleaseTrackReplace, ReleaseVersionScheme, RollbackStatus,
    TrackCut, UnreleasedChanges, UntrackedTag,
};
use fabro_types::{
    BlockedReason, FailureReason, InterviewOption, InterviewQuestionRecord, QuestionType, Run,
    RunId, RunStatus, SuccessReason,
};

use super::projects::{demo_principal, find, projects};
use super::{planned_items, runs, ts};
use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::server::{AppState, PaginationParams, paginate_items};

const SUGGESTED_VERSION: &str = "1.7.0";

const PRODUCTION: &str = "production";
const STAGING: &str = "staging";

/// The id every release planned in the demo gets.
const CREATED_ID: &str = "01kjzv00000000000000000170";

/// The integration branch `web-dashboard` releases from.
pub(super) const DASHBOARD: &str = "web-dashboard";
const NEXT: &str = "next";
/// `web-dashboard`'s first release, which has landed on `main`.
pub(super) const DASHBOARD_0_1_0: &str = "01kjzv000000000000000000d1";
/// `web-dashboard`'s second release, whose landing pull request is open.
pub(super) const DASHBOARD_0_2_0: &str = "01kjzv000000000000000000d2";
/// The pull request of a `web-dashboard` item that merged into `main`, not
/// into `next`.
pub(super) const WRONG_BRANCH_PULL: u64 = 59;

/// The beta that is due and that a person has to cut.
pub(super) const BETA_DUE_ID: &str = "01kjzv000000000000000001b1";

/// What the release workflow shows at its gate: the reply of its changelog
/// stage.
const GATE_CONTEXT: &str = "\
<!-- changelog:start -->
## New

- Webhook deliveries that fail are retried for up to 24 hours. (#412)

## Fixed

- A request that repeats an idempotency key gets a 409 instead of a second charge. (#409)
<!-- changelog:end -->

## Risk brief

- **Contents**: 3 changes, 1 of them planned.
- **Planned and not in this release**: Rotate webhook signing keys, Webhook delivery log.
- **Migrations**: none.
- **Breaking changes**: clients that treated a repeated idempotency key as a success now see a 409.
- **New configuration**: none.
- **Risky paths**: the base image was updated, which changes the system packages.
- **Rolling back**: redeploy v1.4.0. Retries that are already queued are dropped.
";

/// What the rollback workflow shows at its gate: the reply of its summary
/// stage.
const ROLLBACK_CONTEXT: &str = "\
## Roll back v1.4.0 to v1.3.0 on production

Approving runs the rollback command of this project for v1.3.0:

    gh workflow run deploy.yml -f tag=\"$TAG\"

**Migrations: going back does not undo them.** Check that v1.3.0 works with the database as it is now:

- db/migrations/20260224_audit_log_cursor.sql

### Undone: 2 changes in 9 files

- 5b8e1f0 Page through audit log exports (#398)
- 9c2d774 Fix token refresh on clock skew (#395)
";

fn gate_option(label: &str) -> InterviewOption {
    InterviewOption {
        key:         label.to_ascii_lowercase(),
        label:       label.to_string(),
        description: None,
        preview:     None,
    }
}

/// A commit id that is the same on every request.
fn sha(seed: u32) -> String {
    format!(
        "{:040x}",
        0x4f1c_2a9e_8b7d_6c5f_1a2b_u128 * u128::from(seed)
    )
}

fn track(project: &Project) -> ReleaseTrack {
    ReleaseTrack {
        id:             "production".parse().expect("demo track id is valid"),
        revision:       ReleaseRevision::from_bytes(project.id.as_str().as_bytes()),
        project_id:     project.id.clone(),
        name:           "Production".to_string(),
        is_default:     true,
        tag_prefix:     "v".to_string(),
        suffix:         None,
        version_scheme: ReleaseVersionScheme::Semver,
        branch:         (project.id.as_str() == DASHBOARD).then(|| NEXT.to_string()),
        workflow:       "release".to_string(),
        cadence:        None,
        cut:            TrackCut::Automatic,
        promotes_from:  None,
        deploy_target:  None,
        created_at:     project.created_at,
        updated_at:     project.updated_at,
    }
}

/// Betas are cut by a person; production releases every second Friday of the
/// month, from what the beta had.
fn tracks(project: &Project) -> Vec<ReleaseTrack> {
    let production = track(project);
    if project.id.as_str() != "api-server" {
        return vec![production];
    }
    let beta = ReleaseTrack {
        id: "beta".parse().expect("demo track id is valid"),
        revision: ReleaseRevision::from_bytes(b"demo beta track"),
        name: "Beta".to_string(),
        is_default: false,
        suffix: Some("beta".to_string()),
        cut: TrackCut::Ask,
        deploy_target: Some(STAGING.to_string()),
        ..production.clone()
    };
    vec![
        ReleaseTrack {
            cadence: Some("0 9 * * 5#2".to_string()),
            promotes_from: Some(beta.id.clone()),
            deploy_target: Some(PRODUCTION.to_string()),
            ..production
        },
        beta,
    ]
}

/// `run` is one of the demo runs, by its place in their list.
fn change(
    project: &Project,
    seed: u32,
    title: &str,
    author: &str,
    at: &str,
    pull_request: Option<u64>,
    run: Option<usize>,
) -> ReleaseChange {
    ReleaseChange {
        commit:       sha(seed),
        title:        title.to_string(),
        author:       ReleaseChangeAuthor {
            name:  author.to_string(),
            login: Some(author.to_ascii_lowercase()),
        },
        committed_at: Some(ts(at)),
        pull_request: pull_request.map(|number| ReleaseChangePullRequest {
            number,
            url: format!("https://github.com/{}/pull/{number}", project.repository),
        }),
        run:          run
            .and_then(|index| runs::summaries().into_iter().nth(index))
            .map(|run| ReleaseChangeRun {
                id:              run.id,
                title:           run.title,
                workflow:        run.workflow.slug,
                cost_usd_micros: run.usage.cost.map(|cost| cost.usd_micros),
            }),
    }
}

fn unreleased_changes(project: &Project) -> Vec<ReleaseChange> {
    if project.id.as_str() == "api-server" {
        vec![
            change(
                project,
                31,
                "Implement webhook retry logic",
                "Maya",
                "2026-03-06T09:20:00Z",
                Some(412),
                Some(5),
            ),
            change(
                project,
                30,
                "Return 409 for duplicate idempotency keys",
                "Theo",
                "2026-03-05T16:05:00Z",
                Some(409),
                None,
            ),
            change(
                project,
                29,
                "Bump the base image",
                "Theo",
                "2026-03-05T08:40:00Z",
                None,
                None,
            ),
        ]
    } else {
        vec![
            change(
                project,
                44,
                "Show the cost of each run",
                "Maya",
                "2026-03-06T10:00:00Z",
                Some(63),
                None,
            ),
            change(
                project,
                43,
                "Filter runs by label",
                "Theo",
                "2026-03-05T15:00:00Z",
                Some(62),
                None,
            ),
        ]
    }
}

/// What each `web-dashboard` release had, newest first.
fn dashboard_changes(project: &Project, version: &str) -> Vec<ReleaseChange> {
    match version {
        "0.2.0" => vec![change(
            project,
            41,
            "Add dark mode toggle",
            "Maya",
            "2026-03-04T11:00:00Z",
            Some(58),
            Some(4),
        )],
        _ => vec![change(
            project,
            40,
            "First dashboard layout",
            "Theo",
            "2026-03-02T10:00:00Z",
            None,
            None,
        )],
    }
}

/// How far `next` is from `main`: the release that has not landed and the
/// two changes after it are on `next` alone, and the item that merged into
/// `main` by mistake is on `main` alone.
pub(super) fn divergence(project: &Project) -> Option<BranchDivergence> {
    (project.id.as_str() == DASHBOARD).then(|| BranchDivergence {
        branch:         NEXT.to_string(),
        default_branch: project.default_branch.clone(),
        exists:         true,
        ahead_by:       3,
        behind_by:      1,
    })
}

fn landing(
    project: &Project,
    number: u64,
    state: ReleaseLandingState,
    level: Option<LevelMethod>,
) -> ReleaseLanding {
    ReleaseLanding {
        branch: NEXT.to_string(),
        into: project.default_branch.clone(),
        state,
        pull_request: Some(ReleasePullRequest {
            number,
            url: format!("https://github.com/{}/pull/{number}", project.repository),
            state: if state.is_on_default_branch() {
                PullRequestState::Merged
            } else {
                PullRequestState::Open
            },
            problem: None,
        }),
        level: level.map(|method| ReleaseLevel {
            method,
            problem: None,
        }),
        problem: None,
    }
}

/// `web-dashboard`'s releases: 0.1.0 has landed on `main`, and 0.2.0 waits for
/// its landing pull request.
fn dashboard_releases(project: &Project) -> Vec<Release> {
    let published = |id: &str, version: &str, seed: u32, at: &str, sequence: u128| {
        let tag = format!("v{version}");
        let changes = dashboard_changes(project, version);
        Release {
            status: ReleaseStatus::Published,
            run: Some(run(sequence, &tag, RunStatus::Succeeded {
                reason: SuccessReason::Completed,
            })),
            head_sha: Some(sha(seed)),
            publication: Some(publication(project, seed, &tag, at)),
            change_count: u32::try_from(changes.len()).ok(),
            changes: Some(list(changes)),
            ..planned(project, id, version)
        }
    };
    vec![
        Release {
            base_tag: Some("v0.1.0".to_string()),
            landing: Some(landing(project, 61, ReleaseLandingState::Open, None)),
            ..published(DASHBOARD_0_2_0, "0.2.0", 41, "2026-03-05T10:00:00Z", 109)
        },
        Release {
            landing: Some(landing(
                project,
                57,
                ReleaseLandingState::Landed,
                Some(LevelMethod::FastForward),
            )),
            ..published(DASHBOARD_0_1_0, "0.1.0", 40, "2026-03-02T16:00:00Z", 108)
        },
    ]
}

fn released_changes(project: &Project) -> Vec<ReleaseChange> {
    vec![
        change(
            project,
            24,
            "Page through audit log exports",
            "Maya",
            "2026-02-24T15:10:00Z",
            Some(398),
            None,
        ),
        change(
            project,
            23,
            "Fix token refresh on clock skew",
            "Theo",
            "2026-02-23T13:30:00Z",
            Some(395),
            None,
        ),
    ]
}

/// A planned release: the ones below start from it.
fn planned(project: &Project, id: &str, version: &str) -> Release {
    Release {
        id:             id.to_string(),
        recorded:       true,
        revision:       Some(ReleaseRevision::from_bytes(id.as_bytes())),
        project_id:     project.id.clone(),
        track_id:       track(project).id,
        name:           None,
        version:        version.to_string(),
        tag:            format!("v{version}"),
        prerelease:     false,
        target_date:    None,
        status:         ReleaseStatus::Planned,
        run:            None,
        pull_request:   None,
        base_tag:       None,
        head_sha:       None,
        publication:    None,
        promoted_from:  None,
        promoted_to:    Vec::new(),
        can_promote_to: Vec::new(),
        candidate:      None,
        deployments:    ReleaseDeployments::default(),
        rollbacks:      Vec::new(),
        change_count:   None,
        changes:        None,
        schedule:       None,
        landing:        None,
        divergence:     None,
        plan:           None,
        cancelled_at:   None,
        created_by:     Some(demo_principal()),
        created_at:     Some(ts("2026-03-05T09:00:00Z")),
        updated_at:     Some(ts("2026-03-05T09:00:00Z")),
    }
}

fn run(sequence: u128, tag: &str, status: RunStatus) -> ReleaseRun {
    let created_at = ts("2026-03-06T13:00:00Z");
    ReleaseRun {
        id: RunId::with_timestamp(created_at, sequence),
        title: format!("Release {tag}"),
        status,
        stage: None,
        question: None,
        failure: None,
        created_at,
        completed_at: status.is_terminal().then(|| ts("2026-03-06T13:20:00Z")),
    }
}

fn stage(id: &str, label: &str) -> ReleaseRunStage {
    ReleaseRunStage {
        id:    id.to_string(),
        label: label.to_string(),
    }
}

fn list(data: Vec<ReleaseChange>) -> ReleaseChangeList {
    ReleaseChangeList {
        data,
        truncated: false,
    }
}

fn publication(project: &Project, seed: u32, tag: &str, at: &str) -> ReleasePublication {
    ReleasePublication {
        commit:       sha(seed),
        url:          Some(format!(
            "https://github.com/{}/releases/tag/{tag}",
            project.repository
        )),
        published_at: Some(ts(at)),
        notes:        Some(
            "Audit log exports are paged, and token refresh tolerates clock skew.".to_string(),
        ),
    }
}

fn cut(mut release: Release, run: ReleaseRun, changes: Vec<ReleaseChange>) -> Release {
    release.status = match run.status {
        RunStatus::Blocked { .. } => ReleaseStatus::WaitingForApproval,
        status if status.is_active() => ReleaseStatus::InProgress,
        _ => ReleaseStatus::Failed,
    };
    let dashboard = release.project_id.as_str() == DASHBOARD;
    release.base_tag = Some(if dashboard { "v0.2.0" } else { "v1.4.0" }.to_string());
    release.head_sha = Some(sha(if dashboard { 44 } else { 31 }));
    release.change_count = u32::try_from(changes.len()).ok();
    release.changes = Some(list(changes));
    release.run = Some(run);
    release.schedule = None;
    release
}

fn on_beta(release: Release) -> Release {
    Release {
        track_id: "beta".parse().expect("demo track id is valid"),
        prerelease: true,
        ..release
    }
}

/// A beta tagged before the track was made, and part of its history since.
fn earlier_beta(project: &Project, version: &str, seed: u32, base: &str, at: &str) -> Release {
    let tag = format!("v{version}");
    on_beta(Release {
        recorded: false,
        revision: None,
        status: ReleaseStatus::Published,
        base_tag: Some(base.to_string()),
        head_sha: Some(sha(seed)),
        publication: Some(publication(project, seed, &tag, at)),
        change_count: Some(1),
        changes: Some(list(
            released_changes(project)
                .into_iter()
                .filter(|change| change.commit == sha(seed))
                .collect(),
        )),
        created_by: None,
        created_at: None,
        updated_at: None,
        ..planned(project, &tag, version)
    })
}

/// A production release of `api-server` older than the ones the other demo
/// pages are about, so that release metrics have a history to measure.
fn older_release(
    project: &Project,
    id: &str,
    version: &str,
    seed: u32,
    base: Option<&str>,
    at: &str,
    change_count: u32,
) -> Release {
    let tag = format!("v{version}");
    Release {
        status: ReleaseStatus::Published,
        base_tag: base.map(str::to_string),
        head_sha: Some(sha(seed)),
        publication: Some(publication(project, seed, &tag, at)),
        change_count: Some(change_count),
        ..planned(project, id, version)
    }
}

/// The demo release that waits for a person to cut it.
pub(super) fn due_release(project: &Project) -> Option<AttentionItem> {
    let release = releases(project)
        .into_iter()
        .find(|release| release.id == BETA_DUE_ID)?;
    Some(AttentionItem {
        run_id:     None,
        release_id: Some(release.id),
        rollback:   false,
        project_id: project.id.to_string(),
        kind:       AttentionKind::ReleaseDue,
        title:      format!("Release {}", release.tag),
        workflow:   "release".to_string(),
        summary:    format!(
            "Due {}, and waiting for someone to cut it",
            release.target_date?
        ),
        at:         release.schedule?.due_at,
    })
}

/// The demo release whose pull request a person has to merge.
pub(super) fn approved_release(project: &Project) -> Option<AttentionItem> {
    let release = releases(project)
        .into_iter()
        .find(|release| release.status == ReleaseStatus::Approved)?;
    Some(AttentionItem {
        run_id:     None,
        release_id: Some(release.id),
        rollback:   false,
        project_id: project.id.to_string(),
        kind:       AttentionKind::ReleaseApproved,
        title:      format!("Release {}", release.tag),
        workflow:   "release".to_string(),
        summary:    format!(
            "Approved. Merge pull request #{} to publish it",
            release.pull_request?.number
        ),
        at:         release.run?.completed_at?,
    })
}

/// The demo release that `run_id` cuts or rolls back, and whether it is the
/// latter.
pub(super) fn release_of_run(project: &Project, run_id: &str) -> Option<(String, bool)> {
    let is_run = |run: Option<&ReleaseRun>| run.is_some_and(|run| run.id.to_string() == run_id);
    releases(project).into_iter().find_map(|release| {
        let rollback = release
            .rollbacks
            .iter()
            .any(|rollback| is_run(rollback.run.as_ref()));
        (rollback || is_run(release.run.as_ref())).then_some((release.id, rollback))
    })
}

/// The releases in the order they are listed, with their changes.
fn releases(project: &Project) -> Vec<Release> {
    if project.id.as_str() == DASHBOARD {
        return dashboard_releases(project);
    }
    if project.id.as_str() != "api-server" {
        return Vec::new();
    }
    let waiting = {
        let mut run = run(101, "v1.5.0", RunStatus::Blocked {
            blocked_reason: BlockedReason::HumanInputRequired,
        });
        run.stage = Some(stage("gate@1", "Gate"));
        run.question = Some(InterviewQuestionRecord {
            id: "q-release-gate".to_string(),
            text: "Publish this release? Approve it to create the tag and the GitHub Release."
                .to_string(),
            stage: "gate".to_string(),
            question_type: QuestionType::MultipleChoice,
            options: vec![gate_option("Approve"), gate_option("Hold")],
            allow_freeform: true,
            context_display: Some(GATE_CONTEXT.to_string()),
            ..InterviewQuestionRecord::default()
        });
        Release {
            name: Some("Reliable webhooks".to_string()),
            target_date: "2026-03-07".parse().ok(),
            ..cut(
                planned(project, "01kjzv00000000000000000150", "1.5.0"),
                run,
                unreleased_changes(project),
            )
        }
    };
    let in_progress = {
        let mut run = run(102, "v1.5.1", RunStatus::Running);
        run.stage = Some(stage("verify@1", "Verify"));
        Release {
            target_date: "2026-03-10".parse().ok(),
            ..cut(
                planned(project, "01kjzv00000000000000000151", "1.5.1"),
                run,
                unreleased_changes(project),
            )
        }
    };
    let future = Release {
        name: Some("Audit log retention".to_string()),
        target_date: "2026-03-13".parse().ok(),
        schedule: Some(ReleaseSchedule {
            due_at:    ts("2026-03-13T09:00:00Z"),
            due:       false,
            automatic: true,
            refusal:   None,
        }),
        ..planned(project, "01kjzv00000000000000000160", "1.6.0")
    };
    let beta_due = on_beta(Release {
        target_date: "2026-03-06".parse().ok(),
        schedule: Some(ReleaseSchedule {
            due_at:    ts("2026-03-06T00:00:00Z"),
            due:       true,
            automatic: false,
            refusal:   None,
        }),
        ..planned(project, BETA_DUE_ID, "1.6.0-beta.2")
    });
    let approved = {
        let run = run(105, "v1.4.2", RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        });
        Release {
            status: ReleaseStatus::Approved,
            pull_request: Some(ReleasePullRequest {
                number:  414,
                url:     format!("https://github.com/{}/pull/414", project.repository),
                state:   PullRequestState::Open,
                problem: None,
            }),
            ..cut(
                planned(project, "01kjzv00000000000000000142", "1.4.2"),
                run,
                unreleased_changes(project)[1..].to_vec(),
            )
        }
    };
    let failed = {
        let mut run = run(103, "v1.4.1", RunStatus::Failed {
            reason: FailureReason::WorkflowError,
        });
        run.failure = Some("Verify failed: 2 tests failed in auth::refresh".to_string());
        cut(
            planned(project, "01kjzv00000000000000000141", "1.4.1"),
            run,
            unreleased_changes(project)[1..].to_vec(),
        )
    };
    let published = Release {
        name: Some("Audit log exports".to_string()),
        status: ReleaseStatus::Deployed,
        run: Some(run(104, "v1.4.0", RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        })),
        base_tag: Some("v1.3.0".to_string()),
        head_sha: Some(sha(24)),
        publication: Some(publication(project, 24, "v1.4.0", "2026-02-25T10:00:00Z")),
        change_count: Some(2),
        changes: Some(list(released_changes(project))),
        ..planned(project, "01kjzv00000000000000000140", "1.4.0")
    };
    // Its beta is out, and can be promoted to it.
    let candidate = {
        let tag = "v1.6.0-beta.1";
        on_beta(Release {
            status: ReleaseStatus::Deployed,
            run: Some(run(107, tag, RunStatus::Succeeded {
                reason: SuccessReason::Completed,
            })),
            base_tag: Some("v1.4.0-beta.2".to_string()),
            head_sha: Some(sha(29)),
            publication: Some(publication(project, 29, tag, "2026-03-05T11:00:00Z")),
            change_count: Some(1),
            changes: Some(list(unreleased_changes(project)[2..].to_vec())),
            ..planned(project, "01kjzv0000000000000000016b", "1.6.0-beta.1")
        })
    };
    let cancelled = Release {
        status: ReleaseStatus::Cancelled,
        cancelled_at: Some(ts("2026-02-20T09:00:00Z")),
        ..planned(project, "01kjzv00000000000000000131", "1.3.1")
    };
    let outside = Release {
        recorded: false,
        revision: None,
        status: ReleaseStatus::Published,
        head_sha: Some(sha(22)),
        publication: Some(publication(project, 22, "v1.3.0", "2026-02-10T10:00:00Z")),
        change_count: Some(1),
        changes: Some(list(vec![change(
            project,
            22,
            "Start the API server",
            "Theo",
            "2026-02-09T17:45:00Z",
            None,
            None,
        )])),
        created_by: None,
        created_at: None,
        updated_at: None,
        ..planned(project, "v1.3.0", "1.3.0")
    };
    let mut releases = vec![
        beta_due,
        waiting,
        in_progress,
        future,
        failed,
        approved,
        candidate,
        earlier_beta(
            project,
            "1.4.0-beta.2",
            24,
            "v1.4.0-beta.1",
            "2026-02-24T16:00:00Z",
        ),
        earlier_beta(
            project,
            "1.4.0-beta.1",
            23,
            "v1.3.0",
            "2026-02-23T14:00:00Z",
        ),
        published,
        cancelled,
        outside,
        Release {
            recorded: false,
            revision: None,
            status: ReleaseStatus::Published,
            head_sha: Some(sha(21)),
            publication: Some(publication(project, 21, "v1.2.0", "2026-01-20T10:00:00Z")),
            created_by: None,
            created_at: None,
            updated_at: None,
            ..planned(project, "v1.2.0", "1.2.0")
        },
        Release {
            recorded: false,
            revision: None,
            created_by: None,
            created_at: None,
            updated_at: None,
            ..older_release(
                project,
                "v1.2.1",
                "1.2.1",
                15,
                Some("v1.2.0"),
                "2026-01-28T09:00:00Z",
                2,
            )
        },
        older_release(
            project,
            "01kjzv00000000000000000111",
            "1.1.1",
            14,
            Some("v1.1.0"),
            "2026-01-09T18:00:00Z",
            1,
        ),
        older_release(
            project,
            "01kjzv00000000000000000110",
            "1.1.0",
            13,
            Some("v1.0.1"),
            "2026-01-06T10:00:00Z",
            6,
        ),
        older_release(
            project,
            "01kjzv00000000000000000101",
            "1.0.1",
            12,
            Some("v1.0.0"),
            "2025-12-22T15:00:00Z",
            2,
        ),
        older_release(
            project,
            "01kjzv00000000000000000100",
            "1.0.0",
            11,
            None,
            "2025-12-15T10:00:00Z",
            4,
        ),
    ];
    for release in &mut releases {
        add_life(project, release);
    }
    releases
}

/// A release of `api-server`, as another one names it.
fn reference(project: &Project, track: &str, version: &str) -> ReleaseReference {
    let tag = format!("v{version}");
    let id = match version {
        "1.6.0" => "01kjzv00000000000000000160",
        "1.6.0-beta.1" => "01kjzv0000000000000000016b",
        "1.4.0" => "01kjzv00000000000000000140",
        _ => tag.as_str(),
    };
    debug_assert_eq!(project.id.as_str(), "api-server");
    ReleaseReference {
        id: id.to_string(),
        track_id: track.parse().expect("demo track id is valid"),
        version: version.to_string(),
        tag,
    }
}

/// A deployment that worked. `after` is the release it came
/// after on the target and `before` the one it came before, each with when it
/// came.
struct DemoDeployment<'a> {
    id:     u64,
    target: &'a str,
    seed:   u32,
    at:     &'a str,
    after:  Option<(ReleaseReference, u32, &'a str)>,
    before: Option<(ReleaseReference, u32, &'a str)>,
}

fn deployed(project: &Project, demo: DemoDeployment<'_>) -> ReleaseDeployment {
    let revision = |(release, seed, at): (ReleaseReference, u32, &str)| DeployedRevision {
        commit:      sha(seed),
        release:     Some(release),
        deployed_at: ts(at),
    };
    let replaced_by = demo.before.map(revision);
    ReleaseDeployment {
        id: demo.id,
        target: demo.target.to_string(),
        state: if replaced_by.is_some() {
            DeploymentState::Replaced
        } else {
            DeploymentState::Current
        },
        matched_by: DeploymentMatch::Tag,
        commit: sha(demo.seed),
        created_at: ts(demo.at),
        deployed_at: Some(ts(demo.at)),
        ended_at: replaced_by.as_ref().map(|next| next.deployed_at),
        replaced: demo.after.map(revision),
        replaced_by,
        url: Some(format!("https://{}.demo.example", demo.target)),
        log_url: Some(format!(
            "https://github.com/{}/actions/runs/{}",
            project.repository, demo.id
        )),
    }
}

/// Every deployment of a demo release, newest first. Production went from
/// 1.2.0 to 1.3.0, back, to 1.3.0 again and to 1.4.0; staging from beta to
/// beta.
fn deployments(project: &Project, tag: &str) -> ReleaseDeployments {
    let production = |version| reference(project, "production", version);
    let beta = |version| reference(project, "beta", version);
    let on = |id, target, seed, at, after, before| {
        deployed(project, DemoDeployment {
            id,
            target,
            seed,
            at,
            after,
            before,
        })
    };
    let (first, second, back, again, last) = (
        "2026-01-20T10:30:00Z",
        "2026-02-10T10:30:00Z",
        "2026-02-10T12:10:00Z",
        "2026-02-11T09:00:00Z",
        "2026-02-25T10:30:00Z",
    );
    let data = match tag {
        "v1.4.0" => vec![on(
            9105,
            PRODUCTION,
            24,
            last,
            Some((production("1.3.0"), 22, again)),
            None,
        )],
        "v1.3.0" => vec![
            on(
                9104,
                PRODUCTION,
                22,
                again,
                Some((production("1.2.0"), 21, back)),
                Some((production("1.4.0"), 24, last)),
            ),
            on(
                9102,
                PRODUCTION,
                22,
                second,
                Some((production("1.2.0"), 21, first)),
                Some((production("1.2.0"), 21, back)),
            ),
        ],
        "v1.2.0" => vec![
            on(
                9103,
                PRODUCTION,
                21,
                back,
                Some((production("1.3.0"), 22, second)),
                Some((production("1.3.0"), 22, again)),
            ),
            on(
                9101,
                PRODUCTION,
                21,
                first,
                None,
                Some((production("1.3.0"), 22, second)),
            ),
        ],
        "v1.6.0-beta.1" => vec![on(
            9202,
            STAGING,
            29,
            "2026-03-05T11:20:00Z",
            Some((beta("1.4.0-beta.2"), 24, "2026-02-24T16:20:00Z")),
            None,
        )],
        "v1.4.0-beta.2" => vec![on(
            9201,
            STAGING,
            24,
            "2026-02-24T16:20:00Z",
            None,
            Some((beta("1.6.0-beta.1"), 29, "2026-03-05T11:20:00Z")),
        )],
        // How it looks when GitHub does not say.
        "v1.4.0-beta.1" => {
            return ReleaseDeployments {
                unavailable: Some(DeploymentsUnavailable {
                    code:   DeploymentsUnavailableCode::MissingPermission,
                    detail: "The server's GitHub credentials may not read deployments. Give the \
                             Fabro GitHub App the read permission for Deployments and accept it \
                             for the installation, or use a token that has it."
                        .to_string(),
                }),
                ..ReleaseDeployments::default()
            };
        }
        _ => Vec::new(),
    };
    ReleaseDeployments {
        data,
        ..ReleaseDeployments::default()
    }
}

fn rollback(
    project: &Project,
    sequence: u128,
    from: &str,
    to: &str,
    status: RollbackStatus,
    at: &str,
) -> ReleaseRollback {
    let run_status = match status {
        RollbackStatus::RolledBack | RollbackStatus::RevertProposed => RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        },
        RollbackStatus::InProgress => RunStatus::Running,
        RollbackStatus::WaitingForApproval => RunStatus::Blocked {
            blocked_reason: BlockedReason::HumanInputRequired,
        },
        RollbackStatus::Failed => RunStatus::Failed {
            reason: FailureReason::WorkflowError,
        },
    };
    let created_at = ts(at);
    let run = ReleaseRun {
        id: RunId::with_timestamp(created_at, sequence),
        title: format!("Roll back v{from} to v{to}"),
        stage: (status == RollbackStatus::InProgress)
            .then(|| stage("command@1", "Run the rollback command")),
        question: (status == RollbackStatus::WaitingForApproval).then(|| InterviewQuestionRecord {
            id: "q-rollback-gate".to_string(),
            text: format!("Roll v{from} back to v{to}? Read above what is undone and how."),
            stage: "gate".to_string(),
            question_type: QuestionType::MultipleChoice,
            options: vec![gate_option("Approve"), gate_option("Hold")],
            context_display: Some(ROLLBACK_CONTEXT.to_string()),
            ..InterviewQuestionRecord::default()
        }),
        created_at,
        completed_at: run_status
            .is_terminal()
            .then(|| created_at + TimeDelta::minutes(10)),
        ..run(sequence, from, run_status)
    };
    ReleaseRollback {
        run_id: run.id,
        to: reference(project, "production", to),
        deploy_target: Some(PRODUCTION.to_string()),
        status,
        pull_request: None,
        run: Some(run),
        started_by: demo_principal(),
        created_at,
    }
}

/// Where a demo release runs, what it was promoted from and to, and its
/// rollbacks.
fn add_life(project: &Project, release: &mut Release) {
    let mut deployments = deployments(project, &release.tag);
    deployments.data.truncate(1);
    release.deployments = deployments;
    match release.tag.as_str() {
        "v1.6.0" => release.candidate = Some(reference(project, "beta", "1.6.0-beta.1")),
        "v1.6.0-beta.1" => release.can_promote_to = vec![track(project).id],
        "v1.4.0-beta.2" => release.promoted_to = vec![reference(project, "production", "1.4.0")],
        "v1.4.0" => {
            release.promoted_from = Some(reference(project, "beta", "1.4.0-beta.2"));
            release.rollbacks = vec![rollback(
                project,
                201,
                "1.4.0",
                "1.3.0",
                RollbackStatus::WaitingForApproval,
                "2026-03-06T14:10:00Z",
            )];
        }
        "v1.3.0" => {
            release.rollbacks = vec![rollback(
                project,
                202,
                "1.3.0",
                "1.2.0",
                RollbackStatus::RolledBack,
                "2026-02-10T12:00:00Z",
            )];
        }
        _ => {}
    }
}

/// The runs that cut the demo releases and roll them back, as run summaries.
pub(crate) fn run_summaries() -> Vec<Run> {
    let Some(template) = runs::summaries().into_iter().next() else {
        return Vec::new();
    };
    projects()
        .iter()
        .flat_map(releases)
        .flat_map(|release| {
            let rollbacks = release
                .rollbacks
                .into_iter()
                .filter_map(|rollback| Some((rollback.run?, "Rollback")));
            release
                .run
                .map(|run| (run, "Release"))
                .into_iter()
                .chain(rollbacks)
                .collect::<Vec<_>>()
        })
        .chain([(cut_run(&format!("v{SUGGESTED_VERSION}")), "Release")])
        .map(|(run, workflow)| {
            let mut summary = template.clone();
            summary.id = run.id;
            summary.goal.clone_from(&run.title);
            summary.title = run.title;
            summary.workflow.slug = Some(workflow.to_ascii_lowercase());
            summary.workflow.name = Some(workflow.to_string());
            summary.labels.clear();
            summary.lifecycle.status = run.status;
            summary.current_question = run.question;
            summary.timestamps.created_at = run.created_at;
            summary.timestamps.started_at = Some(run.created_at);
            summary.timestamps.last_event_at = run.completed_at.or(Some(run.created_at));
            summary.timestamps.completed_at = run.completed_at;
            summary
        })
        .collect()
}

/// The run that cutting a demo release starts.
fn cut_run(tag: &str) -> ReleaseRun {
    run(106, tag, RunStatus::Submitted)
}

/// A project that has released nothing starts at 0.1.0.
fn suggested_version(project: &Project, track: &ReleaseTrack) -> &'static str {
    if project.id.as_str() == DASHBOARD {
        "0.3.0"
    } else if releases(project).is_empty() {
        "0.1.0"
    } else if track.is_prerelease() {
        "1.6.0-beta.3"
    } else {
        SUGGESTED_VERSION
    }
}

pub(super) fn find_release(project: &Project, reference: &str) -> Result<Release, ApiError> {
    releases(project)
        .into_iter()
        // Not listed, but a release that was just planned can be opened and cut.
        .chain([planned(
            project,
            CREATED_ID,
            suggested_version(project, &track(project)),
        )])
        .find(|release| release.id == reference || release.tag == reference)
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                format!("release not found: {reference}"),
                "release_not_found",
            )
        })
}

pub(super) fn find_track(project: &Project, id: Option<&str>) -> Result<ReleaseTrack, ApiError> {
    tracks(project)
        .into_iter()
        .find(|track| id.map_or(track.is_default, |id| id == track.id.as_str()))
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "release track not found",
                "release_track_not_found",
            )
        })
}

#[derive(serde::Deserialize)]
pub(crate) struct TrackParams {
    #[serde(default)]
    track: Option<String>,
}

pub(crate) async fn list_release_tracks(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let data = tracks(&find(&id)?);
    Ok(Json(ReleaseTrackListResponse { data }).into_response())
}

pub(crate) async fn get_release_track(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, track)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    Ok(Json(find_track(&find(&id)?, Some(&track))?).into_response())
}

pub(crate) async fn replace_release_track(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, track)): Path<(String, String)>,
    Json(replace): Json<ReleaseTrackReplace>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let mut track = find_track(&project, Some(&track))?;
    track.name = replace.name;
    track.tag_prefix = replace.tag_prefix;
    track.version_scheme = replace.version_scheme;
    track.workflow = replace.workflow;
    track.cadence = replace.cadence.unwrap_or(track.cadence);
    track.cut = replace.cut.unwrap_or(track.cut);
    track.promotes_from = replace.promotes_from.unwrap_or(track.promotes_from);
    track.deploy_target = replace.deploy_target.unwrap_or(track.deploy_target);
    track.is_default = replace.is_default.unwrap_or(track.is_default);
    if let Some(branch) = replace.branch {
        track.branch =
            branch.filter(|branch| !branch.is_empty() && *branch != project.default_branch);
    }
    Ok(Json(track).into_response())
}

pub(crate) async fn create_release_track(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(draft): Json<ReleaseTrackDraft>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let id = draft
        .id
        .or_else(|| draft.suffix.clone())
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "a track without a suffix needs an id",
            )
        })?;
    let production = track(&project);
    let track = ReleaseTrack {
        id,
        name: draft.name,
        is_default: draft.is_default,
        suffix: draft.suffix,
        tag_prefix: draft.tag_prefix.unwrap_or(production.tag_prefix),
        version_scheme: draft.version_scheme,
        workflow: draft.workflow.unwrap_or(production.workflow),
        cadence: draft.cadence,
        cut: draft.cut,
        promotes_from: draft.promotes_from,
        deploy_target: draft.deploy_target,
        branch: draft
            .branch
            .filter(|branch| !branch.is_empty() && *branch != project.default_branch),
        ..track(&project)
    };
    Ok((StatusCode::CREATED, Json(track)).into_response())
}

pub(crate) async fn delete_release_track(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, track)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    if find_track(&find(&id)?, Some(&track))?.is_default {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            format!("{track} is the default release track"),
            "release_track_default",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn set_carry_over(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release, key)): Path<(String, String, String)>,
    Json(request): Json<SetReleaseCarryOverRequest>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let to = request
        .release_id
        .map(|to| find_release(&project, &to))
        .transpose()?;
    let mut release = with_plan(&project, find_release(&project, &release)?);
    let missing = release
        .plan
        .iter_mut()
        .filter_map(|plan| plan.reconciliation.as_mut())
        .flat_map(|reconciliation| &mut reconciliation.missing)
        .filter(|missing| missing.item.key.as_str() == key)
        .filter_map(|missing| missing.carry_over.as_mut());
    for carry_over in missing {
        carry_over.release_id = to.as_ref().and_then(|to| to.id.parse().ok());
        carry_over.version = to.as_ref().map(|to| to.version.clone());
        carry_over.chosen = true;
    }
    Ok(Json(release).into_response())
}

pub(crate) async fn clear_carry_over(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release, _key)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let release = find_release(&project, &release)?;
    Ok(Json(with_plan(&project, release)).into_response())
}

fn with_plan(project: &Project, mut release: Release) -> Release {
    release.plan = planned_items::plan(project, &release);
    release
}

pub(crate) async fn get_unreleased_changes(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<TrackParams>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let track = find_track(&project, params.track.as_deref())?;
    let data = unreleased_changes(&project);
    let released = !releases(&project).is_empty();
    let base_tag = if project.id.as_str() == DASHBOARD {
        "v0.2.0"
    } else if track.is_prerelease() {
        "v1.6.0-beta.1"
    } else {
        "v1.4.0"
    };
    Ok(Json(UnreleasedChanges {
        suggested_version: suggested_version(&project, &track).to_string(),
        candidate: track
            .promotes_from
            .is_some()
            .then(|| reference(&project, "beta", "1.6.0-beta.1")),
        branch: track
            .branch
            .clone()
            .unwrap_or_else(|| project.default_branch.clone()),
        divergence: divergence(&project),
        track,
        base_tag: released.then(|| base_tag.to_string()),
        base_commit: released.then(|| {
            sha(if project.id.as_str() == DASHBOARD {
                41
            } else {
                24
            })
        }),
        head_commit: data.first().map(|change| change.commit.clone()),
        changes: list(data),
    })
    .into_response())
}

pub(crate) async fn list_releases(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<TrackParams>,
    Query(pagination): Query<PaginationParams>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let mut releases = releases(&project);
    if let Some(track) = params.track.as_deref() {
        let track = find_track(&project, Some(track))?;
        releases.retain(|release| release.track_id == track.id);
    }
    for release in &mut releases {
        release.changes = None;
        if let Some(publication) = &mut release.publication {
            publication.notes = None;
        } else {
            release.change_count = None;
        }
    }
    let untracked = if project.id.as_str() != "api-server" || releases.is_empty() {
        Vec::new()
    } else {
        vec![UntrackedTag {
            name:   "release-41".to_string(),
            commit: sha(9),
        }]
    };
    let total = i64::try_from(releases.len()).ok();
    let (data, has_more) = paginate_items(releases, &pagination);
    Ok(Json(PaginatedReleaseList {
        data,
        meta: PaginationMeta { has_more, total },
        untracked_tags: UntrackedTags {
            total: u32::try_from(untracked.len()).unwrap_or_default(),
            data:  untracked,
        },
    })
    .into_response())
}

pub(crate) async fn create_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(draft): Json<ReleaseDraft>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let track = find_track(&project, draft.track.as_deref())?;
    let version = draft
        .version
        .unwrap_or_else(|| suggested_version(&project, &track).to_string());
    let release = Release {
        name: draft.name,
        target_date: draft.target_date,
        prerelease: track.is_prerelease(),
        track_id: track.id,
        ..planned(&project, CREATED_ID, &version)
    };
    Ok((StatusCode::CREATED, Json(release)).into_response())
}

pub(crate) async fn get_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let mut release = find_release(&project, &release)?;
    // Nothing is stored, and the page of a release that was just planned opens
    // when it is cut, so it is shown as cut.
    if release.id == CREATED_ID {
        let run = cut_run(&release.tag);
        release = cut(release, run, unreleased_changes(&project));
    }
    if release.recorded {
        release.divergence = divergence(&project);
    }
    Ok(Json(with_plan(&project, release)).into_response())
}

pub(crate) async fn replace_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
    Json(replace): Json<ReleaseReplace>,
) -> Result<Response, ApiError> {
    let mut release = find_release(&find(&id)?, &release)?;
    release.tag = format!("v{}", replace.version);
    release.version = replace.version;
    release.name = replace.name;
    release.target_date = replace.target_date;
    if replace.cancelled {
        release.status = ReleaseStatus::Cancelled;
        release.cancelled_at = Some(ts("2026-03-06T14:30:00Z"));
    } else if release.status == ReleaseStatus::Cancelled {
        release.status = ReleaseStatus::Planned;
        release.cancelled_at = None;
    }
    Ok(Json(release).into_response())
}

pub(crate) async fn delete_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    find_release(&find(&id)?, &release)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn cut_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
    body: Option<Json<CutReleaseRequest>>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let release = find_release(&project, &release)?;
    let refusal = match release.status {
        ReleaseStatus::Published | ReleaseStatus::Deployed => {
            Some(("the tag already exists", "tag_exists"))
        }
        ReleaseStatus::Cancelled => Some(("the release is cancelled", "release_cancelled")),
        ReleaseStatus::InProgress | ReleaseStatus::WaitingForApproval => {
            Some(("the release has a run in progress", "release_run_active"))
        }
        ReleaseStatus::Planned | ReleaseStatus::Approved | ReleaseStatus::Failed => None,
    };
    // Production is promoted from the beta. The release that is planned in the
    // demo is cut from the branch all the same, so that planning one works.
    let from_branch = body.is_some_and(|Json(body)| body.from_branch) || release.id == CREATED_ID;
    let promotes = find_track(&project, Some(release.track_id.as_str()))?.promotes_from;
    let refusal = refusal.or_else(|| {
        (promotes.is_some() && !from_branch).then_some((
            "releases of the production track are promoted from the beta track",
            "promotion_required",
        ))
    });
    if let Some((message, code)) = refusal {
        return Err(ApiError::with_code(StatusCode::CONFLICT, message, code));
    }
    let run = cut_run(&release.tag);
    let changes = unreleased_changes(&project);
    Ok((StatusCode::CREATED, Json(cut(release, run, changes))).into_response())
}

/// Promoting the beta cuts the release that is planned from it.
pub(crate) async fn promote_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
    _body: Option<Json<PromoteReleaseRequest>>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let candidate = find_release(&project, &release)?;
    if !candidate.status.is_published() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "the release is not published",
            "release_not_published",
        ));
    }
    if !candidate.promoted_to.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "the tag already exists",
            "tag_exists",
        ));
    }
    if candidate.can_promote_to.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no track promotes this release",
            "release_not_promotable",
        ));
    }
    let release = find_release(&project, "v1.6.0")?;
    let run = cut_run(&release.tag);
    let changes = candidate.changes.map(|changes| changes.data);
    let release = Release {
        head_sha: candidate.head_sha,
        promoted_from: Some(reference(&project, "beta", &candidate.version)),
        candidate: None,
        ..cut(release, run, changes.unwrap_or_default())
    };
    Ok((StatusCode::CREATED, Json(release)).into_response())
}

pub(crate) async fn roll_back_release(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
    body: Option<Json<RollbackReleaseRequest>>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let mut release = find_release(&project, &release)?;
    if !release.status.is_published() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "the release is not published",
            "release_not_published",
        ));
    }
    if release.track_id == track(&project).id {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "v1.4.0 is being rolled back to v1.3.0",
            "rollback_active",
        ));
    }
    let wanted = body.and_then(|Json(body)| body.to);
    let to = releases(&project)
        .into_iter()
        .skip_while(|other| other.id != release.id)
        .skip(1)
        .filter(|other| other.status.is_published() && other.track_id == release.track_id)
        .find(|other| {
            wanted
                .as_ref()
                .is_none_or(|wanted| other.id == *wanted || other.tag == *wanted)
        });
    let Some(to) = to else {
        return Err(if wanted.is_some() {
            ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the release to go back to is not an earlier one of the same track",
                "invalid_rollback_target",
            )
        } else {
            ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                "there is no earlier release to go back to",
                "rollback_target_not_found",
            )
        });
    };
    release.rollbacks.insert(0, ReleaseRollback {
        to: reference(&project, "beta", &to.version),
        deploy_target: Some(STAGING.to_string()),
        ..rollback(
            &project,
            203,
            &release.version,
            &to.version,
            RollbackStatus::InProgress,
            "2026-03-06T14:30:00Z",
        )
    });
    Ok((StatusCode::CREATED, Json(release)).into_response())
}

pub(crate) async fn list_release_deployments(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let release = find_release(&project, &release)?;
    Ok(Json(deployments(&project, &release.tag)).into_response())
}
