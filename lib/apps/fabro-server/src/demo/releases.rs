//! Demo releases: `api-server` has one release in every status, one that is
//! due, some made outside Fabro and a tag that fits no track, and
//! `web-dashboard` has released nothing. `api-server` has a beta track too.
//! Writes are acknowledged but never stored. The runs of the releases have a
//! page too, and the one that waits can be answered.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fabro_api::types::{
    AttentionItem, AttentionKind, CutReleaseRequest, PaginatedReleaseList, PaginationMeta,
    ReleaseTrackListResponse, SetReleaseCarryOverRequest, UntrackedTags,
};
use fabro_project::Project;
use fabro_release::{
    PullRequestState, Release, ReleaseChange, ReleaseChangeAuthor, ReleaseChangeList,
    ReleaseChangePullRequest, ReleaseChangeRun, ReleaseDraft, ReleasePublication,
    ReleasePullRequest, ReleaseReplace, ReleaseRevision, ReleaseRun, ReleaseRunStage,
    ReleaseSchedule, ReleaseStatus, ReleaseTrack, ReleaseTrackDraft, ReleaseTrackReplace,
    ReleaseVersionScheme, TrackCut, UnreleasedChanges, UntrackedTag,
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

/// The id every release planned in the demo gets.
const CREATED_ID: &str = "01kjzv00000000000000000170";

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
        branch:         None,
        workflow:       "release".to_string(),
        cadence:        None,
        cut:            TrackCut::Automatic,
        promotes_from:  None,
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
        ..production.clone()
    };
    vec![
        ReleaseTrack {
            cadence: Some("0 9 * * 5#2".to_string()),
            promotes_from: Some(beta.id.clone()),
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
                11,
                "Add dark mode toggle",
                "Maya",
                "2026-03-04T11:00:00Z",
                Some(58),
                Some(4),
            ),
            change(
                project,
                10,
                "First dashboard layout",
                "Theo",
                "2026-03-02T10:00:00Z",
                None,
                None,
            ),
        ]
    }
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
        id:           id.to_string(),
        recorded:     true,
        revision:     Some(ReleaseRevision::from_bytes(id.as_bytes())),
        project_id:   project.id.clone(),
        track_id:     track(project).id,
        name:         None,
        version:      version.to_string(),
        tag:          format!("v{version}"),
        prerelease:   false,
        target_date:  None,
        status:       ReleaseStatus::Planned,
        run:          None,
        pull_request: None,
        base_tag:     None,
        head_sha:     None,
        publication:  None,
        change_count: None,
        changes:      None,
        schedule:     None,
        plan:         None,
        cancelled_at: None,
        created_by:   Some(demo_principal()),
        created_at:   Some(ts("2026-03-05T09:00:00Z")),
        updated_at:   Some(ts("2026-03-05T09:00:00Z")),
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
    release.base_tag = (release.version != "0.1.0").then(|| "v1.4.0".to_string());
    release.head_sha = Some(sha(31));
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

/// The demo release that waits for a person to cut it.
pub(super) fn due_release(project: &Project) -> Option<AttentionItem> {
    let release = releases(project)
        .into_iter()
        .find(|release| release.id == BETA_DUE_ID)?;
    Some(AttentionItem {
        run_id:     None,
        release_id: Some(release.id),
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

/// The demo release that `run_id` cuts.
pub(super) fn release_of_run(project: &Project, run_id: &str) -> Option<String> {
    releases(project)
        .into_iter()
        .find(|release| {
            release
                .run
                .as_ref()
                .is_some_and(|run| run.id.to_string() == run_id)
        })
        .map(|release| release.id)
}

/// The releases in the order they are listed, with their changes.
fn releases(project: &Project) -> Vec<Release> {
    if project.id.as_str() != "api-server" {
        return Vec::new();
    }
    let waiting = {
        let mut run = run(101, "v1.5.0", RunStatus::Blocked {
            blocked_reason: BlockedReason::HumanInputRequired,
        });
        run.stage = Some(stage("gate@1", "Gate"));
        let option = |key: &str| InterviewOption {
            key:         key.to_ascii_lowercase(),
            label:       key.to_string(),
            description: None,
            preview:     None,
        };
        run.question = Some(InterviewQuestionRecord {
            id: "q-release-gate".to_string(),
            text: "Publish this release? Approve it to create the tag and the GitHub Release."
                .to_string(),
            stage: "gate".to_string(),
            question_type: QuestionType::MultipleChoice,
            options: vec![option("Approve"), option("Hold")],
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
        ..planned(project, BETA_DUE_ID, "1.5.0-beta.1")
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
        status: ReleaseStatus::Published,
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
    vec![
        beta_due,
        waiting,
        in_progress,
        future,
        failed,
        approved,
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
    ]
}

/// The runs that cut the demo releases, as run summaries.
pub(crate) fn run_summaries() -> Vec<Run> {
    let Some(template) = runs::summaries().into_iter().next() else {
        return Vec::new();
    };
    projects()
        .iter()
        .flat_map(releases)
        .filter_map(|release| release.run)
        .chain([cut_run(&format!("v{SUGGESTED_VERSION}"))])
        .map(|run| {
            let mut summary = template.clone();
            summary.id = run.id;
            summary.goal.clone_from(&run.title);
            summary.title = run.title;
            summary.workflow.slug = Some("release".to_string());
            summary.workflow.name = Some("Release".to_string());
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

/// Only `web-dashboard` has released nothing, so its first release is 0.1.0.
fn suggested_version(project: &Project, track: &ReleaseTrack) -> &'static str {
    if releases(project).is_empty() {
        "0.1.0"
    } else if track.is_prerelease() {
        "1.5.0-beta.2"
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

fn find_track(project: &Project, id: Option<&str>) -> Result<ReleaseTrack, ApiError> {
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
    let mut track = find_track(&find(&id)?, Some(&track))?;
    track.name = replace.name;
    track.tag_prefix = replace.tag_prefix;
    track.version_scheme = replace.version_scheme;
    track.workflow = replace.workflow;
    track.cadence = replace.cadence.unwrap_or(track.cadence);
    track.cut = replace.cut.unwrap_or(track.cut);
    track.promotes_from = replace.promotes_from.unwrap_or(track.promotes_from);
    track.is_default = replace.is_default.unwrap_or(track.is_default);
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
    let base_tag = if track.is_prerelease() {
        "v1.4.0-beta.2"
    } else {
        "v1.4.0"
    };
    Ok(Json(UnreleasedChanges {
        suggested_version: suggested_version(&project, &track).to_string(),
        track,
        branch: project.default_branch.clone(),
        base_tag: released.then(|| base_tag.to_string()),
        base_commit: released.then(|| sha(24)),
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
    let untracked = if releases.is_empty() {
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
    _body: Option<Json<CutReleaseRequest>>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let release = find_release(&project, &release)?;
    let refusal = match release.status {
        ReleaseStatus::Published => Some(("the tag already exists", "tag_exists")),
        ReleaseStatus::Cancelled => Some(("the release is cancelled", "release_cancelled")),
        ReleaseStatus::InProgress | ReleaseStatus::WaitingForApproval => {
            Some(("the release has a run in progress", "release_run_active"))
        }
        ReleaseStatus::Planned | ReleaseStatus::Approved | ReleaseStatus::Failed => None,
    };
    if let Some((message, code)) = refusal {
        return Err(ApiError::with_code(StatusCode::CONFLICT, message, code));
    }
    let run = cut_run(&release.tag);
    let changes = unreleased_changes(&project);
    Ok((StatusCode::CREATED, Json(cut(release, run, changes))).into_response())
}
