//! The releases that wait on a person: the ones that are due, the approved
//! ones whose pull request has to merge, and the runs that cut a release or
//! roll one back.
//!
//! The list is asked for every few seconds, so nothing here reads GitHub.
//! What was last read there is used when it is still around.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use fabro_api::types::{AttentionItem, AttentionKind};
use fabro_project::Project;
use fabro_release::{ReleaseCut, ReleaseRecord};
use fabro_types::{IdpIdentity, Principal, Run, RunStatus};

use super::publish::Proposed;
use super::rollback::rollback_runs;
use super::{cut_runs, find_track, schedule};
use crate::server::{ApiError, AppState};

/// Add the releases of `projects` that wait on a person to `items`, and name
/// the release of each run in it that cuts one or rolls one back. With `mine`,
/// only the releases that user planned are added.
pub(in crate::server) async fn add_releases(
    state: &AppState,
    projects: &[Project],
    mine: Option<&IdpIdentity>,
    now: DateTime<Utc>,
    items: &mut Vec<AttentionItem>,
) -> Result<(), ApiError> {
    let mut cuts = state.release_store().unsettled_cuts().await?;
    cuts.retain(|record| project_of(projects, record).is_some());
    let runs = cut_runs(state, &cuts).await?;
    let releases = cuts
        .iter()
        .filter_map(|record| {
            let run = runs.get(&record.cut.as_ref()?.run_id)?;
            Some((run.id.to_string(), record.id.to_string()))
        })
        .collect::<HashMap<_, _>>();
    for item in items.iter_mut() {
        item.release_id = item
            .run_id
            .as_ref()
            .and_then(|run| releases.get(run).cloned());
    }
    name_rollbacks(state, projects, now, items).await?;

    items.extend(schedule::due_releases(state, projects, mine, now).await?);
    for record in &cuts {
        let Some((project, cut)) = project_of(projects, record).zip(record.cut.as_ref()) else {
            continue;
        };
        let Some(run) = runs.get(&cut.run_id) else {
            continue;
        };
        if matches!(run.lifecycle.status, RunStatus::Succeeded { .. }) && is_of(record, mine) {
            items.extend(approved(state, project, record, cut, run, now).await?);
        }
    }
    Ok(())
}

/// Whether `item` is of `project` and not known to be about a release.
fn is_unnamed(item: &AttentionItem, project: &Project) -> bool {
    item.release_id.is_none() && item.project_id == project.id.as_str()
}

/// Name the release of each run in `items` that rolls one back.
async fn name_rollbacks(
    state: &AppState,
    projects: &[Project],
    now: DateTime<Utc>,
    items: &mut [AttentionItem],
) -> Result<(), ApiError> {
    let store = state.release_store();
    for project in projects {
        if !items.iter().any(|item| is_unnamed(item, project)) {
            continue;
        }
        let rollbacks = store.rollbacks(&project.id).await?;
        if rollbacks.is_empty() {
            continue;
        }
        let runs = rollback_runs(state, &rollbacks).await?;
        let tags = rollbacks
            .iter()
            .filter_map(|rollback| {
                let run = runs.get(&rollback.run_id)?;
                Some((run.id.to_string(), rollback.from_tag.as_str()))
            })
            .collect::<HashMap<_, _>>();
        let tracks = store.tracks(&project.id, now).await?;
        let records = store.list(&project.id).await?;
        for item in items.iter_mut().filter(|item| is_unnamed(item, project)) {
            let Some(tag) = item.run_id.as_ref().and_then(|run| tags.get(run)) else {
                continue;
            };
            let record = records.iter().find(|record| {
                record.cut.as_ref().map_or_else(
                    || {
                        tracks.iter().any(|track| {
                            track.id == record.track_id && track.tag_of(&record.version) == *tag
                        })
                    },
                    |cut| cut.tag_name == *tag,
                )
            });
            item.release_id =
                Some(record.map_or_else(|| (*tag).to_string(), |record| record.id.to_string()));
            item.rollback = true;
        }
    }
    Ok(())
}

fn project_of<'p>(projects: &'p [Project], record: &ReleaseRecord) -> Option<&'p Project> {
    projects
        .iter()
        .find(|project| project.id == record.project_id)
}

/// Whether `mine` planned the release, or nobody in particular is asked for.
pub(super) fn is_of(record: &ReleaseRecord, mine: Option<&IdpIdentity>) -> bool {
    mine.is_none_or(|identity| {
        matches!(&record.created_by, Principal::User(user) if user.identity == *identity)
    })
}

/// `record` as an item, when its pull request has to be merged.
async fn approved(
    state: &AppState,
    project: &Project,
    record: &ReleaseRecord,
    cut: &ReleaseCut,
    run: &Run,
    now: DateTime<Utc>,
) -> Result<Option<AttentionItem>, ApiError> {
    let Some(proposed) = Proposed::last_known(state, project, record, cut, run).await? else {
        return Ok(None);
    };
    let tracks = state.release_store().tracks(&project.id, now).await?;
    let track = find_track(&tracks, Some(record.track_id.as_str()))?;
    let pull_request = proposed.view(track.branch_or(&project.default_branch));
    // Without an answer from GitHub there is a problem that is not a person's.
    let summary = pull_request
        .problem
        .filter(|_| proposed.is_known())
        .unwrap_or_else(|| {
            format!(
                "Approved. Merge pull request #{} to publish it",
                pull_request.number
            )
        });
    Ok(Some(AttentionItem {
        run_id: None,
        release_id: Some(record.id.to_string()),
        rollback: false,
        project_id: project.id.to_string(),
        kind: AttentionKind::ReleaseApproved,
        title: format!("Release {}", cut.tag_name),
        workflow: track.workflow.clone(),
        summary,
        at: run
            .timestamps
            .completed_at
            .unwrap_or(run.timestamps.created_at),
    }))
}
