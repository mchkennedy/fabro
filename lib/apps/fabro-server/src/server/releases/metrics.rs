//! Release metrics as they are served: the facts of each published release
//! gathered from what the server already stores and caches, and handed to
//! [`fabro_release::release_metrics`], which holds the definitions.
//!
//! Nothing is read from GitHub for a release. The changes are the stored
//! ones; the tags, GitHub Releases and deployments are what the board read for
//! every release request. A published release whose changes were never worked
//! out is left out of the measures that need them, and up to
//! [`MAX_WORKED_OUT`] of them are worked out after the response, so the next
//! read has them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use fabro_project::Project;
use fabro_release::{
    MAX_METRICS_DAYS, MeasuredChange, MeasuredChanges, MeasuredPlan, MeasuredRelease, MeasuredRun,
    MetricsScope, PlannedItemKey, PlannedItemQuery, Release, ReleaseId, ReleaseMetrics,
    ReleaseRecord, ReleaseReference, ReleaseTrack, StoredChanges, is_same_target, release_metrics,
};
use fabro_store::{PullRequestRun, TaggedRun};

use super::planning::{self, Planning};
use super::{Board, run_store_error};
use crate::server::{ApiError, AppState, StatusCode};

/// The most releases whose changes one request has worked out afterwards.
const MAX_WORKED_OUT: usize = 10;

/// What is asked for: a track over the last `days`, or one release.
pub(in crate::server) enum MetricsRequest<'r> {
    Period { track: Option<&'r str>, days: u32 },
    Release(&'r str),
}

/// The metrics, and the tags of the releases in them whose changes are not
/// known yet, newest first.
pub(in crate::server) struct Measured {
    pub(in crate::server) metrics: ReleaseMetrics,
    pub(in crate::server) unknown: Vec<String>,
}

pub(in crate::server) fn check_period(days: u32) -> Result<(), ApiError> {
    if (1..=MAX_METRICS_DAYS).contains(&days) {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::BAD_REQUEST,
        format!("days must be between 1 and {MAX_METRICS_DAYS}"),
        "invalid_period",
    ))
}

impl Board<'_> {
    /// The metrics `request` asks for, at `self.now`.
    pub(in crate::server) async fn metrics(
        &self,
        request: &MetricsRequest<'_>,
    ) -> Result<Measured, ApiError> {
        let (track, releases, from) = match request {
            MetricsRequest::Period { track, days } => {
                let track = self.track(*track)?;
                // Oldest first, so releases of the same date keep their order.
                let releases = self
                    .releases(Some(track))?
                    .into_iter()
                    .rev()
                    .filter(|release| release.status.is_published())
                    .collect::<Vec<_>>();
                let from = self.now - Duration::days(i64::from(*days));
                (track, releases, Some(from))
            }
            MetricsRequest::Release(reference) => {
                let release = self.served(reference)?;
                let track = self.track(Some(release.track_id.as_str()))?;
                (track, vec![release], None)
            }
        };
        let measured = self.measure(track, &releases).await?;
        let metrics = release_metrics(&MetricsScope {
            track_id: track.id.clone(),
            deploys: track.deploy_target.is_some(),
            from,
            to: self.now,
            releases: &measured,
        });
        let mut unknown = metrics
            .series
            .iter()
            .filter(|point| point.changes.is_none())
            .filter_map(|point| {
                let release = releases
                    .iter()
                    .find(|release| release.tag == point.release.tag)?;
                release
                    .status
                    .is_published()
                    .then(|| (point.released_at, point.release.tag.clone()))
            })
            .collect::<Vec<_>>();
        unknown.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(Measured {
            metrics,
            unknown: unknown.into_iter().map(|(_, tag)| tag).collect(),
        })
    }

    /// The release `reference` names, by id or tag, without its changes.
    fn served(&self, reference: &str) -> Result<Release, ApiError> {
        if let Some(record) = self.record(reference) {
            return self.recorded(record);
        }
        self.tracks
            .iter()
            .find_map(|track| {
                let tag = self
                    .tags_of(track)
                    .into_iter()
                    .find(|tag| tag.tag == reference)?;
                Some(self.unrecorded(track, &tag))
            })
            .ok_or_else(|| super::release_not_found(reference))
    }

    /// The facts of each of `releases`, gathered in a fixed number of queries.
    async fn measure(
        &self,
        track: &ReleaseTrack,
        releases: &[Release],
    ) -> Result<Vec<MeasuredRelease>, ApiError> {
        let state = self.reader.state;
        let project = self.project();
        let stored = state.release_store().all_changes(&project.id).await?;
        let changes = releases
            .iter()
            .map(|release| (release.tag.as_str(), self.stored_changes(release, &stored)))
            .collect::<HashMap<_, _>>();

        let numbers = changes
            .values()
            .flatten()
            .flat_map(|stored| {
                stored
                    .changes
                    .iter()
                    .filter_map(|change| change.pull_request)
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let super::GitHubReader { owner, repo, .. } = &self.reader.github;
        let change_runs = state
            .stores
            .run_summaries
            .runs_by_pull_request(owner, repo, &numbers)
            .await
            .map_err(|err| run_store_error(&err))?;

        let records = releases
            .iter()
            .filter(|release| release.recorded)
            .filter_map(|release| self.record(&release.id))
            .collect::<Vec<_>>();
        let release_runs = self.release_runs(&records).await?;
        let run_ids = change_runs
            .values()
            .map(|run| run.id)
            .chain(release_runs.values().flatten().map(|run| run.id))
            .collect::<Vec<_>>();
        let answers = state
            .stores
            .run_summaries
            .answer_counts(&run_ids)
            .await
            .map_err(|err| run_store_error(&err))?;
        let planned = self.planned_pull_requests(&records).await;

        let measured_run = |run: &TaggedRun| MeasuredRun {
            id:              run.id,
            created_at:      run.created_at,
            cost_usd_micros: run.cost_usd_micros,
            answers:         answers.get(&run.id).copied().unwrap_or(0),
        };
        let change_run = |run: &PullRequestRun| MeasuredRun {
            id:              run.id,
            created_at:      run.created_at,
            cost_usd_micros: run.cost_usd_micros,
            answers:         answers.get(&run.id).copied().unwrap_or(0),
        };
        Ok(releases
            .iter()
            .map(|release| {
                let record = release.recorded.then(|| self.record(&release.id)).flatten();
                let plan = match (&planned, record) {
                    (Err(()), _) => Err(MeasuredPlan::Unavailable),
                    (Ok(planned), Some(record)) => {
                        planned.get(&record.id).ok_or(MeasuredPlan::NothingPlanned)
                    }
                    (Ok(_), None) => Err(MeasuredPlan::NothingPlanned),
                };
                let changes = match changes.get(release.tag.as_str()).copied().flatten() {
                    None => MeasuredChanges::Unknown,
                    Some(stored) => MeasuredChanges::Known {
                        list:      stored
                            .changes
                            .iter()
                            .map(|change| {
                                let number = change.pull_request;
                                MeasuredChange {
                                    first_run: number
                                        .and_then(|number| change_runs.get(&number))
                                        .map(change_run),
                                    planned:   number.is_some_and(|number| {
                                        plan.is_ok_and(|pulls| pulls.contains(&number))
                                    }),
                                }
                            })
                            .collect(),
                        truncated: stored.truncated,
                    },
                };
                MeasuredRelease {
                    reference: ReleaseReference {
                        id:       release.id.clone(),
                        track_id: release.track_id.clone(),
                        version:  release.version.clone(),
                        tag:      release.tag.clone(),
                    },
                    recorded: release.recorded,
                    released_at: self.released_at(release, record),
                    deployed_at: self.first_deployed(track, &release.tag),
                    changes,
                    plan: plan.map_or_else(|plan| plan, |_| MeasuredPlan::Planned),
                    release_runs: record
                        .and_then(|record| release_runs.get(&record.id))
                        .map(|runs| runs.iter().map(measured_run).collect())
                        .unwrap_or_default(),
                    rollbacks: u32::try_from(
                        self.rollbacks
                            .iter()
                            .filter(|rollback| rollback.from_tag == release.tag)
                            .count(),
                    )
                    .unwrap_or(u32::MAX),
                }
            })
            .collect())
    }

    /// The stored changes of a published release, while the tags are still
    /// where they were when they were worked out.
    fn stored_changes<'s>(
        &self,
        release: &Release,
        stored: &'s HashMap<String, StoredChanges>,
    ) -> Option<&'s StoredChanges> {
        let head = release.publication.as_ref()?.commit.as_str();
        let base = match &release.base_tag {
            Some(tag) => Some(self.facts.commit(tag)?),
            None => None,
        };
        stored
            .get(&release.tag)
            .filter(|stored| stored.head_sha == head && stored.base_sha.as_deref() == base)
    }

    /// When a release was published: its GitHub Release's date, else the end
    /// of the run that cut it.
    fn released_at(
        &self,
        release: &Release,
        record: Option<&ReleaseRecord>,
    ) -> Option<DateTime<Utc>> {
        release
            .publication
            .as_ref()
            .and_then(|publication| publication.published_at)
            .or_else(|| self.run_of(record?)?.timestamps.completed_at)
    }

    /// The first time the release ran on the track's deploy target.
    fn first_deployed(&self, track: &ReleaseTrack, tag: &str) -> Option<DateTime<Utc>> {
        let target = track.deploy_target.as_deref()?;
        self.deployment_history(tag)
            .data
            .into_iter()
            .filter(|deployment| is_same_target(&deployment.target, target))
            .filter_map(|deployment| deployment.deployed_at)
            .min()
    }

    /// Every run that cut each of `records`: the ones created with its tag,
    /// retries and cuts that were tried again included, and the one its
    /// record names.
    async fn release_runs(
        &self,
        records: &[&ReleaseRecord],
    ) -> Result<HashMap<ReleaseId, Vec<TaggedRun>>, ApiError> {
        let tags = records
            .iter()
            .filter_map(|record| self.tag_of(record).ok().map(|tag| (record.id.clone(), tag)))
            .collect::<Vec<_>>();
        let wanted = tags.iter().map(|(_, tag)| tag.as_str()).collect::<Vec<_>>();
        let mut by_tag = self
            .reader
            .state
            .stores
            .run_summaries
            .release_runs_by_tag_input(&self.project().repository, &wanted)
            .await
            .map_err(|err| run_store_error(&err))?;
        let mut runs = HashMap::new();
        for (id, tag) in tags {
            let mut of_release = by_tag.remove(&tag).unwrap_or_default();
            let record = records.iter().find(|record| record.id == id);
            if let Some(run) = record.and_then(|record| self.run_of(record)) {
                if !of_release.iter().any(|known| known.id == run.id) {
                    of_release.push(TaggedRun {
                        id:              run.id,
                        created_at:      run.timestamps.created_at,
                        cost_usd_micros: run.usage.cost.as_ref().map(|cost| cost.usd_micros),
                    });
                }
            }
            runs.insert(id, of_release);
        }
        Ok(runs)
    }

    /// The pull requests of the runs of the items planned into each of
    /// `records`: those planned into it (or, for a prerelease, into the
    /// release it leads to) and those moved out of it once it was published,
    /// as the reconciliation counts them. A release nothing was planned into
    /// is not in the map. `Err` when the planning provider cannot be asked.
    async fn planned_pull_requests(
        &self,
        records: &[&ReleaseRecord],
    ) -> Result<HashMap<ReleaseId, HashSet<u64>>, ()> {
        if records.is_empty() {
            return Ok(HashMap::new());
        }
        let state = self.reader.state;
        let project = self.project();
        let planning = Planning::of(state, project);
        let gathered = async {
            let items = planning
                .list(&PlannedItemQuery::All)
                .await
                .map_err(ApiError::from)?;
            let moved = state
                .release_store()
                .moved_items(&project.id, planning.id)
                .await?;
            let pulls = planning::pull_requests_of_items(state, project, &planning, &items).await?;
            Ok::<_, ApiError>((items, moved, pulls))
        };
        let (items, moved, pulls) = gathered.await.map_err(|err| {
            tracing::warn!(
                error = %err,
                project = %project.id,
                "Release metrics are worked out without the planned items"
            );
        })?;
        let mut planned = HashMap::new();
        for record in records {
            let Ok(track) = self.track_of(record) else {
                continue;
            };
            let releases = self.planned_releases(record, track);
            let keys = items
                .iter()
                .filter(|item| {
                    item.release
                        .as_ref()
                        .is_some_and(|id| releases.contains(id))
                })
                .map(|item| &item.key)
                .chain(
                    moved
                        .iter()
                        .filter(|(release, _)| *release == record.id)
                        .map(|(_, key)| key),
                )
                .collect::<HashSet<&PlannedItemKey>>();
            let of_release = keys
                .iter()
                .filter_map(|key| pulls.get(*key))
                .flatten()
                .copied()
                .collect::<HashSet<_>>();
            // An item with no pull request yet still makes the release planned.
            if !keys.is_empty() {
                planned.insert(record.id.clone(), of_release);
            }
        }
        Ok(planned)
    }
}

/// Work out the changes of up to [`MAX_WORKED_OUT`] of `tags` after the
/// response, one project at a time, so the next read of the metrics has
/// them.
pub(in crate::server) fn work_out_later(
    state: &Arc<AppState>,
    project: &Project,
    tags: Vec<String>,
) {
    if tags.is_empty() || !state.releases.start_working_out(&project.id) {
        return;
    }
    let state = Arc::clone(state);
    let project = project.clone();
    tokio::spawn(async move {
        let done = async {
            let board = Board::load(&state, &project, false).await?;
            for tag in tags.iter().take(MAX_WORKED_OUT) {
                let Ok(release) = board.served(tag) else {
                    continue;
                };
                board.changes_of(&release, true).await?;
            }
            Ok::<_, ApiError>(())
        };
        if let Err(err) = done.await {
            tracing::warn!(
                error = %err,
                project = %project.id,
                "Working out the changes of releases for their metrics failed"
            );
        }
        state.releases.stop_working_out(&project.id);
    });
}
