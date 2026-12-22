use chrono::{DateTime, TimeZone as _, Utc};
use fabro_types::RunId;

use super::{
    MeasuredChange, MeasuredChanges, MeasuredPlan, MeasuredRelease, MeasuredRun, MetricGap,
    MetricGapCount, MetricsScope, median, release_metrics,
};
use crate::{ReleaseReference, ReleaseTrackId};

const DAY: u64 = 86_400;

fn day(month: u32, day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, 12, 0, 0).unwrap()
}

fn run(at: DateTime<Utc>, cost: Option<u64>, answers: u32) -> MeasuredRun {
    MeasuredRun {
        id: RunId::new(),
        created_at: at,
        cost_usd_micros: cost,
        answers,
    }
}

fn change(first_run: Option<MeasuredRun>, planned: bool) -> MeasuredChange {
    MeasuredChange { first_run, planned }
}

fn release(version: &str, recorded: bool, released_at: Option<DateTime<Utc>>) -> MeasuredRelease {
    let tag = format!("v{version}");
    MeasuredRelease {
        reference: ReleaseReference {
            id: tag.clone(),
            track_id: "production".parse().unwrap(),
            version: version.to_string(),
            tag,
        },
        recorded,
        released_at,
        deployed_at: None,
        changes: MeasuredChanges::Known {
            list:      Vec::new(),
            truncated: false,
        },
        plan: if recorded {
            MeasuredPlan::Planned
        } else {
            MeasuredPlan::NothingPlanned
        },
        release_runs: Vec::new(),
        rollbacks: 0,
    }
}

fn known(list: Vec<MeasuredChange>) -> MeasuredChanges {
    MeasuredChanges::Known {
        list,
        truncated: false,
    }
}

fn gaps(list: &[(MetricGap, u32)]) -> Vec<MetricGapCount> {
    list.iter()
        .map(|(reason, releases)| MetricGapCount {
            reason:   *reason,
            releases: *releases,
        })
        .collect()
}

/// A quarter with every kind of release in it.
fn history() -> Vec<MeasuredRelease> {
    // Cut once, planned in part, deployed the next day.
    let mut first = release("1.0.0", true, Some(day(10, 10)));
    first.changes = known(vec![
        change(Some(run(day(10, 7), Some(1000), 0)), true),
        change(Some(run(day(10, 9), Some(2000), 0)), false),
        change(None, false),
    ]);
    first.release_runs = vec![run(day(10, 10), Some(100), 1)];
    first.deployed_at = Some(day(10, 11));

    // Cut twice, rolled back, nothing planned, one release run unpriced.
    let mut second = release("1.1.0", true, Some(day(10, 20)));
    second.changes = known(vec![change(Some(run(day(10, 15), Some(500), 0)), false)]);
    second.plan = MeasuredPlan::NothingPlanned;
    second.release_runs = vec![run(day(10, 18), Some(50), 0), run(day(10, 19), None, 2)];
    second.rollbacks = 1;

    // Made outside Fabro.
    let mut outside = release("1.2.0", false, Some(day(11, 1)));
    outside.changes = known(vec![
        change(Some(run(day(10, 31), Some(300), 0)), false),
        change(None, false),
    ]);

    // Its change list was cut.
    let mut truncated = release("1.3.0", true, Some(day(11, 10)));
    truncated.changes = MeasuredChanges::Known {
        list:      vec![change(Some(run(day(11, 9), Some(10), 0)), true)],
        truncated: true,
    };
    truncated.release_runs = vec![run(day(11, 10), Some(10), 0)];

    // Its changes were never worked out.
    let mut unknown = release("1.4.0", true, Some(day(11, 20)));
    unknown.changes = MeasuredChanges::Unknown;
    unknown.release_runs = vec![run(day(11, 20), Some(10), 0)];

    // Outside the period, and with no date at all.
    let earlier = release("0.9.0", false, Some(day(9, 1)));
    let undated = release("0.9.1", false, None);
    vec![unknown, earlier, first, outside, undated, second, truncated]
}

fn scope(releases: &[MeasuredRelease], deploys: bool) -> MetricsScope<'_> {
    MetricsScope {
        track_id: "production".parse::<ReleaseTrackId>().unwrap(),
        deploys,
        from: Some(day(10, 1)),
        to: day(12, 31),
        releases,
    }
}

#[test]
fn a_period_counts_the_releases_published_in_it() {
    let history = history();
    let metrics = release_metrics(&scope(&history, false));
    assert_eq!(metrics.releases, 5);
    assert_eq!(metrics.undated, 1);
    let versions = metrics
        .series
        .iter()
        .map(|point| point.release.version.as_str())
        .collect::<Vec<_>>();
    assert_eq!(versions, ["1.0.0", "1.1.0", "1.2.0", "1.3.0", "1.4.0"]);
    assert!(metrics.deploy_lead_time.is_none());
}

#[test]
fn lead_time_is_the_median_over_changes_a_run_made() {
    let history = history();
    let lead = release_metrics(&scope(&history, false)).lead_time;
    // 3 and 1 days in 1.0.0, 5 in 1.1.0, 1 in 1.2.0 made outside Fabro.
    assert_eq!(lead.covered, 3);
    assert_eq!(lead.changes, 4);
    assert_eq!(lead.changes_without_run, 2);
    assert_eq!(lead.median_seconds, Some(2 * DAY));
    assert_eq!(
        lead.left_out,
        gaps(&[
            (MetricGap::ChangesUnknown, 1),
            (MetricGap::ChangesTruncated, 1)
        ])
    );
}

#[test]
fn lead_time_to_deployment_needs_a_deployment() {
    let history = history();
    let lead = release_metrics(&scope(&history, true))
        .deploy_lead_time
        .unwrap();
    assert_eq!(lead.covered, 1);
    assert_eq!(lead.changes, 2);
    assert_eq!(lead.median_seconds, Some(3 * DAY));
    assert_eq!(lead.left_out, gaps(&[(MetricGap::NotDeployed, 4)]));
}

#[test]
fn unplanned_share_counts_changes_of_planned_releases() {
    let history = history();
    let unplanned = release_metrics(&scope(&history, false)).unplanned;
    assert_eq!(
        (unplanned.covered, unplanned.count, unplanned.of),
        (1, 2, 3)
    );
    assert_eq!(
        unplanned.left_out,
        gaps(&[
            (MetricGap::NotRecorded, 1),
            (MetricGap::ChangesUnknown, 1),
            (MetricGap::ChangesTruncated, 1),
            (MetricGap::NothingPlanned, 1),
        ])
    );
}

#[test]
fn rework_is_a_second_cut_or_a_rollback() {
    let history = history();
    let metrics = release_metrics(&scope(&history, false));
    let recut = metrics.recut;
    assert_eq!((recut.covered, recut.count, recut.of), (4, 1, 4));
    assert_eq!(recut.left_out, gaps(&[(MetricGap::NotRecorded, 1)]));
    let rolled_back = metrics.rolled_back;
    assert_eq!(
        (rolled_back.covered, rolled_back.count, rolled_back.of),
        (5, 1, 5)
    );
    assert!(rolled_back.left_out.is_empty());
}

#[test]
fn gate_answers_are_summed_over_every_cut() {
    let history = history();
    let answers = release_metrics(&scope(&history, false)).gate_answers;
    assert_eq!((answers.covered, answers.total), (4, 3));
    assert_eq!(answers.left_out, gaps(&[(MetricGap::NotRecorded, 1)]));
}

#[test]
fn cost_is_the_changes_runs_and_the_release_runs() {
    let history = history();
    let metrics = release_metrics(&scope(&history, false));
    let cost = metrics.cost;
    // 1000 + 2000 + 100; 500 + 50 and one unpriced; 300 outside Fabro.
    assert_eq!(cost.covered, 3);
    assert_eq!(cost.total_usd_micros, 3950);
    assert_eq!(cost.median_usd_micros, Some(550));
    assert_eq!(cost.unpriced_runs, 1);
    assert_eq!(
        cost.left_out,
        gaps(&[
            (MetricGap::ChangesUnknown, 1),
            (MetricGap::ChangesTruncated, 1)
        ])
    );
    let second = &metrics.series[1];
    assert_eq!(second.cost_usd_micros, Some(550));
    assert_eq!(second.unpriced_runs, 1);
}

#[test]
fn each_release_has_its_own_figures() {
    let history = history();
    let series = release_metrics(&scope(&history, true)).series;
    let first = &series[0];
    assert_eq!(first.changes, Some(3));
    assert_eq!(first.changes_with_run, Some(2));
    assert_eq!(first.lead_time_seconds, Some(2 * DAY));
    assert_eq!(first.deploy_lead_time_seconds, Some(3 * DAY));
    assert_eq!(first.unplanned, Some(2));
    assert_eq!(first.cuts, Some(1));
    assert_eq!(first.gate_answers, Some(1));
    assert_eq!(first.cost_usd_micros, Some(3100));

    let outside = &series[2];
    assert!(!outside.recorded);
    assert_eq!(outside.cuts, None);
    assert_eq!(outside.gate_answers, None);
    assert_eq!(outside.unplanned, None);
    assert_eq!(outside.lead_time_seconds, Some(DAY));

    let truncated = &series[3];
    assert!(truncated.truncated);
    assert_eq!(truncated.changes, Some(1));
    assert_eq!(truncated.lead_time_seconds, None);
    assert_eq!(truncated.cost_usd_micros, None);

    let unknown = &series[4];
    assert_eq!(unknown.changes, None);
    assert_eq!(unknown.cuts, Some(1));
}

#[test]
fn a_period_without_releases_has_no_figures() {
    let history = history();
    let metrics = release_metrics(&MetricsScope {
        from: Some(day(12, 1)),
        ..scope(&history, true)
    });
    assert_eq!(metrics.releases, 0);
    assert!(metrics.series.is_empty());
    assert_eq!(metrics.lead_time.covered, 0);
    assert_eq!(metrics.lead_time.median_seconds, None);
    assert_eq!(metrics.deploy_lead_time.unwrap().median_seconds, None);
    assert_eq!((metrics.unplanned.count, metrics.unplanned.of), (0, 0));
    assert_eq!(metrics.cost.median_usd_micros, None);
    assert_eq!(metrics.cost.total_usd_micros, 0);
    assert!(metrics.cost.left_out.is_empty());
}

#[test]
fn one_release_is_measured_whatever_its_date() {
    let undated = release("0.9.1", false, None);
    let metrics = release_metrics(&MetricsScope {
        from: None,
        ..scope(std::slice::from_ref(&undated), false)
    });
    assert_eq!(metrics.releases, 1);
    assert_eq!(metrics.undated, 0);
    assert_eq!(metrics.lead_time.left_out, gaps(&[(MetricGap::Undated, 1)]));
}

#[test]
fn a_run_that_began_after_the_release_did_not_start_its_change() {
    let mut late = release("2.0.0", true, Some(day(10, 10)));
    late.changes = known(vec![
        change(Some(run(day(10, 12), Some(5), 0)), true),
        change(Some(run(day(10, 9), Some(5), 0)), true),
    ]);
    late.release_runs = vec![run(day(10, 10), Some(5), 0)];
    let lead = release_metrics(&scope(std::slice::from_ref(&late), false)).lead_time;
    assert_eq!(lead.changes, 1);
    assert_eq!(lead.changes_without_run, 1);
    assert_eq!(lead.median_seconds, Some(DAY));
}

#[test]
fn a_release_whose_runs_have_no_cost_is_left_out_of_cost() {
    let mut unpriced = release("2.0.0", true, Some(day(10, 10)));
    unpriced.changes = known(vec![change(Some(run(day(10, 9), None, 0)), true)]);
    unpriced.release_runs = vec![run(day(10, 10), None, 0)];
    // A release no run made or released cost Fabro nothing.
    let mut by_hand = release("2.1.0", false, Some(day(10, 11)));
    by_hand.changes = known(vec![change(None, false)]);
    let releases = [unpriced, by_hand];
    let cost = release_metrics(&scope(&releases, false)).cost;
    assert_eq!(cost.left_out, gaps(&[(MetricGap::NoCost, 1)]));
    assert_eq!((cost.covered, cost.total_usd_micros), (1, 0));
    let lead = release_metrics(&scope(&releases, false)).lead_time;
    assert_eq!(
        lead.left_out,
        gaps(&[(MetricGap::NoRunChanges, 1)]),
        "{lead:?}"
    );
}

#[test]
fn the_median_of_an_even_number_is_between_the_middle_two() {
    assert_eq!(median(&mut []), None);
    assert_eq!(median(&mut [7]), Some(7));
    assert_eq!(median(&mut [9, 1, 4]), Some(4));
    assert_eq!(median(&mut [9, 1, 4, 2]), Some(3));
}
