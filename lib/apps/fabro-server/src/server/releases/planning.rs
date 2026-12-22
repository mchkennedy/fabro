//! Planned items as they are served, and what a release does with them.
//!
//! The items come from the project's planning provider and from nowhere else.
//! What is known about them here is their runs, what became of the runs' pull
//! requests, and with that how far an item has got and whether a release has
//! it. A provider that cannot be asked leaves a release without its items;
//! it never keeps one from being served or cut.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use fabro_github::releases::OpenPullRequests;
use fabro_project::{PlanningProviderKind, Project};
use fabro_release::{
    FabroPlanningProvider, ItemRunFacts, PlannedItem, PlannedItemChange, PlannedItemDetail,
    PlannedItemDraft, PlannedItemKey, PlannedItemProgress, PlannedItemPullRequest,
    PlannedItemQuery, PlannedItemRun, PlannedItemRunLink, PlannedItemShipment, PlannedItemState,
    PlanningCapabilities, PlanningError, PlanningProvider, PullRequestState, ReconciledItem,
    Release, ReleaseCarryOver, ReleaseChangePullRequest, ReleaseId, ReleasePlan,
    ReleaseReconciliation, ReleaseRecord, ReleaseTrack, ReleaseTrackId, ReleaseVersion, RunLink,
    StoredCarryOver, WrongBranchItem, derive_item_state, is_shaping_workflow,
};
use fabro_types::{Run, RunId};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Board, TrackTag, collect, follow_runs, run_store_error};
use crate::server::{ApiError, AppState, StatusCode};

/// How long a planning provider may take to answer.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);
/// The most releases of a track that are searched for a pull request, newest
/// first.
const MAX_RELEASES_SEARCHED: usize = 50;
/// The most releases whose changes are worked out for one request. They are
/// stored, so the next request finds them and goes on.
const MAX_RELEASES_READ: usize = 10;
/// The most pull requests asked about for where they merged, for one
/// release.
const MAX_WRONG_BRANCH_LOOKUPS: usize = 20;

// -- The provider -----------------------------------------------------------

/// The planning provider of one project, and its name on the wire.
#[derive(Clone)]
pub(in crate::server) struct Planning {
    pub(in crate::server) id: &'static str,
    provider:                 Arc<dyn PlanningProvider>,
}

/// Do not wait for a provider forever.
async fn within<T>(
    call: impl Future<Output = Result<T, PlanningError>> + Send,
) -> Result<T, PlanningError> {
    match timeout(PROVIDER_TIMEOUT, call).await {
        Ok(answer) => answer,
        Err(elapsed) => Err(PlanningError::Unavailable {
            source: Box::new(elapsed),
        }),
    }
}

impl Planning {
    pub(in crate::server) fn of(state: &AppState, project: &Project) -> Self {
        #[cfg(test)]
        if let Some(provider) = state
            .planning_provider
            .lock()
            .expect("planning provider lock")
            .clone()
        {
            return Self {
                id: "tracker",
                provider,
            };
        }
        let kind = project.settings.release.planning.provider;
        let provider = match kind {
            PlanningProviderKind::Fabro => Arc::new(FabroPlanningProvider::new(
                state.db_pool.clone(),
                project.id.clone(),
                project.repository.clone(),
            )),
        };
        Self {
            id: kind.into(),
            provider,
        }
    }

    pub(in crate::server) fn capabilities(&self) -> PlanningCapabilities {
        self.provider.capabilities()
    }

    pub(in crate::server) async fn list(
        &self,
        query: &PlannedItemQuery,
    ) -> Result<Vec<PlannedItem>, PlanningError> {
        within(self.provider.list_items(query)).await
    }

    pub(in crate::server) async fn get(
        &self,
        key: &PlannedItemKey,
    ) -> Result<PlannedItem, PlanningError> {
        within(self.provider.get_item(key))
            .await?
            .ok_or_else(|| PlanningError::NotFound { key: key.clone() })
    }

    pub(in crate::server) async fn create(
        &self,
        draft: PlannedItemDraft,
    ) -> Result<PlannedItem, PlanningError> {
        within(self.provider.create_item(draft)).await
    }

    pub(in crate::server) async fn update(
        &self,
        key: &PlannedItemKey,
        change: PlannedItemChange,
    ) -> Result<PlannedItem, PlanningError> {
        within(self.provider.update_item(key, change)).await
    }

    pub(in crate::server) async fn delete(
        &self,
        key: &PlannedItemKey,
    ) -> Result<(), PlanningError> {
        within(self.provider.delete_item(key)).await
    }

    pub(super) async fn report(
        &self,
        key: &PlannedItemKey,
        progress: &PlannedItemProgress,
    ) -> Result<(), PlanningError> {
        within(self.provider.report_progress(key, progress)).await
    }
}

/// What a planning failure is to a caller of the API.
impl From<PlanningError> for ApiError {
    fn from(err: PlanningError) -> Self {
        let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
        match err {
            err @ PlanningError::Unsupported { .. } => {
                Self::with_code(unprocessable, err.to_string(), "planning_unsupported")
            }
            err @ PlanningError::NotFound { .. } => Self::with_code(
                StatusCode::NOT_FOUND,
                err.to_string(),
                "planned_item_not_found",
            ),
            PlanningError::ReleaseNotFound { id } => super::release_not_found(id.as_str()),
            err @ PlanningError::SlugTaken { .. } => Self::with_code(
                StatusCode::CONFLICT,
                err.to_string(),
                "planned_item_slug_taken",
            ),
            err @ PlanningError::Invalid { .. } => Self::new(unprocessable, err.to_string()),
            err @ PlanningError::Unavailable { .. } => {
                tracing::warn!(error = %collect(&err), "The planning provider could not be asked");
                Self::with_code(
                    StatusCode::BAD_GATEWAY,
                    err.to_string(),
                    "planning_unavailable",
                )
            }
            PlanningError::Store { source } => source.into(),
        }
    }
}

// -- The runs of items ------------------------------------------------------

/// A run of an item, or the retry that stands for it.
struct LinkedRun {
    run:  Run,
    link: PlannedItemRunLink,
}

/// The runs of each of `items`: the linked ones, and the ones started with an
/// item's slug and not taken off it. Newest first.
async fn runs_of_items(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    items: &[PlannedItem],
) -> Result<HashMap<PlannedItemKey, Vec<LinkedRun>>, ApiError> {
    if items.is_empty() {
        return Ok(HashMap::new());
    }
    let links = state
        .release_store()
        .run_links(&project.id, planning.id)
        .await?;
    let slugs = items
        .iter()
        .filter_map(|item| item.slug.as_deref())
        .collect::<Vec<_>>();
    let matched = state
        .stores
        .run_summaries
        .runs_by_slug_input(&project.repository, &slugs)
        .await
        .map_err(|err| run_store_error(&err))?;

    // Every run an item may have, in order of how it came to it: a run that
    // was both started from an item and matched to it was started.
    let candidates = items
        .iter()
        .map(|item| {
            let linked = links.get(&item.key).into_iter().flatten().copied();
            let mut of_item = linked
                .map(|stored| (stored.run_id, served_link(stored.link)))
                .collect::<Vec<_>>();
            let by_slug = item.slug.as_ref().and_then(|slug| matched.get(slug));
            for run_id in by_slug.into_iter().flatten() {
                if !of_item.iter().any(|(known, _)| known == run_id) {
                    of_item.push((*run_id, Some(PlannedItemRunLink::Matched)));
                }
            }
            (item.key.clone(), of_item)
        })
        .collect::<Vec<_>>();
    let ids = candidates
        .iter()
        .flat_map(|(_, of_item)| of_item.iter().map(|(id, _)| *id))
        .collect::<HashSet<_>>();
    let runs = follow_runs(state, ids).await?;

    let mut by_item = HashMap::new();
    for (key, of_item) in candidates {
        let mut found = HashMap::<RunId, LinkedRun>::new();
        let mut detached = HashSet::new();
        for (id, link) in &of_item {
            let Some(run) = runs.get(id) else {
                continue;
            };
            match link {
                // What a person said about the retry itself stands.
                None if run.id != *id
                    && of_item.iter().any(|(other, link)| {
                        *other == run.id
                            && link.is_some_and(|link| link != PlannedItemRunLink::Matched)
                    }) => {}
                None => {
                    detached.insert(run.id);
                }
                Some(link) => {
                    found.entry(run.id).or_insert_with(|| LinkedRun {
                        run:  run.clone(),
                        link: *link,
                    });
                }
            }
        }
        let mut found = found
            .into_values()
            .filter(|linked| !detached.contains(&linked.run.id))
            .collect::<Vec<_>>();
        found.sort_by_key(|linked| {
            std::cmp::Reverse((linked.run.timestamps.created_at, linked.run.id))
        });
        by_item.insert(key, found);
    }
    Ok(by_item)
}

/// The pull requests on the project's repository of each item's runs.
pub(super) async fn pull_requests_of_items(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    items: &[PlannedItem],
) -> Result<HashMap<PlannedItemKey, HashSet<u64>>, ApiError> {
    Ok(runs_of_items(state, project, planning, items)
        .await?
        .into_iter()
        .map(|(key, runs)| {
            let pulls = runs
                .iter()
                .filter_map(|linked| pull_request_of(project, &linked.run))
                .collect();
            (key, pulls)
        })
        .collect())
}

/// `None` for a run that was taken off.
fn served_link(link: RunLink) -> Option<PlannedItemRunLink> {
    match link {
        RunLink::Started => Some(PlannedItemRunLink::Started),
        RunLink::Attached => Some(PlannedItemRunLink::Attached),
        RunLink::Detached => None,
    }
}

// -- What became of pull requests -------------------------------------------

/// Where the pull requests that were asked about are.
#[derive(Default)]
struct Delivery {
    /// On a track's branch and in none of its releases: the default
    /// branch, and each integration branch.
    unreleased: HashSet<u64>,
    /// The published release each one is in, by track.
    shipped:    HashMap<ReleaseTrackId, HashMap<u64, TrackTag>>,
    /// `None` when they were not read.
    open:       Option<Arc<OpenPullRequests>>,
    /// Whether some place that could have a pull request was not read.
    partial:    bool,
    error:      Option<String>,
}

impl Delivery {
    fn unread(err: &ApiError) -> Self {
        Self {
            partial: true,
            error: Some(err.detail().to_string()),
            ..Self::default()
        }
    }

    fn state(&self, number: u64) -> PullRequestState {
        if self.unreleased.contains(&number)
            || self
                .shipped
                .values()
                .any(|shipped| shipped.contains_key(&number))
        {
            return PullRequestState::Merged;
        }
        match &self.open {
            Some(open) if open.numbers.contains(&number) => PullRequestState::Open,
            Some(open) if !open.truncated && !self.partial => PullRequestState::Closed,
            _ => PullRequestState::Unknown,
        }
    }

    fn shipped_on(&self, track: &ReleaseTrackId, number: u64) -> Option<&TrackTag> {
        self.shipped.get(track)?.get(&number)
    }
}

impl Board<'_> {
    /// Find each of `wanted`, pull requests with the time their run was
    /// created, in the releases of every track and on the default track's
    /// branch. What cannot be read is left out and said.
    async fn delivery(&self, wanted: &HashMap<u64, DateTime<Utc>>) -> Result<Delivery, ApiError> {
        let mut delivery = Delivery::default();
        if wanted.is_empty() {
            return Ok(delivery);
        }
        let mut reads_left = MAX_RELEASES_READ;
        for track in &self.tracks {
            let mut remaining = wanted.clone();
            let mut searched = 0;
            let published = self
                .releases(Some(track))?
                .into_iter()
                .filter(|release| release.status.is_published());
            for release in published {
                let Some(earliest) = remaining.values().min() else {
                    break;
                };
                // A release that was out before the run began does not have
                // its work.
                let published_at = release
                    .publication
                    .as_ref()
                    .and_then(|publication| publication.published_at);
                if published_at.is_some_and(|at| at < *earliest) {
                    continue;
                }
                if searched == MAX_RELEASES_SEARCHED {
                    delivery.partial = true;
                    break;
                }
                searched += 1;
                let mut known = self.changes_of(&release, false).await?;
                if known.is_none() && reads_left > 0 {
                    reads_left -= 1;
                    known = self.changes_of(&release, true).await?;
                }
                let Some((changes, truncated)) = known else {
                    delivery.partial = true;
                    continue;
                };
                delivery.partial |= truncated;
                let Ok(version) = track.parse_version(&release.version) else {
                    continue;
                };
                for number in changes.iter().filter_map(|change| change.pull_request) {
                    if remaining.remove(&number).is_some() {
                        delivery
                            .shipped
                            .entry(track.id.clone())
                            .or_default()
                            .insert(number, TrackTag {
                                version: version.clone(),
                                tag:     release.tag.clone(),
                            });
                    }
                }
            }
        }
        // A pull request merges into the branch its run targeted, which is an
        // integration branch for a release on such a track.
        let mut branches = HashSet::new();
        let tracks = std::iter::once(self.track(None)?).chain(&self.tracks);
        for track in tracks {
            if !branches.insert(self.branch_of(track)) {
                continue;
            }
            match self.unreleased_changes(track).await {
                Ok(Some(changes)) => {
                    delivery.partial |= changes.truncated;
                    delivery.unreleased.extend(
                        changes
                            .list
                            .iter()
                            .filter_map(|change| change.pull_request)
                            .filter(|number| wanted.contains_key(number)),
                    );
                }
                Ok(None) => {}
                Err(err) => {
                    delivery.partial = true;
                    delivery.error = Some(err.detail().to_string());
                }
            }
        }
        if wanted
            .keys()
            .any(|number| delivery.state(*number) != PullRequestState::Merged)
        {
            match self.reader.open_pull_requests().await {
                Ok(open) => delivery.open = Some(open),
                Err(err) => delivery.error = Some(err.detail().to_string()),
            }
        }
        Ok(delivery)
    }
}

// -- Items as they are served -----------------------------------------------

/// Items with their runs and how far they have got.
pub(in crate::server) struct DescribedItems {
    pub(in crate::server) data: Vec<PlannedItemDetail>,
    /// Why GitHub could not be read.
    pub(in crate::server) delivery_error: Option<String>,
    delivery: Delivery,
}

/// Describe `items`. `board` is why GitHub cannot be read when there is none.
pub(in crate::server) async fn describe_items(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    board: Result<&Board<'_>, &ApiError>,
    items: Vec<PlannedItem>,
) -> Result<DescribedItems, ApiError> {
    let mut runs = runs_of_items(state, project, planning, &items).await?;
    let mut wanted = HashMap::<u64, DateTime<Utc>>::new();
    for linked in runs.values().flatten() {
        if let Some(number) = pull_request_of(project, &linked.run) {
            let created_at = linked.run.timestamps.created_at;
            wanted
                .entry(number)
                .and_modify(|earliest| *earliest = created_at.min(*earliest))
                .or_insert(created_at);
        }
    }
    let delivery = match board {
        Ok(board) => board.delivery(&wanted).await?,
        Err(err) => Delivery::unread(err),
    };
    let data = items
        .into_iter()
        .map(|item| {
            let runs = runs.remove(&item.key).unwrap_or_default();
            // The track that decides whether it is out: its release's.
            let home = board.ok().and_then(|board| {
                let record = board
                    .records
                    .iter()
                    .find(|record| Some(&record.id) == item.release.as_ref());
                board
                    .track(record.map(|record| record.track_id.as_str()))
                    .ok()
            });
            let tracks = board.map_or(&[][..], |board| board.tracks.as_slice());
            describe_item(project, planning, item, runs, &delivery, tracks, home)
        })
        .collect();
    Ok(DescribedItems {
        data,
        delivery_error: delivery.error.clone(),
        delivery,
    })
}

/// The run's pull request, when it is on the project's repository.
fn pull_request_of(project: &Project, run: &Run) -> Option<u64> {
    let link = run.pull_request.as_ref()?;
    format!("{}/{}", link.owner, link.repo)
        .eq_ignore_ascii_case(&project.repository)
        .then_some(link.number)
}

fn describe_item(
    project: &Project,
    planning: &Planning,
    item: PlannedItem,
    linked: Vec<LinkedRun>,
    delivery: &Delivery,
    tracks: &[ReleaseTrack],
    home: Option<&ReleaseTrack>,
) -> PlannedItemDetail {
    let runs = linked
        .into_iter()
        .map(|LinkedRun { run, link }| PlannedItemRun {
            pull_request: run
                .pull_request
                .as_ref()
                .map(|pull| PlannedItemPullRequest {
                    number: pull.number,
                    url:    pull.html_url(),
                    state:  pull_request_of(project, &run)
                        .map_or(PullRequestState::Unknown, |number| delivery.state(number)),
                }),
            id: run.id,
            title: run.title,
            workflow: run.workflow.slug,
            status: run.lifecycle.status,
            link,
            created_at: run.timestamps.created_at,
        })
        .collect::<Vec<_>>();
    let on_track = |track: &ReleaseTrackId| {
        derive_item_state(&run_facts(&runs, |number| {
            delivery.shipped_on(track, number).is_some()
        }))
    };
    let state = match home {
        Some(track) => on_track(&track.id),
        None => derive_item_state(&run_facts(&runs, |_| false)),
    };
    // A track has all of an item from the highest version that has a part.
    let shipped_in = tracks
        .iter()
        .filter(|track| on_track(&track.id) == PlannedItemState::Released)
        .filter_map(|track| {
            let last = runs
                .iter()
                .filter(|run| !is_shaping_workflow(run.workflow.as_deref()))
                .filter_map(|run| delivery.shipped_on(&track.id, run.pull_request.as_ref()?.number))
                .max_by(|a, b| a.version.cmp(&b.version))?;
            Some(PlannedItemShipment {
                track_id: track.id.clone(),
                version:  last.version.to_string(),
                tag:      last.tag.clone(),
            })
        })
        .collect();
    PlannedItemDetail {
        provider: planning.id.to_string(),
        key: item.key,
        title: item.title,
        slug: item.slug,
        url: item.url,
        release_id: item.release,
        position: item.position,
        state,
        runs,
        shipped_in,
    }
}

/// The facts of `runs`, with `shipped` telling which pull requests are out.
fn run_facts<'r>(
    runs: impl IntoIterator<Item = &'r PlannedItemRun>,
    shipped: impl Fn(u64) -> bool,
) -> Vec<ItemRunFacts> {
    runs.into_iter()
        .map(|run| {
            let shipped = run
                .pull_request
                .as_ref()
                .is_some_and(|pull| shipped(pull.number));
            ItemRunFacts {
                shaping: is_shaping_workflow(run.workflow.as_deref()),
                active: run.status.is_active(),
                pull_request: run.pull_request.as_ref().map(|pull| {
                    if shipped {
                        PullRequestState::Merged
                    } else {
                        pull.state
                    }
                }),
                shipped,
            }
        })
        .collect()
}

/// `item` alone, as it is served.
pub(in crate::server) async fn describe_one(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    item: PlannedItem,
) -> Result<PlannedItemDetail, ApiError> {
    let key = item.key.clone();
    let board = Board::load(state, project, false).await;
    let described = describe_items(state, project, planning, board.as_ref(), vec![item]).await?;
    described
        .data
        .into_iter()
        .next()
        .ok_or_else(|| PlanningError::NotFound { key }.into())
}

// -- The plan of a release --------------------------------------------------

/// A release's items, those it was cut without included.
pub(super) struct ReleaseItems {
    items: DescribedItems,
    /// What was chosen for them or done with them, by key.
    rows:  HashMap<PlannedItemKey, StoredCarryOver>,
}

impl ReleaseItems {
    pub(super) fn is_empty(&self) -> bool {
        self.items.data.is_empty()
    }

    /// Refuse when the branch or a release could not be read, since an item
    /// that is out would look as if it were not.
    pub(super) fn require_read(&self) -> Result<(), ApiError> {
        match (&self.items.delivery_error, self.items.delivery.partial) {
            (Some(error), true) => Err(ApiError::with_code(
                StatusCode::BAD_GATEWAY,
                error,
                "github_error",
            )),
            _ => Ok(()),
        }
    }
}

impl Board<'_> {
    /// The releases whose items `record` is meant to have: itself, and for a
    /// prerelease the release it leads to.
    pub(super) fn planned_releases(
        &self,
        record: &ReleaseRecord,
        track: &ReleaseTrack,
    ) -> Vec<ReleaseId> {
        let mut releases = vec![record.id.clone()];
        let leads_to = track.suffix.as_ref().and_then(|_| {
            let version = track.parse_version(&record.version).ok()?;
            let main = self.tracks.iter().find(|track| track.suffix.is_none())?;
            self.records.iter().find(|record| {
                record.track_id == main.id
                    && record.cancelled_at.is_none()
                    && main
                        .parse_version(&record.version)
                        .is_ok_and(|base| base.same_base(&version))
            })
        });
        releases.extend(leads_to.map(|record| record.id.clone()));
        releases
    }

    /// The items planned into `record`, and the ones that were until it was
    /// published without them. In order, its own first.
    pub(super) async fn items_of(
        &self,
        planning: &Planning,
        record: &ReleaseRecord,
        track: &ReleaseTrack,
    ) -> Result<ReleaseItems, ApiError> {
        let releases = self.planned_releases(record, track);
        let mut items = planning
            .list(&PlannedItemQuery::Releases(releases.clone()))
            .await?;
        items.sort_by_key(|item| {
            (
                releases
                    .iter()
                    .position(|release| Some(release) == item.release.as_ref()),
                item.position,
            )
        });
        let rows = self
            .reader
            .state
            .release_store()
            .carry_overs(&record.id, planning.id)
            .await?
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect::<HashMap<_, _>>();
        let mut moved = rows
            .values()
            .filter(|row| row.moved_at.is_some() && !items.iter().any(|item| item.key == row.key))
            .map(|row| row.key.clone())
            .collect::<Vec<_>>();
        moved.sort();
        for key in moved {
            match planning.get(&key).await {
                Ok(item) => items.push(item),
                // It was deleted after it was moved.
                Err(PlanningError::NotFound { .. }) => {}
                Err(err) => return Err(err.into()),
            }
        }
        let items =
            describe_items(self.reader.state, self.project(), planning, Ok(self), items).await?;
        Ok(ReleaseItems { items, rows })
    }

    /// The items of `release`, and what it has of them once it was cut.
    pub(super) async fn plan(
        &self,
        record: &ReleaseRecord,
        release: &Release,
    ) -> Result<ReleasePlan, ApiError> {
        let planning = Planning::of(self.reader.state, self.project());
        let track = self.track_of(record)?;
        let mut plan = ReleasePlan {
            provider:       planning.id.to_string(),
            capabilities:   planning.capabilities(),
            unavailable:    None,
            items:          Vec::new(),
            reconciliation: None,
        };
        let found = match self.items_of(&planning, record, track).await {
            Ok(found) => found,
            // Whatever the reason, the release is served without them.
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project = %self.project().id,
                    release = %record.id,
                    "A release is served without its planned items"
                );
                plan.unavailable = Some(err.detail().to_string());
                return Ok(plan);
            }
        };
        plan.reconciliation = self.reconcile(&planning, record, release, &found)?;
        if let Some(reconciliation) = &mut plan.reconciliation {
            reconciliation.wrong_branch = self.wrong_branch(record, &reconciliation.missing).await;
        }
        plan.items = found
            .items
            .data
            .into_iter()
            .filter(|item| {
                found
                    .rows
                    .get(&item.key)
                    .is_none_or(|row| row.moved_at.is_none())
                    || item.release_id.as_ref() == Some(&record.id)
            })
            .collect();
        Ok(plan)
    }

    /// The missing items of `record` whose pull request merged into another
    /// branch than the one it was cut from. Only looked for where a track has
    /// an integration branch, since only then are there two places to merge.
    /// A pull request GitHub cannot say about is left out.
    async fn wrong_branch(
        &self,
        record: &ReleaseRecord,
        missing: &[ReconciledItem],
    ) -> Vec<WrongBranchItem> {
        if self.tracks.iter().all(|track| track.branch.is_none()) {
            return Vec::new();
        }
        let expected = self.release_branch_of(record).to_string();
        let mut found = Vec::new();
        let mut asked = 0;
        for missing in missing {
            for pull in missing
                .item
                .runs
                .iter()
                .filter_map(|run| run.pull_request.as_ref())
                .filter(|pull| pull.state != PullRequestState::Open)
            {
                if asked == MAX_WRONG_BRANCH_LOOKUPS {
                    return found;
                }
                asked += 1;
                let Ok(read) = self.reader.proposed_change(pull.number, false).await else {
                    continue;
                };
                if read.merged_at.is_some() && read.base_branch != expected {
                    found.push(WrongBranchItem {
                        key:          missing.item.key.clone(),
                        pull_request: ReleaseChangePullRequest {
                            number: pull.number,
                            url:    pull.url.clone(),
                        },
                        merged_into:  read.base_branch,
                        expected:     expected.clone(),
                    });
                }
            }
        }
        found
    }

    /// What was planned into `release` beside what it contains. `None` until
    /// the release's changes are known.
    pub(super) fn reconcile(
        &self,
        planning: &Planning,
        record: &ReleaseRecord,
        release: &Release,
        found: &ReleaseItems,
    ) -> Result<Option<ReleaseReconciliation>, ApiError> {
        let Some(changes) = &release.changes else {
            return Ok(None);
        };
        let track = self.track_of(record)?;
        let version = track.parse_version(&record.version).ok();
        let here = changes
            .data
            .iter()
            .filter_map(|change| change.pull_request.as_ref())
            .map(|pull| pull.number)
            .collect::<HashSet<_>>();
        let earlier = |number: u64| {
            found
                .items
                .delivery
                .shipped_on(&track.id, number)
                .filter(|tag| {
                    version
                        .as_ref()
                        .is_some_and(|version| tag.version < *version)
                })
        };
        let published_at = release
            .publication
            .as_ref()
            .and_then(|publication| publication.published_at);
        let mut reconciliation = ReleaseReconciliation {
            included:     Vec::new(),
            missing:      Vec::new(),
            unplanned:    Vec::new(),
            wrong_branch: Vec::new(),
        };
        let mut planned = HashSet::new();
        for item in &found.items.data {
            let pulls = item
                .runs
                .iter()
                .filter_map(|run| run.pull_request.as_ref())
                .map(|pull| pull.number)
                .collect::<HashSet<_>>();
            let commits = changes
                .data
                .iter()
                .filter(|change| {
                    change
                        .pull_request
                        .as_ref()
                        .is_some_and(|pull| pulls.contains(&pull.number))
                })
                .map(|change| change.commit.clone())
                .collect::<Vec<_>>();
            planned.extend(commits.iter().cloned());
            // Work that began after the release was out says nothing about
            // what the release has.
            let until = item
                .runs
                .iter()
                .filter(|run| published_at.is_none_or(|at| run.created_at <= at));
            let facts = run_facts(until, |number| {
                here.contains(&number) || earlier(number).is_some()
            });
            let row = found.rows.get(&item.key);
            let moved = row.is_some_and(|row| row.moved_at.is_some());
            let included = !moved && derive_item_state(&facts) == PlannedItemState::Released;
            let earlier_release = (included && commits.is_empty())
                .then(|| {
                    pulls
                        .iter()
                        .filter_map(|number| earlier(*number))
                        .max_by(|a, b| a.version.cmp(&b.version))
                        .map(|tag| tag.tag.clone())
                })
                .flatten();
            let reconciled = ReconciledItem {
                carry_over: if included {
                    None
                } else {
                    self.carry_over(planning, record, track, version.as_ref(), item, row)
                },
                item: item.clone(),
                commits,
                earlier_release,
            };
            if included {
                reconciliation.included.push(reconciled);
            } else {
                reconciliation.missing.push(reconciled);
            }
        }
        reconciliation.unplanned = changes
            .data
            .iter()
            .filter(|change| !planned.contains(&change.commit))
            .map(|change| change.commit.clone())
            .collect();
        Ok(Some(reconciliation))
    }

    /// Where an item `record` does not have goes, or went. `None` when Fabro
    /// moves it nowhere.
    fn carry_over(
        &self,
        planning: &Planning,
        record: &ReleaseRecord,
        track: &ReleaseTrack,
        version: Option<&ReleaseVersion>,
        item: &PlannedItemDetail,
        row: Option<&StoredCarryOver>,
    ) -> Option<ReleaseCarryOver> {
        let to = |id: Option<&ReleaseId>, chosen: bool, moved_at: Option<DateTime<Utc>>| {
            ReleaseCarryOver {
                release_id: id.cloned(),
                version: id.and_then(|id| {
                    let record = self.records.iter().find(|record| record.id == *id)?;
                    Some(record.version.clone())
                }),
                chosen,
                moved_at,
            }
        };
        if let Some(row) = row.filter(|row| row.moved_at.is_some()) {
            return Some(to(row.to.as_ref(), row.chosen, row.moved_at));
        }
        if !planning.capabilities().assign
            || record.settled_at.is_some()
            || item.release_id.as_ref() != Some(&record.id)
        {
            return None;
        }
        let open_choice = row.filter(|row| {
            row.to
                .as_ref()
                .is_none_or(|id| *id != record.id && self.is_open(id))
        });
        if let Some(row) = open_choice {
            return Some(to(row.to.as_ref(), true, None));
        }
        if let Some(next) = self.next_planned(track, version) {
            return Some(to(Some(&next.id), false, None));
        }
        // The cadence plans the next release before anything is moved.
        Some(ReleaseCarryOver {
            release_id: None,
            version:    track
                .cadence
                .as_ref()
                .map(|_| self.suggested_after(track, version).to_string()),
            chosen:     false,
            moved_at:   None,
        })
    }

    /// Whether items can still be planned into the release `id`.
    pub(in crate::server) fn is_open(&self, id: &ReleaseId) -> bool {
        self.records
            .iter()
            .find(|record| record.id == *id)
            .is_some_and(|record| {
                record.cancelled_at.is_none()
                    && record.settled_at.is_none()
                    && self.tag_of(record).is_ok_and(|tag| !self.tag_exists(&tag))
            })
    }

    /// The next release of `track` after `version` that is not out and not
    /// being cut.
    pub(super) fn next_planned(
        &self,
        track: &ReleaseTrack,
        version: Option<&ReleaseVersion>,
    ) -> Option<&ReleaseRecord> {
        self.records
            .iter()
            .filter(|record| record.track_id == track.id && self.is_open(&record.id))
            .filter(|record| {
                self.run_of(record)
                    .is_none_or(|run| !run.lifecycle.status.is_active())
            })
            .filter_map(|record| Some((track.parse_version(&record.version).ok()?, record)))
            .filter(|(other, _)| version.is_none_or(|version| other > version))
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, record)| record)
    }

    /// The release workflow's `planned_items`: the items planned into
    /// `record` that are not out on its track yet, as JSON, or nothing when
    /// there are none or the provider cannot be asked. A cut goes on
    /// without them.
    pub(super) async fn planned_items_input(
        &self,
        record: &ReleaseRecord,
        track: &ReleaseTrack,
    ) -> String {
        let planning = Planning::of(self.reader.state, self.project());
        let found = match self.items_of(&planning, record, track).await {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project = %self.project().id,
                    release = %record.id,
                    "A release is cut without its planned items"
                );
                return String::new();
            }
        };
        let items = found
            .items
            .data
            .iter()
            .filter(|item| {
                !item
                    .shipped_in
                    .iter()
                    .any(|shipment| shipment.track_id == track.id)
            })
            .map(planned_item_input)
            .collect::<Vec<_>>();
        if items.is_empty() {
            return String::new();
        }
        Value::Array(items).to_string()
    }
}

/// What the release workflow is told about an item: enough to say in a brief
/// what it is, and to find its commits.
fn planned_item_input(item: &PlannedItemDetail) -> Value {
    let pull_requests = item
        .runs
        .iter()
        .filter_map(|run| run.pull_request.as_ref())
        .map(|pull| pull.number)
        .collect::<BTreeSet<_>>();
    let mut value = json!({
        "key": item.key,
        "title": item.title,
        "pull_requests": pull_requests,
    });
    for (field, text) in [("slug", &item.slug), ("url", &item.url)] {
        if let Some(text) = text {
            value[field] = json!(text);
        }
    }
    value
}
