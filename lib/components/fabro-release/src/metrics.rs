//! Release metrics: how often a track releases, how long a change takes to
//! reach a release, how much of a release was planned, how often releases are
//! done again, how many times a person answered, and what releases cost.
//!
//! Everything here is worked out from facts the caller gathered
//! ([`MeasuredRelease`]), so the definitions can be read and tested in one
//! place. A release a measure cannot be worked out for is left out of that
//! measure and counted with the reason ([`MetricGap`]); it never counts as
//! zero.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use fabro_types::RunId;
use serde::{Deserialize, Serialize};

use crate::{ReleaseReference, ReleaseTrackId};

/// The longest period metrics can be asked for, in days.
pub const MAX_METRICS_DAYS: u32 = 3650;

// -- What a release's figures are worked out from ---------------------------

/// A published release of the track, with what is known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredRelease {
    pub reference:    ReleaseReference,
    /// Whether Fabro has a record of it. One made outside Fabro has changes
    /// and maybe a date, and no run, no plan and no cost of its own.
    pub recorded:     bool,
    /// When it was published: its GitHub Release's date, else the end of the
    /// run that cut it. `None` when neither is known.
    pub released_at:  Option<DateTime<Utc>>,
    /// The first time it was seen running on the track's deploy target.
    pub deployed_at:  Option<DateTime<Utc>>,
    pub changes:      MeasuredChanges,
    pub plan:         MeasuredPlan,
    /// The runs that cut it, retries and cuts that were tried again
    /// included, oldest first.
    pub release_runs: Vec<MeasuredRun>,
    /// How many rollbacks of it were started.
    pub rollbacks:    u32,
}

/// What a release contains, as far as it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeasuredChanges {
    /// Never worked out from Git.
    Unknown,
    Known {
        list:      Vec<MeasuredChange>,
        /// The list was cut at its limit, so the oldest changes are missing.
        truncated: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredChange {
    /// The first Fabro run on the change's pull request. `None` for a
    /// change no run made: a person's commit, a bot's pull request.
    pub first_run: Option<MeasuredRun>,
    /// Whether it belongs to an item that was planned into the release.
    pub planned:   bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredRun {
    pub id:              RunId,
    pub created_at:      DateTime<Utc>,
    pub cost_usd_micros: Option<u64>,
    /// How many questions a person answered in it.
    pub answers:         u32,
}

/// What was planned into a recorded release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredPlan {
    Planned,
    NothingPlanned,
    /// The planning provider could not be asked.
    Unavailable,
}

// -- What is served ---------------------------------------------------------

/// Why a release is left out of a measure.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum MetricGap {
    /// No date is known for when it was published.
    Undated,
    /// Made outside Fabro: no run, no plan.
    NotRecorded,
    /// The runs that cut it were deleted.
    RunMissing,
    /// Its changes have not been worked out from Git yet.
    ChangesUnknown,
    /// Its change list was cut at the limit, so its oldest changes, the ones
    /// that waited longest, are missing.
    ChangesTruncated,
    /// None of its changes came from a Fabro run.
    NoRunChanges,
    /// It was not seen running on the track's deploy target.
    NotDeployed,
    /// Nothing was planned into it.
    NothingPlanned,
    /// The planning provider could not be asked.
    PlanUnavailable,
    /// It has runs and none of them has a known cost.
    NoCost,
}

/// How many releases were left out of a measure for one reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricGapCount {
    pub reason:   MetricGap,
    pub releases: u32,
}

/// The time from a change's first run to its release, or to its deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeadTimeMeasure {
    /// The releases it covers.
    pub covered:             u32,
    pub left_out:            Vec<MetricGapCount>,
    /// The changes measured, in the releases it covers.
    pub changes:             u32,
    /// The changes of those releases that no run made, which have no start.
    pub changes_without_run: u32,
    /// Half of the changes took this long or less.
    pub median_seconds:      Option<u64>,
}

/// A share: `count` of `of`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareMeasure {
    pub covered:  u32,
    pub left_out: Vec<MetricGapCount>,
    pub count:    u32,
    pub of:       u32,
}

/// A total over the releases it covers; its mean is `total / covered`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TallyMeasure {
    pub covered:  u32,
    pub left_out: Vec<MetricGapCount>,
    pub total:    u32,
}

/// What the runs in releases cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostMeasure {
    pub covered:           u32,
    pub left_out:          Vec<MetricGapCount>,
    /// Half of the releases cost this much or less.
    pub median_usd_micros: Option<u64>,
    pub total_usd_micros:  u64,
    /// Runs in the covered releases whose cost is not known, and so not in
    /// the figures.
    pub unpriced_runs:     u32,
}

/// One release's own figures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseMetricsPoint {
    pub release:                  ReleaseReference,
    pub recorded:                 bool,
    pub released_at:              Option<DateTime<Utc>>,
    /// `None` when its changes are not known.
    pub changes:                  Option<u32>,
    pub truncated:                bool,
    /// Its changes that a run made.
    pub changes_with_run:         Option<u32>,
    /// The median of its changes' lead times to the release.
    pub lead_time_seconds:        Option<u64>,
    /// The median of its changes' lead times to the deployment.
    pub deploy_lead_time_seconds: Option<u64>,
    /// Its changes that no planned item had.
    pub unplanned:                Option<u32>,
    /// The runs that cut it. More than one is a release cut again.
    pub cuts:                     Option<u32>,
    pub rollbacks:                u32,
    pub gate_answers:             Option<u32>,
    pub cost_usd_micros:          Option<u64>,
    pub unpriced_runs:            u32,
}

/// A track's release metrics over a period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseMetrics {
    pub track_id:         ReleaseTrackId,
    /// The start of the period; `None` for one release's own figures.
    pub from:             Option<DateTime<Utc>>,
    pub to:               DateTime<Utc>,
    /// The releases published in the period.
    pub releases:         u32,
    /// Published releases of the track with no known date, in no period.
    pub undated:          u32,
    pub lead_time:        LeadTimeMeasure,
    /// `None` when the track has no deploy target.
    pub deploy_lead_time: Option<LeadTimeMeasure>,
    pub unplanned:        ShareMeasure,
    /// Releases cut more than once.
    pub recut:            ShareMeasure,
    /// Releases a rollback was started for.
    pub rolled_back:      ShareMeasure,
    pub gate_answers:     TallyMeasure,
    pub cost:             CostMeasure,
    /// The releases of the period, oldest first.
    pub series:           Vec<ReleaseMetricsPoint>,
}

// -- Working them out -------------------------------------------------------

/// The period and the releases to work metrics out over.
#[derive(Debug, Clone)]
pub struct MetricsScope<'a> {
    pub track_id: ReleaseTrackId,
    /// Whether the track has a deploy target.
    pub deploys:  bool,
    /// `None` takes every release given, dated or not.
    pub from:     Option<DateTime<Utc>>,
    pub to:       DateTime<Utc>,
    /// The track's published releases.
    pub releases: &'a [MeasuredRelease],
}

/// Work out a track's metrics. A release is in the period when it was
/// published at or after `from` and before `to`.
#[must_use]
pub fn release_metrics(scope: &MetricsScope<'_>) -> ReleaseMetrics {
    let mut undated = 0;
    let mut chosen = Vec::new();
    for release in scope.releases {
        match (scope.from, release.released_at) {
            (None, _) => chosen.push(release),
            (Some(_), None) => undated += 1,
            (Some(from), Some(at)) if at >= from && at < scope.to => chosen.push(release),
            (Some(_), Some(_)) => {}
        }
    }
    chosen.sort_by_key(|release| release.released_at);

    let mut lead = LeadTimes::default();
    let mut deploy_lead = LeadTimes::default();
    let mut unplanned = Share::default();
    let mut recut = Share::default();
    let mut rolled_back = Share::default();
    let mut answers = Tally::default();
    let mut cost = Costs::default();
    let mut series = Vec::new();
    for release in &chosen {
        let figures = Figures::of(release);
        lead.add(figures.lead_times(release.released_at));
        if scope.deploys {
            deploy_lead.add(match release.deployed_at {
                Some(at) => figures.lead_times(Some(at)),
                None => Err(MetricGap::NotDeployed),
            });
        }
        unplanned.add(figures.unplanned(release));
        recut.add(Figures::cuts(release).map(|cuts| (u32::from(cuts > 1), 1)));
        rolled_back.add(Ok((u32::from(release.rollbacks > 0), 1)));
        answers.add(Figures::answers(release));
        cost.add(&figures);
        series.push(figures.point(release, scope.deploys));
    }
    ReleaseMetrics {
        track_id: scope.track_id.clone(),
        from: scope.from,
        to: scope.to,
        releases: count(chosen.len()),
        undated,
        lead_time: lead.measure(),
        deploy_lead_time: scope.deploys.then(|| deploy_lead.measure()),
        unplanned: unplanned.measure(),
        recut: recut.measure(),
        rolled_back: rolled_back.measure(),
        gate_answers: answers.measure(),
        cost: cost.measure(),
        series,
    }
}

/// What one release contributes, worked out once.
struct Figures<'r> {
    /// Its changes, when they are known and whole.
    changes: Result<&'r [MeasuredChange], MetricGap>,
    cost:    Result<(u64, u32), MetricGap>,
}

impl<'r> Figures<'r> {
    fn of(release: &'r MeasuredRelease) -> Self {
        let changes = match &release.changes {
            MeasuredChanges::Unknown => Err(MetricGap::ChangesUnknown),
            MeasuredChanges::Known {
                truncated: true, ..
            } => Err(MetricGap::ChangesTruncated),
            MeasuredChanges::Known { list, .. } => Ok(list.as_slice()),
        };
        let cost = changes.and_then(|changes| {
            // A run is counted once, however many changes it made.
            let mut seen = HashSet::new();
            let runs = changes
                .iter()
                .filter_map(|change| change.first_run.as_ref())
                .chain(&release.release_runs)
                .filter(|run| seen.insert(run.id))
                .collect::<Vec<_>>();
            let priced = runs
                .iter()
                .filter_map(|run| run.cost_usd_micros)
                .collect::<Vec<_>>();
            if !runs.is_empty() && priced.is_empty() {
                return Err(MetricGap::NoCost);
            }
            Ok((priced.iter().sum(), count(runs.len() - priced.len())))
        });
        Self { changes, cost }
    }

    /// The lead time of each change a run made, to `until`, and how many
    /// changes have none. A run that began after `until` did not start the
    /// change, so the change counts as one without a run.
    fn lead_times(&self, until: Option<DateTime<Utc>>) -> Result<(Vec<u64>, u32), MetricGap> {
        // A release without a date is in a period only for its own figures.
        let until = until.ok_or(MetricGap::Undated)?;
        let changes = self.changes?;
        let times = changes
            .iter()
            .filter_map(|change| {
                let started = change.first_run.as_ref()?.created_at;
                u64::try_from((until - started).num_seconds()).ok()
            })
            .collect::<Vec<_>>();
        if times.is_empty() {
            return Err(MetricGap::NoRunChanges);
        }
        let without = count(changes.len() - times.len());
        Ok((times, without))
    }

    fn unplanned(&self, release: &MeasuredRelease) -> Result<(u32, u32), MetricGap> {
        if !release.recorded {
            return Err(MetricGap::NotRecorded);
        }
        let changes = self.changes?;
        match release.plan {
            MeasuredPlan::Planned => Ok((
                count(changes.iter().filter(|change| !change.planned).count()),
                count(changes.len()),
            )),
            MeasuredPlan::NothingPlanned => Err(MetricGap::NothingPlanned),
            MeasuredPlan::Unavailable => Err(MetricGap::PlanUnavailable),
        }
    }

    fn cuts(release: &MeasuredRelease) -> Result<u32, MetricGap> {
        if !release.recorded {
            return Err(MetricGap::NotRecorded);
        }
        match release.release_runs.len() {
            0 => Err(MetricGap::RunMissing),
            cuts => Ok(count(cuts)),
        }
    }

    fn answers(release: &MeasuredRelease) -> Result<u32, MetricGap> {
        Self::cuts(release)?;
        Ok(release.release_runs.iter().map(|run| run.answers).sum())
    }

    fn point(&self, release: &MeasuredRelease, deploys: bool) -> ReleaseMetricsPoint {
        let known = match &release.changes {
            MeasuredChanges::Unknown => None,
            MeasuredChanges::Known { list, truncated } => Some((list, *truncated)),
        };
        let median_of = |times: Result<(Vec<u64>, u32), MetricGap>| {
            times.ok().and_then(|(mut times, _)| median(&mut times))
        };
        let deploy_lead_time_seconds = release
            .deployed_at
            .filter(|_| deploys)
            .and_then(|at| median_of(self.lead_times(Some(at))));
        ReleaseMetricsPoint {
            release: release.reference.clone(),
            recorded: release.recorded,
            released_at: release.released_at,
            changes: known.map(|(list, _)| count(list.len())),
            truncated: known.is_some_and(|(_, truncated)| truncated),
            changes_with_run: known.map(|(list, _)| {
                count(
                    list.iter()
                        .filter(|change| change.first_run.is_some())
                        .count(),
                )
            }),
            lead_time_seconds: median_of(self.lead_times(release.released_at)),
            deploy_lead_time_seconds,
            unplanned: self.unplanned(release).ok().map(|(count, _)| count),
            cuts: Self::cuts(release).ok(),
            rollbacks: release.rollbacks,
            gate_answers: Self::answers(release).ok(),
            cost_usd_micros: self.cost.ok().map(|(total, _)| total),
            unpriced_runs: self.cost.map_or(0, |(_, unpriced)| unpriced),
        }
    }
}

/// The reasons releases were left out, in a fixed order.
#[derive(Default)]
struct Gaps(std::collections::BTreeMap<MetricGap, u32>);

impl Gaps {
    fn add(&mut self, gap: MetricGap) {
        *self.0.entry(gap).or_default() += 1;
    }

    fn list(self) -> Vec<MetricGapCount> {
        self.0
            .into_iter()
            .map(|(reason, releases)| MetricGapCount { reason, releases })
            .collect()
    }
}

#[derive(Default)]
struct LeadTimes {
    covered: u32,
    gaps:    Gaps,
    times:   Vec<u64>,
    without: u32,
}

impl LeadTimes {
    fn add(&mut self, times: Result<(Vec<u64>, u32), MetricGap>) {
        match times {
            Ok((times, without)) => {
                self.covered += 1;
                self.times.extend(times);
                self.without += without;
            }
            Err(gap) => self.gaps.add(gap),
        }
    }

    fn measure(mut self) -> LeadTimeMeasure {
        LeadTimeMeasure {
            covered:             self.covered,
            left_out:            self.gaps.list(),
            changes:             count(self.times.len()),
            changes_without_run: self.without,
            median_seconds:      median(&mut self.times),
        }
    }
}

#[derive(Default)]
struct Share {
    covered: u32,
    gaps:    Gaps,
    count:   u32,
    of:      u32,
}

impl Share {
    fn add(&mut self, part: Result<(u32, u32), MetricGap>) {
        match part {
            Ok((count, of)) => {
                self.covered += 1;
                self.count += count;
                self.of += of;
            }
            Err(gap) => self.gaps.add(gap),
        }
    }

    fn measure(self) -> ShareMeasure {
        ShareMeasure {
            covered:  self.covered,
            left_out: self.gaps.list(),
            count:    self.count,
            of:       self.of,
        }
    }
}

#[derive(Default)]
struct Tally {
    covered: u32,
    gaps:    Gaps,
    total:   u32,
}

impl Tally {
    fn add(&mut self, part: Result<u32, MetricGap>) {
        match part {
            Ok(value) => {
                self.covered += 1;
                self.total += value;
            }
            Err(gap) => self.gaps.add(gap),
        }
    }

    fn measure(self) -> TallyMeasure {
        TallyMeasure {
            covered:  self.covered,
            left_out: self.gaps.list(),
            total:    self.total,
        }
    }
}

#[derive(Default)]
struct Costs {
    gaps:     Gaps,
    totals:   Vec<u64>,
    unpriced: u32,
}

impl Costs {
    fn add(&mut self, figures: &Figures<'_>) {
        match figures.cost {
            Ok((total, unpriced)) => {
                self.totals.push(total);
                self.unpriced += unpriced;
            }
            Err(gap) => self.gaps.add(gap),
        }
    }

    fn measure(mut self) -> CostMeasure {
        CostMeasure {
            covered:           count(self.totals.len()),
            left_out:          self.gaps.list(),
            total_usd_micros:  self.totals.iter().sum(),
            median_usd_micros: median(&mut self.totals),
            unpriced_runs:     self.unpriced,
        }
    }
}

/// The middle value; of an even number, the mean of the two in the middle,
/// rounded down.
fn median(values: &mut [u64]) -> Option<u64> {
    values.sort_unstable();
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        len if len % 2 == 1 => Some(values[middle]),
        _ => Some(values[middle - 1].midpoint(values[middle])),
    }
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
#[path = "metrics_tests.rs"]
mod tests;
