//! What happens to releases without anyone asking: a dated release is cut
//! when it is due, an approved one is published when its pull request has
//! merged, and once a release is published the next one is planned and what it
//! does not have is moved there. At its end a round tells the projects'
//! channels what is new.
//!
//! The automation scheduler calls [`run_round`] with the time, at least every
//! half minute. Everything a round decides from is stored, so a round after a
//! restart does what the ones that were missed would have.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::to_bytes;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, TimeDelta, Utc};
use fabro_api::types::{AttentionItem, AttentionKind};
use fabro_project::{Project, ProjectId};
use fabro_release::{
    CutRefusal, NewRelease, PlannedItemChange, PlannedItemProgress, ReleaseCutRefusal, ReleaseId,
    ReleaseRecord, ReleaseSchedule, ReleaseStatus, ReleaseStoreError, ReleaseTrack,
    StoredCarryOver, TrackCut,
};
use fabro_types::{IdpIdentity, Principal, RunStatus, SystemActorKind};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use super::planning::Planning;
use super::publish::{Problem, Problems};
use super::{Board, CutRequest, CutSource, attention, collect, cut_runs, find_track, hold, notify};
use crate::server::{ApiError, AppState, StatusCode};

/// How long after a refused cut the next one is tried. A refusal needs a
/// person more often than time.
const CUT_AGAIN_AFTER: TimeDelta = TimeDelta::hours(1);
/// How long a release whose run ended is looked at for its tag.
const WATCHED_FOR: TimeDelta = TimeDelta::days(7);
/// How long until a release without a tag is looked at again.
const LOOK_AGAIN_AFTER: TimeDelta = TimeDelta::hours(1);
/// How long until GitHub or a planning provider that failed is asked again.
const ASK_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(10);
/// How long until the pull request of an approved release is looked at again.
/// A push to the repository has it looked at at once, where webhooks arrive.
const MERGE_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(5);
/// The most of a refusal's body that is read.
const MAX_REFUSAL_BYTES: usize = 64 * 1024;

/// What the rounds remember. Losing it in a restart costs a few reads.
#[derive(Default)]
pub(super) struct Schedule {
    /// Held for a round, so that a slow one is not run twice.
    round:    AsyncMutex<()>,
    /// The projects seen with a published release that is not settled.
    marked:   Mutex<HashSet<ProjectId>>,
    /// The releases that are left alone until a time.
    later:    Mutex<HashMap<ReleaseId, DateTime<Utc>>>,
    /// Why approved releases were not published.
    problems: Mutex<Problems>,
}

impl Schedule {
    /// Have the next round look at a project. Returns whether it is news.
    pub(super) fn mark(&self, project: &ProjectId) -> bool {
        self.marked
            .lock()
            .expect("release schedule lock")
            .insert(project.clone())
    }

    fn take_marked(&self) -> HashSet<ProjectId> {
        std::mem::take(&mut *self.marked.lock().expect("release schedule lock"))
    }

    pub(super) fn put_off(&self, id: &ReleaseId, until: DateTime<Utc>) {
        self.later
            .lock()
            .expect("release schedule lock")
            .insert(id.clone(), until);
    }

    /// Look at `ids` in the next round, whatever was found before.
    pub(super) fn look_now<'r>(&self, ids: impl IntoIterator<Item = &'r ReleaseId>) {
        let mut later = self.later.lock().expect("release schedule lock");
        for id in ids {
            later.remove(id);
        }
    }

    pub(super) fn problems(&self) -> MutexGuard<'_, Problems> {
        self.problems.lock().expect("release schedule lock")
    }

    pub(super) fn is_put_off(&self, id: &ReleaseId, now: DateTime<Utc>) -> bool {
        let mut later = self.later.lock().expect("release schedule lock");
        later.retain(|_, until| *until > now);
        later.contains_key(id)
    }
}

fn engine() -> Principal {
    Principal::System {
        system_kind: SystemActorKind::Engine,
    }
}

/// When a release is due, while it is only planned.
pub(super) fn schedule_of(
    track: &ReleaseTrack,
    record: &ReleaseRecord,
    status: ReleaseStatus,
    now: DateTime<Utc>,
) -> Option<ReleaseSchedule> {
    if status != ReleaseStatus::Planned || record.cut.is_some() {
        return None;
    }
    let due_at = track.due_at(record.target_date?);
    Some(ReleaseSchedule {
        due_at,
        due: due_at <= now,
        automatic: track.cut == TrackCut::Automatic,
        refusal: record.refusal.as_ref().map(|refusal| ReleaseCutRefusal {
            code:     refusal.code.clone(),
            detail:   refusal.detail.clone(),
            at:       refusal.at,
            retry_at: refusal.at + CUT_AGAIN_AFTER,
        }),
    })
}

/// Do everything that is due at `now`. A round that finds another one under
/// way leaves it to that one and the next.
pub(in crate::server) async fn run_round(state: Arc<AppState>, now: DateTime<Utc>) {
    let Ok(_round) = state.releases.due.round.try_lock() else {
        return;
    };
    let failed = |err: &ReleaseStoreError| {
        tracing::error!(error = %collect(err), "Reading the releases that are due failed");
    };
    match state.release_store().dated_until(now.date_naive()).await {
        Ok(dated) => {
            for record in dated {
                if let Err(err) = cut_when_due(&state, &record, now).await {
                    tracing::error!(
                        error = %err,
                        project = %record.project_id,
                        release = %record.id,
                        "A release that may be due was not looked at"
                    );
                }
            }
        }
        Err(err) => failed(&err),
    }
    match state.release_store().unsettled_cuts().await {
        Ok(cuts) => settle_published(&state, cuts, now).await,
        Err(err) => failed(&err),
    }
    super::landing::land_all(&state, now).await;
    notify::tell_news(&state, now).await;
}

// -- Cutting ----------------------------------------------------------------

async fn cut_when_due(
    state: &Arc<AppState>,
    record: &ReleaseRecord,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let Some(project) = state.project_store().get(&record.project_id).await? else {
        return Ok(());
    };
    let tracks = state.release_store().tracks(&project.id, now).await?;
    let track = find_track(&tracks, Some(record.track_id.as_str()))?;
    let is_due = |record: &ReleaseRecord| {
        record.cut.is_none()
            && record.cancelled_at.is_none()
            && record.settled_at.is_none()
            && record
                .target_date
                .is_some_and(|date| track.due_at(date) <= now)
            && record
                .refusal
                .as_ref()
                .is_none_or(|refusal| refusal.at + CUT_AGAIN_AFTER <= now)
    };
    if !is_due(record) {
        return Ok(());
    }
    if track.cut == TrackCut::Ask {
        // A person cuts it. They may have published it by hand instead.
        if !state.releases.due.is_put_off(&record.id, now) {
            state
                .releases
                .due
                .put_off(&record.id, now + LOOK_AGAIN_AFTER);
            Box::pin(Board::load(state, &project, false)).await?;
        }
        return Ok(());
    }

    let _held = hold(state, &record.id).await;
    // Someone may have cut it, or moved its date, while this one waited.
    let Some(record) = state.release_store().get(&project.id, &record.id).await? else {
        return Ok(());
    };
    if !is_due(&record) {
        return Ok(());
    }
    let Err(refusal) = cut_now(state, &project, &record, now).await else {
        return Ok(());
    };
    tracing::warn!(
        project = %project.id,
        release = %record.id,
        code = %refusal.code,
        reason = %refusal.detail,
        "A release that is due could not be cut"
    );
    state
        .release_store()
        .record_refusal(&record.id, &refusal)
        .await?;
    Ok(())
}

async fn cut_now(
    state: &Arc<AppState>,
    project: &Project,
    record: &ReleaseRecord,
    now: DateTime<Utc>,
) -> Result<(), CutRefusal> {
    let refusal = |err: &ApiError| CutRefusal {
        code:   err.code().unwrap_or("cut_failed").to_string(),
        detail: err.detail().to_string(),
        at:     now,
    };
    let board = Board::load(state, project, false)
        .await
        .map_err(|err| refusal(&err))?;
    // Published by hand: there is nothing to cut, and loading it had it
    // looked at.
    if board.tag_of(record).is_ok_and(|tag| board.tag_exists(&tag)) {
        return Ok(());
    }
    // Two releases of one track would be cut from almost the same commit.
    let busy = board
        .records
        .iter()
        .filter(|other| other.track_id == record.track_id && other.id != record.id)
        .find_map(|other| {
            let doing = if board
                .run_of(other)
                .is_some_and(|run| run.lifecycle.status.is_active())
            {
                "is being cut"
            } else if board.is_approved(&other.id) {
                "waits for its pull request to merge"
            } else {
                return None;
            };
            Some(format!(
                "release {} of the same track {doing}",
                other.version
            ))
        });
    if let Some(detail) = busy {
        return Err(CutRefusal {
            code: "release_track_busy".to_string(),
            detail,
            at: now,
        });
    }
    let request = CutRequest {
        source:   CutSource::NewestCandidate,
        base_tag: None,
        trigger:  "schedule",
    };
    let cut = Box::pin(super::cut(
        Arc::clone(state),
        project,
        &record.id,
        request,
        engine(),
        HeaderMap::new(),
    ))
    .await;
    match cut {
        Ok(_) => Ok(()),
        Err(response) => {
            let (code, detail) = refusal_of(response).await;
            Err(CutRefusal {
                code,
                detail,
                at: now,
            })
        }
    }
}

/// The code and the detail of a refused cut, as its answer has them.
async fn refusal_of(response: Response) -> (String, String) {
    let status = response.status();
    let body = to_bytes(response.into_body(), MAX_REFUSAL_BYTES)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or_default();
    let text = |field: &str| body["errors"][0][field].as_str().map(str::to_string);
    (
        text("code").unwrap_or_else(|| "cut_failed".to_string()),
        text("detail").unwrap_or_else(|| format!("the run could not be started ({status})")),
    )
}

// -- After a publication ----------------------------------------------------

/// Publish the releases whose pull request has merged and settle the published
/// ones, in the projects that were marked and in those of the `cuts` whose run
/// ended lately. One whose run ended well may wait for a merge for as long as
/// people like.
async fn settle_published(state: &Arc<AppState>, cuts: Vec<ReleaseRecord>, now: DateTime<Utc>) {
    let due = &state.releases.due;
    let mut projects = due.take_marked().into_iter().collect::<BTreeSet<_>>();
    let runs = match cut_runs(state, &cuts).await {
        Ok(runs) => runs,
        Err(err) => {
            tracing::error!(error = %err, "Reading the runs of cut releases failed");
            return;
        }
    };
    let ended = cuts
        .iter()
        .filter(|record| {
            record
                .cut
                .as_ref()
                .and_then(|cut| runs.get(&cut.run_id))
                .filter(|run| !run.lifecycle.status.is_active())
                .is_some_and(|run| {
                    matches!(run.lifecycle.status, RunStatus::Succeeded { .. })
                        || run
                            .timestamps
                            .completed_at
                            .is_some_and(|at| now.signed_duration_since(at) < WATCHED_FOR)
                })
                && !due.is_put_off(&record.id, now)
        })
        .collect::<Vec<_>>();
    projects.extend(ended.iter().map(|record| record.project_id.clone()));

    for id in projects {
        let watched = ended.iter().filter(|record| record.project_id == id);
        let waiting = match settle_project(state, &id, now).await {
            Ok(waiting) => waiting,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project = %id,
                    "The releases of a project were not looked at for a publication"
                );
                for record in watched {
                    due.put_off(&record.id, now + ASK_AGAIN_AFTER);
                }
                continue;
            }
        };
        for record in watched {
            // Settled ones are not listed again; one without a tag failed, or
            // waits for its merge.
            if !due.is_put_off(&record.id, now) {
                let after = if waiting.contains(&record.id) {
                    MERGE_AGAIN_AFTER
                } else {
                    LOOK_AGAIN_AFTER
                };
                due.put_off(&record.id, now + after);
            }
        }
    }
}

/// Returns the releases that are approved and wait for their merge.
async fn settle_project(
    state: &Arc<AppState>,
    id: &ProjectId,
    now: DateTime<Utc>,
) -> Result<HashSet<ReleaseId>, ApiError> {
    let Some(project) = state.project_store().get(id).await? else {
        return Ok(HashSet::new());
    };
    let mut board = Board::read(state, &project, false, now).await?;
    if publish_landed(state, &board, now).await? {
        board = Board::read(state, &project, false, now).await?;
    }
    let due = &state.releases.due;
    for record in board.unsettled() {
        if due.is_put_off(&record.id, now) {
            continue;
        }
        let _held = hold(state, &record.id).await;
        if let Err(err) = Box::pin(board.settle(&record)).await {
            tracing::warn!(
                error = %err,
                project = %project.id,
                release = %record.id,
                "A published release was not settled; it is tried again later"
            );
            due.put_off(&record.id, now + ASK_AGAIN_AFTER);
        }
    }
    Ok(board
        .records
        .iter()
        .filter(|record| board.is_approved(&record.id))
        .map(|record| record.id.clone())
        .collect())
}

/// Publish the approved releases of `board` whose pull request has merged.
/// Returns whether one was, or may have been.
async fn publish_landed(
    state: &Arc<AppState>,
    board: &Board<'_>,
    now: DateTime<Utc>,
) -> Result<bool, ApiError> {
    let due = &state.releases.due;
    let mut published = false;
    for record in board.landed() {
        if due.is_put_off(&record.id, now) {
            continue;
        }
        let _held = hold(state, &record.id).await;
        // Someone may have cancelled it or cut it again meanwhile.
        let stored = state
            .release_store()
            .get(&record.project_id, &record.id)
            .await?;
        if stored.is_none_or(|stored| {
            stored.cut != record.cut || stored.cancelled_at != record.cancelled_at
        }) {
            continue;
        }
        published = true;
        let Err(problem) = board.publish(&record).await else {
            continue;
        };
        tracing::warn!(
            project = %record.project_id,
            release = %record.id,
            ?problem,
            "An approved release whose pull request has merged was not published"
        );
        match problem {
            Problem::Failed(_) => due.put_off(&record.id, now + ASK_AGAIN_AFTER),
            // One with a tag is published all the same, and is settled.
            Problem::Refused(_) if board.is_published(&record)? => {}
            Problem::Refused(_) => due.put_off(&record.id, now + LOOK_AGAIN_AFTER),
        }
    }
    Ok(published)
}

impl Board<'_> {
    pub(super) fn has_unsettled(&self) -> bool {
        !self.unsettled().is_empty()
    }

    /// The recorded releases that are published and not settled.
    fn unsettled(&self) -> Vec<ReleaseRecord> {
        self.records
            .iter()
            .filter(|record| record.settled_at.is_none())
            .filter(|record| self.tag_of(record).is_ok_and(|tag| self.tag_exists(&tag)))
            .cloned()
            .collect()
    }

    /// Do what follows from `record` being published: plan the next release
    /// when the track has a cadence, and move the items it does not have.
    /// Each step finds what an earlier try did, so it can be done again.
    async fn settle(&mut self, record: &ReleaseRecord) -> Result<(), ApiError> {
        self.plan_next(record).await?;
        self.carry_items(record).await?;
        self.reader
            .state
            .release_store()
            .settle(&record.id, self.now)
            .await?;
        if let Some(settled) = self
            .records
            .iter_mut()
            .find(|settled| settled.id == record.id)
        {
            settled.settled_at = Some(self.now);
        }
        tracing::info!(
            project = %record.project_id,
            release = %record.id,
            version = %record.version,
            "Published release settled"
        );
        Ok(())
    }

    async fn plan_next(&mut self, record: &ReleaseRecord) -> Result<(), ApiError> {
        let track = self.track_of(record)?.clone();
        let Some(date) = track.next_date(record.target_date, self.now) else {
            return Ok(());
        };
        let version = track.parse_version(&record.version).ok();
        if self.next_planned(&track, version.as_ref()).is_some() {
            return Ok(());
        }
        let next = NewRelease {
            track_id:    track.id.clone(),
            version:     self.suggested_after(&track, version.as_ref()).to_string(),
            name:        None,
            target_date: Some(date),
        };
        let planned = self
            .reader
            .state
            .release_store()
            .create(&record.project_id, next, engine(), self.now)
            .await?;
        tracing::info!(
            project = %record.project_id,
            release = %planned.id,
            version = %planned.version,
            %date,
            "Next release planned by the cadence of its track"
        );
        self.records.push(planned);
        Ok(())
    }

    async fn carry_items(&self, record: &ReleaseRecord) -> Result<(), ApiError> {
        let planning = Planning::of(self.reader.state, self.project());
        let track = self.track_of(record)?;
        let found = self.items_of(&planning, record, track).await?;
        if found.is_empty() {
            return Ok(());
        }
        found.require_read()?;
        let mut release = self.recorded(record)?;
        self.add_changes(&mut release).await?;
        let reconciliation = self
            .reconcile(&planning, record, &release, &found)?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "what the release contains could not be worked out",
                )
            })?;
        for missing in reconciliation.missing {
            let Some(carry) = missing.carry_over.filter(|carry| carry.moved_at.is_none()) else {
                continue;
            };
            let change = PlannedItemChange {
                release: Some(carry.release_id.clone()),
                ..PlannedItemChange::default()
            };
            planning.update(&missing.item.key, change).await?;
            let moved = StoredCarryOver {
                key:      missing.item.key.clone(),
                to:       carry.release_id,
                chosen:   carry.chosen,
                moved_at: Some(self.now),
            };
            self.reader
                .state
                .release_store()
                .put_carry_over(&record.id, planning.id, &moved)
                .await?;
            tracing::info!(
                project = %record.project_id,
                release = %record.id,
                item = %moved.key,
                "Planned item moved on from a release that does not have it"
            );
        }
        for included in reconciliation.included {
            let progress = PlannedItemProgress::Released {
                version: release.version.clone(),
                tag:     release.tag.clone(),
            };
            // The provider's copy is a courtesy; Fabro knows it anyway.
            if let Err(err) = planning.report(&included.item.key, &progress).await {
                tracing::warn!(
                    error = %collect(&err),
                    item = %included.item.key,
                    "The planning provider was not told that an item is released"
                );
            }
        }
        Ok(())
    }
}

// -- Attention --------------------------------------------------------------

/// The releases of `projects` that are due and wait on a person: the track
/// asks, or the server could not cut them. Reads no GitHub. With `mine`, only
/// the ones that user planned.
pub(super) async fn due_releases(
    state: &AppState,
    projects: &[Project],
    mine: Option<&IdpIdentity>,
    now: DateTime<Utc>,
) -> Result<Vec<AttentionItem>, ApiError> {
    let store = state.release_store();
    let mut items = Vec::new();
    for record in store.dated_until(now.date_naive()).await? {
        if !projects
            .iter()
            .any(|project| project.id == record.project_id)
        {
            continue;
        }
        if !attention::is_of(&record, mine) {
            continue;
        }
        let tracks = store.tracks(&record.project_id, now).await?;
        let track = find_track(&tracks, Some(record.track_id.as_str()))?;
        let Some(date) = record.target_date else {
            continue;
        };
        let due_at = track.due_at(date);
        if due_at > now || (track.cut == TrackCut::Automatic && record.refusal.is_none()) {
            continue;
        }
        let summary = match &record.refusal {
            Some(refusal) => format!("Due {date} and not cut: {}", refusal.detail),
            None => format!("Due {date}, and waiting for someone to cut it"),
        };
        items.push(AttentionItem {
            run_id: None,
            release_id: Some(record.id.to_string()),
            rollback: false,
            project_id: record.project_id.to_string(),
            kind: AttentionKind::ReleaseDue,
            title: format!("Release {}", track.tag_of(&record.version)),
            workflow: track.workflow.clone(),
            summary,
            at: due_at,
        });
    }
    Ok(items)
}
