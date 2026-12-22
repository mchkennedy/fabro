//! Demo planned items: `api-server` has one in every state, and releases
//! with and without what was planned into them. Writes are acknowledged but
//! never stored. The runs of the items have a page too.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fabro_api::types::{AttachPlannedItemRunRequest, PlannedItemListResponse};
use fabro_project::Project;
use fabro_release::{
    PlannedItemChange, PlannedItemDetail, PlannedItemDraft, PlannedItemPullRequest, PlannedItemRun,
    PlannedItemRunLink, PlannedItemShipment, PlannedItemState, PlanningCapabilities,
    PullRequestState, ReconciledItem, Release, ReleaseCarryOver, ReleaseChangePullRequest,
    ReleaseId, ReleasePlan, ReleaseReconciliation, WrongBranchItem,
};
use fabro_types::{Run, RunId, RunStatus, SuccessReason};

use super::projects::{find, projects};
use super::releases::{BETA_DUE_ID, DASHBOARD, DASHBOARD_0_2_0, WRONG_BRANCH_PULL, find_release};
use super::{runs, ts};
use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::server::AppState;

const PROVIDER: &str = "fabro";
/// The key every item created in the demo gets.
const CREATED_KEY: &str = "01kjzv000000000000000000z9";

const V1_4_0: &str = "01kjzv00000000000000000140";
const V1_5_0: &str = "01kjzv00000000000000000150";
const V1_6_0: &str = "01kjzv00000000000000000160";

const EXPORTS: &str = "01kjzv000000000000000000a1";
const RETRIES: &str = "01kjzv000000000000000000a2";
const SIGNING_KEYS: &str = "01kjzv000000000000000000a3";
const DELIVERY_LOG: &str = "01kjzv000000000000000000a4";
const RETENTION: &str = "01kjzv000000000000000000a5";
const RETENTION_PER_CUSTOMER: &str = "01kjzv000000000000000000a6";
const SERVICE_ACCOUNTS: &str = "01kjzv000000000000000000a7";
const BULK_EXPORT: &str = "01kjzv000000000000000000a8";
const DARK_MODE: &str = "01kjzv000000000000000000b1";
/// Its pull request merged into `main`, not into `next`.
const PDF_EXPORT: &str = "01kjzv000000000000000000b2";

const CAPABILITIES: PlanningCapabilities = PlanningCapabilities {
    create:  true,
    edit:    true,
    assign:  true,
    reorder: true,
    delete:  true,
};

const SUCCEEDED: RunStatus = RunStatus::Succeeded {
    reason: SuccessReason::Completed,
};

fn release_id(id: &str) -> ReleaseId {
    id.parse().expect("demo release id is valid")
}

fn item(
    key: &str,
    title: &str,
    slug: &str,
    release: Option<&str>,
    position: u32,
    state: PlannedItemState,
    runs: Vec<PlannedItemRun>,
) -> PlannedItemDetail {
    PlannedItemDetail {
        provider: PROVIDER.to_string(),
        key: key.parse().expect("demo item key is valid"),
        title: title.to_string(),
        slug: Some(slug.to_string()),
        url: None,
        release_id: release.map(release_id),
        position,
        state,
        runs,
        shipped_in: Vec::new(),
    }
}

fn run(
    sequence: u128,
    title: &str,
    workflow: &str,
    status: RunStatus,
    at: &str,
    link: PlannedItemRunLink,
) -> PlannedItemRun {
    let created_at = ts(at);
    PlannedItemRun {
        id: RunId::with_timestamp(created_at, sequence),
        title: title.to_string(),
        workflow: Some(workflow.to_string()),
        status,
        link,
        pull_request: None,
        created_at,
    }
}

fn with_pull_request(
    mut run: PlannedItemRun,
    project: &Project,
    number: u64,
    state: PullRequestState,
) -> PlannedItemRun {
    run.pull_request = Some(PlannedItemPullRequest {
        number,
        url: format!("https://github.com/{}/pull/{number}", project.repository),
        state,
    });
    run
}

/// The project's items, by release and then by position.
pub(super) fn items(project: &Project) -> Vec<PlannedItemDetail> {
    use PlannedItemRunLink::{Attached, Matched, Started};
    use PlannedItemState::{Building, InReview, Merged, Planned, Released, Shaping};

    if project.id.as_str() == DASHBOARD {
        return dashboard_items(project);
    }
    if project.id.as_str() != "api-server" {
        return Vec::new();
    }
    let shipment = |track: &str, version: &str| PlannedItemShipment {
        track_id: track.parse().expect("demo track id is valid"),
        version:  version.to_string(),
        tag:      format!("v{version}"),
    };
    let exports = PlannedItemDetail {
        url: Some(format!(
            "https://github.com/{}/issues/371",
            project.repository
        )),
        shipped_in: vec![
            shipment("production", "1.4.0"),
            shipment("beta", "1.4.0-beta.2"),
        ],
        ..item(
            EXPORTS,
            "Audit log exports",
            "audit-log-exports",
            Some(V1_4_0),
            0,
            Released,
            vec![with_pull_request(
                run(
                    201,
                    "Deliver audit log exports",
                    "deliver",
                    SUCCEEDED,
                    "2026-02-23T09:00:00Z",
                    Started,
                ),
                project,
                398,
                PullRequestState::Merged,
            )],
        )
    };
    let retries = item(
        RETRIES,
        "Retry failed webhook deliveries",
        "webhook-retries",
        Some(V1_5_0),
        0,
        Merged,
        vec![
            with_pull_request(
                run(
                    203,
                    "Deliver webhook retries",
                    "deliver",
                    SUCCEEDED,
                    "2026-03-04T09:00:00Z",
                    Started,
                ),
                project,
                412,
                PullRequestState::Merged,
            ),
            run(
                202,
                "Specify webhook retries",
                "spec",
                SUCCEEDED,
                "2026-03-02T09:00:00Z",
                Started,
            ),
        ],
    );
    let signing_keys = item(
        SIGNING_KEYS,
        "Rotate webhook signing keys",
        "signing-keys",
        Some(V1_5_0),
        1,
        InReview,
        vec![with_pull_request(
            run(
                204,
                "Deliver signing key rotation",
                "deliver",
                SUCCEEDED,
                "2026-03-05T11:00:00Z",
                Matched,
            ),
            project,
            415,
            PullRequestState::Open,
        )],
    );
    let delivery_log = item(
        DELIVERY_LOG,
        "Webhook delivery log",
        "delivery-log",
        Some(V1_5_0),
        2,
        Building,
        vec![run(
            205,
            "Deliver the webhook delivery log",
            "deliver",
            RunStatus::Running,
            "2026-03-06T12:10:00Z",
            Started,
        )],
    );
    let service_accounts = item(
        SERVICE_ACCOUNTS,
        "Single sign-on for service accounts",
        "service-account-sso",
        None,
        0,
        Shaping,
        vec![run(
            207,
            "Explore single sign-on for service accounts",
            "explore",
            SUCCEEDED,
            "2026-03-03T10:00:00Z",
            Attached,
        )],
    );
    vec![
        service_accounts,
        item(
            BULK_EXPORT,
            "Bulk export API",
            "bulk-export-api",
            None,
            1,
            Planned,
            Vec::new(),
        ),
        exports,
        retries,
        signing_keys,
        delivery_log,
        item(
            RETENTION,
            "Audit log retention",
            "audit-log-retention",
            Some(V1_6_0),
            0,
            Planned,
            Vec::new(),
        ),
        item(
            RETENTION_PER_CUSTOMER,
            "Retention per customer",
            "customer-retention",
            Some(V1_6_0),
            1,
            Shaping,
            vec![run(
                206,
                "Specify retention per customer",
                "spec",
                RunStatus::Running,
                "2026-03-06T13:40:00Z",
                Started,
            )],
        ),
    ]
}

/// The runs of the demo items, as run summaries.
pub(crate) fn run_summaries() -> Vec<Run> {
    let Some(template) = runs::summaries().into_iter().next() else {
        return Vec::new();
    };
    projects()
        .iter()
        .flat_map(items)
        .flat_map(|item| item.runs)
        .map(|run| {
            let mut summary = template.clone();
            summary.id = run.id;
            summary.goal.clone_from(&run.title);
            summary.title = run.title;
            summary.workflow.name.clone_from(&run.workflow);
            summary.workflow.slug = run.workflow;
            summary.labels.clear();
            summary.lifecycle.status = run.status;
            summary.current_question = None;
            summary.timestamps.created_at = run.created_at;
            summary.timestamps.started_at = Some(run.created_at);
            summary.timestamps.last_event_at = Some(run.created_at);
            summary.timestamps.completed_at = run.status.is_terminal().then_some(run.created_at);
            summary
        })
        .collect()
}

/// `web-dashboard`'s items, both planned into 0.2.0. Dark mode merged into
/// `next` and was released; the PDF export merged into `main` by mistake.
fn dashboard_items(project: &Project) -> Vec<PlannedItemDetail> {
    let delivered = |sequence, title: &str, at, number| {
        vec![with_pull_request(
            run(
                sequence,
                title,
                "deliver",
                SUCCEEDED,
                at,
                PlannedItemRunLink::Started,
            ),
            project,
            number,
            PullRequestState::Merged,
        )]
    };
    vec![
        PlannedItemDetail {
            shipped_in: vec![PlannedItemShipment {
                track_id: "production".parse().expect("demo track id is valid"),
                version:  "0.2.0".to_string(),
                tag:      "v0.2.0".to_string(),
            }],
            ..item(
                DARK_MODE,
                "Dark mode",
                "dark-mode",
                Some(DASHBOARD_0_2_0),
                0,
                PlannedItemState::Released,
                delivered(211, "Deliver dark mode", "2026-03-04T09:00:00Z", 58),
            )
        },
        item(
            PDF_EXPORT,
            "Export a dashboard as PDF",
            "pdf-export",
            Some(DASHBOARD_0_2_0),
            1,
            PlannedItemState::Merged,
            delivered(
                212,
                "Deliver PDF export",
                "2026-03-04T15:00:00Z",
                WRONG_BRANCH_PULL,
            ),
        ),
    ]
}

/// The items of a recorded demo release, beside what it contains.
pub(super) fn plan(project: &Project, release: &Release) -> Option<ReleasePlan> {
    if !release.recorded {
        return None;
    }
    // The beta that is due leads to 1.5.0.
    let of_release = if release.id == BETA_DUE_ID {
        V1_5_0
    } else {
        release.id.as_str()
    };
    let items = items(project);
    let find = |key: &str| items.iter().find(|item| item.key.as_str() == key);
    let own = items
        .iter()
        .filter(|item| {
            item.release_id
                .as_ref()
                .is_some_and(|id| id.as_str() == of_release)
        })
        .cloned()
        .collect::<Vec<_>>();
    let reconciliation = release.changes.as_ref().map(|changes| {
        let commits = |item: &PlannedItemDetail| {
            changes
                .data
                .iter()
                .filter(|change| {
                    change.pull_request.as_ref().is_some_and(|pull| {
                        item.runs.iter().any(|run| {
                            run.pull_request
                                .as_ref()
                                .is_some_and(|own| own.number == pull.number)
                        })
                    })
                })
                .map(|change| change.commit.clone())
                .collect::<Vec<_>>()
        };
        let mut reconciliation = ReleaseReconciliation {
            included:     Vec::new(),
            missing:      Vec::new(),
            unplanned:    Vec::new(),
            wrong_branch: Vec::new(),
        };
        // It was planned into 1.4.0 first, and moved when that was published.
        let moved = find(SIGNING_KEYS).filter(|_| release.id == V1_4_0);
        for item in own.iter().chain(moved) {
            let commits = commits(item);
            let included = !commits.is_empty();
            let reconciled = ReconciledItem {
                item: item.clone(),
                commits,
                earlier_release: None,
                carry_over: (!included).then(|| carry_over(release, item)),
            };
            if included {
                reconciliation.included.push(reconciled);
            } else {
                reconciliation.missing.push(reconciled);
            }
        }
        let planned = |commit: &String| {
            reconciliation
                .included
                .iter()
                .any(|item| item.commits.contains(commit))
        };
        if release.id == DASHBOARD_0_2_0 {
            reconciliation.wrong_branch.push(WrongBranchItem {
                key:          PDF_EXPORT.parse().expect("demo item key is valid"),
                pull_request: ReleaseChangePullRequest {
                    number: WRONG_BRANCH_PULL,
                    url:    format!(
                        "https://github.com/{}/pull/{WRONG_BRANCH_PULL}",
                        project.repository
                    ),
                },
                merged_into:  project.default_branch.clone(),
                expected:     "next".to_string(),
            });
        }
        reconciliation.unplanned = changes
            .data
            .iter()
            .map(|change| change.commit.clone())
            .filter(|commit| !planned(commit))
            .collect();
        reconciliation
    });
    Some(ReleasePlan {
        provider: PROVIDER.to_string(),
        capabilities: CAPABILITIES,
        unavailable: None,
        items: own,
        reconciliation,
    })
}

fn carry_over(release: &Release, item: &PlannedItemDetail) -> ReleaseCarryOver {
    let to = |id: Option<&str>, version: Option<&str>| ReleaseCarryOver {
        release_id: id.map(release_id),
        version:    version.map(str::to_string),
        chosen:     false,
        moved_at:   None,
    };
    match (release.id.as_str(), item.key.as_str()) {
        (DASHBOARD_0_2_0, _) => to(None, None),
        (V1_4_0, _) => ReleaseCarryOver {
            moved_at: Some(ts("2026-02-25T10:01:00Z")),
            ..to(Some(V1_5_0), Some("1.5.0"))
        },
        (_, DELIVERY_LOG) => ReleaseCarryOver {
            chosen: true,
            ..to(None, None)
        },
        _ => to(Some(V1_6_0), Some("1.6.0")),
    }
}

fn not_found(key: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!("planned item not found: {key}"),
        "planned_item_not_found",
    )
}

pub(super) fn find_item(project: &Project, key: &str) -> Result<PlannedItemDetail, ApiError> {
    items(project)
        .into_iter()
        // Not listed, but an item that was just created can be opened.
        .chain([item(
            CREATED_KEY,
            "New item",
            "new-item",
            None,
            2,
            PlannedItemState::Planned,
            Vec::new(),
        )])
        .find(|item| item.key.as_str() == key)
        .ok_or_else(|| not_found(key))
}

#[derive(serde::Deserialize)]
pub(crate) struct ListParams {
    #[serde(default)]
    release:     Option<String>,
    #[serde(default)]
    unscheduled: bool,
}

pub(crate) async fn list_planned_items(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let release = match (params.release, params.unscheduled) {
        (Some(_), true) => {
            return Err(ApiError::bad_request(
                "give release or unscheduled, and not both",
            ));
        }
        (Some(reference), false) => Some(find_release(&project, &reference)?.id),
        (None, _) => None,
    };
    let data = items(&project)
        .into_iter()
        .filter(|item| {
            let of = item.release_id.as_ref().map(ReleaseId::as_str);
            if params.unscheduled {
                of.is_none()
            } else {
                release.as_deref().is_none_or(|release| of == Some(release))
            }
        })
        .collect();
    Ok(Json(PlannedItemListResponse {
        provider: PROVIDER.to_string(),
        capabilities: CAPABILITIES,
        data,
        delivery_error: None,
    })
    .into_response())
}

fn issue_url(project: &Project, number: Option<u32>) -> Option<String> {
    number.map(|number| format!("https://github.com/{}/issues/{number}", project.repository))
}

pub(crate) async fn create_planned_item(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(draft): Json<PlannedItemDraft>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let created = PlannedItemDetail {
        title: draft.title,
        slug: draft.slug,
        url: issue_url(&project, draft.issue_number),
        release_id: draft.release,
        position: draft.position.unwrap_or_default(),
        ..find_item(&project, CREATED_KEY)?
    };
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

pub(crate) async fn get_planned_item(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    Ok(Json(find_item(&find(&id)?, &key)?).into_response())
}

pub(crate) async fn update_planned_item(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
    Json(change): Json<PlannedItemChange>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let mut item = find_item(&project, &key)?;
    item.title = change.title.unwrap_or(item.title);
    item.slug = change.slug.unwrap_or(item.slug);
    item.release_id = change.release.unwrap_or(item.release_id);
    item.position = change.position.unwrap_or(item.position);
    if let Some(number) = change.issue_number {
        item.url = issue_url(&project, number);
    }
    Ok(Json(item).into_response())
}

pub(crate) async fn delete_planned_item(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    find_item(&find(&id)?, &key)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn attach_planned_item_run(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
    Json(request): Json<AttachPlannedItemRunRequest>,
) -> Result<Response, ApiError> {
    let mut item = find_item(&find(&id)?, &key)?;
    let run = runs::summaries()
        .into_iter()
        .chain(run_summaries())
        .find(|run| run.id.to_string() == request.run_id)
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                format!("run not found: {}", request.run_id),
                "run_not_found",
            )
        })?;
    if !item.runs.iter().any(|attached| attached.id == run.id) {
        item.runs.insert(0, PlannedItemRun {
            id:           run.id,
            title:        run.title,
            workflow:     run.workflow.slug,
            status:       run.lifecycle.status,
            link:         PlannedItemRunLink::Attached,
            pull_request: None,
            created_at:   run.timestamps.created_at,
        });
    }
    if item.state == PlannedItemState::Planned {
        item.state = PlannedItemState::Building;
    }
    Ok(Json(item).into_response())
}

pub(crate) async fn detach_planned_item_run(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path((id, key, run_id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let mut item = find_item(&find(&id)?, &key)?;
    item.runs.retain(|run| run.id.to_string() != run_id);
    if item.runs.is_empty() {
        item.state = PlannedItemState::Planned;
    }
    Ok(Json(item).into_response())
}
