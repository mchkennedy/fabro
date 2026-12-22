import type {
  LeadTimeMeasure,
  MetricGap,
  MetricGapCount,
  Project,
  ReleaseMetrics,
  ReleaseMetricsPoint,
} from "@qltysh/fabro-api-client";

import { formatUsdMicros } from "./format";
import { plural } from "./plural";

/** The periods offered, in days. The first is the server's default. */
export const METRIC_PERIODS = [90, 30, 365] as const;
export type MetricPeriod = (typeof METRIC_PERIODS)[number];

/** Fewer releases than this show their numbers and no trend. */
export const MIN_TREND_RELEASES = 4;

export function releaseMetricsPath(
  project: Pick<Project, "id">,
  options: { track?: string; days?: number } = {},
): string {
  const params = new URLSearchParams();
  if (options.track) params.set("track", options.track);
  if (options.days && options.days !== METRIC_PERIODS[0]) params.set("days", String(options.days));
  const query = params.toString();
  return `/projects/${encodeURIComponent(project.id)}/release-metrics${query ? `?${query}` : ""}`;
}

/** The period in the address, or the default one. */
export function parsePeriod(value: string | null): MetricPeriod {
  const days = Number(value);
  return METRIC_PERIODS.find((period) => period === days) ?? METRIC_PERIODS[0];
}

export function periodLabel(days: number): string {
  if (days === 365) return "the last year";
  return `the last ${days} days`;
}

/** A duration in words, to the unit that matters: "3 days", "5 hours", "40 minutes". */
export function formatLeadTime(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${Math.max(minutes, 1)} ${plural(Math.max(minutes, 1), "minute", "minutes")}`;
  const hours = seconds / 3600;
  if (hours < 48) {
    const rounded = Math.round(hours);
    return `${rounded} ${plural(rounded, "hour", "hours")}`;
  }
  const days = hours / 24;
  const rounded = days < 10 ? Math.round(days * 2) / 2 : Math.round(days);
  return `${rounded} ${rounded === 1 ? "day" : "days"}`;
}

export function formatShare(count: number, of: number): string {
  if (of === 0) return "—";
  return `${Math.round((count / of) * 100)}%`;
}

/** Releases a week over a period, in words. */
export function frequencyText(releases: number, days: number): string {
  if (releases === 0) return `No releases in ${periodLabel(days)}.`;
  const perWeek = (releases / days) * 7;
  const rate =
    perWeek >= 1
      ? `about ${Math.round(perWeek * 10) / 10} a week`
      : `about one every ${Math.round(days / releases)} days`;
  return `${releases} ${plural(releases, "release", "releases")} in ${periodLabel(days)}, ${rate}.`;
}

/** Why releases were left out, as a person would say it. */
const GAP_TEXT: Record<MetricGap, [string, string]> = {
  undated: ["has no known date", "have no known date"],
  not_recorded: ["was made outside Fabro", "were made outside Fabro"],
  run_missing: ["has lost the runs that cut it", "have lost the runs that cut them"],
  changes_unknown: [
    "has changes that have not been worked out yet",
    "have changes that have not been worked out yet",
  ],
  changes_truncated: [
    "has more changes than Fabro lists, so its oldest are missing",
    "have more changes than Fabro lists, so their oldest are missing",
  ],
  no_run_changes: ["has no change that a Fabro run made", "have no change that a Fabro run made"],
  not_deployed: [
    "was not seen on the deploy target",
    "were not seen on the deploy target",
  ],
  nothing_planned: ["had nothing planned into it", "had nothing planned into them"],
  plan_unavailable: [
    "could not be compared with its plan",
    "could not be compared with their plan",
  ],
  no_cost: ["has no run with a known cost", "have no run with a known cost"],
};

export function gapText({ reason, releases }: MetricGapCount): string {
  const [one, many] = GAP_TEXT[reason];
  return releases === 1 ? `1 release ${one}` : `${releases} releases ${many}`;
}

/** Why one release is left out, as a sentence about it. */
export function releaseGapText(reason: MetricGap): string {
  return `It ${GAP_TEXT[reason][0]}.`;
}

/** What a measure left out, or nothing when it covers every release. */
export function leftOutText(gaps: readonly MetricGapCount[]): string | null {
  if (gaps.length === 0) return null;
  return `Left out: ${gaps.map(gapText).join("; ")}.`;
}

export function coverageText(covered: number, releases: number): string {
  if (releases === 0) return "No releases";
  if (covered === releases) {
    if (releases === 1) return "Based on 1 release";
    if (releases === 2) return "Based on both releases";
    return `Based on all ${releases} releases`;
  }
  return `Based on ${covered} of ${releases} releases`;
}

/** One measure, as the page shows it. */
export interface MeasureView {
  id: string;
  title: string;
  /** The number, or null when nothing could be counted. */
  value: string | null;
  /** The number in a sentence. */
  sentence: string;
  /** What is counted, from when to when, and what is not. */
  definition: string;
  covered: number;
  leftOut: string | null;
  /** The per-release values for the trend, oldest first; null where unknown. */
  trend: (number | null)[];
  formatTrend: (value: number) => string;
}

function leadTimeView(
  id: string,
  title: string,
  measure: LeadTimeMeasure,
  series: (number | null)[],
  until: string,
  definition: string,
): MeasureView {
  const median = measure.median_seconds;
  const without =
    measure.changes_without_run > 0
      ? ` ${measure.changes_without_run} ${plural(measure.changes_without_run, "change", "changes")} that no run made ${plural(measure.changes_without_run, "has", "have")} no start and ${plural(measure.changes_without_run, "is", "are")} not counted.`
      : "";
  return {
    id,
    title,
    value: median == null ? null : formatLeadTime(median),
    sentence:
      median == null
        ? "No change could be measured."
        : `Half of changes ${until} within ${formatLeadTime(median)} of their first run, over ${measure.changes} ${plural(measure.changes, "change", "changes")}.${without}`,
    definition,
    covered: measure.covered,
    leftOut: leftOutText(measure.left_out),
    trend: series,
    formatTrend: formatLeadTime,
  };
}

/** Every measure of `metrics`, in the order the page shows them. */
export function measureViews(metrics: ReleaseMetrics, deployTarget?: string | null): MeasureView[] {
  const series = metrics.series;
  const pick = (value: (point: ReleaseMetricsPoint) => number | null) => series.map(value);
  const views: MeasureView[] = [];
  views.push(
    leadTimeView(
      "lead-time",
      "Lead time to release",
      metrics.lead_time,
      pick((point) => point.lead_time_seconds),
      "reached a release",
      "For each change a Fabro run made: from the creation of the first run on its pull request to the release's publication (its GitHub Release, else the end of the run that cut it). The median over every such change. A change no run made has no start and is not counted. A release whose changes have not been worked out, or whose list was cut at its limit, is left out, since its oldest changes would be missing.",
    ),
  );
  if (metrics.deploy_lead_time) {
    views.push(
      leadTimeView(
        "deploy-lead-time",
        "Lead time to deployment",
        metrics.deploy_lead_time,
        pick((point) => point.deploy_lead_time_seconds),
        `were running on ${deployTarget ?? "the deploy target"}`,
        "As the lead time to release, but to the first time the release was seen running on the track's deploy target, as GitHub reports it. A release that was not seen there is left out.",
      ),
    );
  }
  const unplanned = metrics.unplanned;
  views.push({
    id: "unplanned",
    title: "Unplanned changes",
    value: unplanned.covered === 0 ? null : formatShare(unplanned.count, unplanned.of),
    sentence:
      unplanned.covered === 0
        ? "No release had a plan to compare with."
        : `${unplanned.count} of ${unplanned.of} ${plural(unplanned.of, "change", "changes")} were in no item planned into their release.`,
    definition:
      "The changes of a release that belong to no item planned into it, as the release's reconciliation decides: a change is planned when its pull request is one of a planned item's runs. Only releases Fabro recorded and that had something planned into them are counted; a change no run made is unplanned.",
    covered: unplanned.covered,
    leftOut: leftOutText(unplanned.left_out),
    trend: series.map((point) =>
      point.unplanned == null || !point.changes ? null : point.unplanned / point.changes,
    ),
    formatTrend: (value) => `${Math.round(value * 100)}%`,
  });
  const recut = metrics.recut;
  views.push({
    id: "recut",
    title: "Cut more than once",
    value: recut.covered === 0 ? null : `${recut.count} of ${recut.of}`,
    sentence:
      recut.covered === 0
        ? "No release Fabro cut is in the period."
        : `${recut.count} of ${recut.of} ${plural(recut.of, "release", "releases")} needed more than one release run.`,
    definition:
      "Releases Fabro recorded with more than one release run: a run that was retried, or a release cut again after its run failed. A release made outside Fabro is left out.",
    covered: recut.covered,
    leftOut: leftOutText(recut.left_out),
    trend: pick((point) => point.cuts),
    formatTrend: (value) => `${value} ${plural(value, "run", "runs")}`,
  });
  const rolledBack = metrics.rolled_back;
  views.push({
    id: "rolled-back",
    title: "Rolled back",
    value: rolledBack.covered === 0 ? null : `${rolledBack.count} of ${rolledBack.of}`,
    sentence: `${rolledBack.count} of ${rolledBack.of} ${plural(rolledBack.of, "release", "releases")} had a rollback started.`,
    definition:
      "Releases a rollback was started for through Fabro, whatever came of it. A rollback done outside Fabro is not seen.",
    covered: rolledBack.covered,
    leftOut: leftOutText(rolledBack.left_out),
    trend: pick((point) => point.rollbacks),
    formatTrend: (value) => `${value} ${plural(value, "rollback", "rollbacks")}`,
  });
  const answers = metrics.gate_answers;
  const mean = answers.covered === 0 ? null : answers.total / answers.covered;
  views.push({
    id: "gate-answers",
    title: "Gate answers",
    value: mean == null ? null : `${Math.round(mean * 10) / 10} per release`,
    sentence:
      mean == null
        ? "No release Fabro cut is in the period."
        : `People answered ${answers.total} ${plural(answers.total, "time", "times")} in ${answers.covered} ${plural(answers.covered, "release", "releases")}.`,
    definition:
      "The answers people gave to questions in a release's runs, every cut included: an approval is one, feedback that asks for another draft is another. The mean per release. A release made outside Fabro is left out.",
    covered: answers.covered,
    leftOut: leftOutText(answers.left_out),
    trend: pick((point) => point.gate_answers),
    formatTrend: (value) => `${value} ${plural(value, "answer", "answers")}`,
  });
  const cost = metrics.cost;
  const unpriced =
    cost.unpriced_runs > 0
      ? ` ${cost.unpriced_runs} ${plural(cost.unpriced_runs, "run has", "runs have")} no known cost and ${plural(cost.unpriced_runs, "is", "are")} not included.`
      : "";
  views.push({
    id: "cost",
    title: "Cost per release",
    value: formatUsdMicros(cost.median_usd_micros),
    sentence:
      cost.median_usd_micros == null
        ? "No release's cost is known."
        : cost.covered === 1
          ? `The one release whose cost is known cost ${formatUsdMicros(cost.total_usd_micros)}.${unpriced}`
          : `Half of releases cost ${formatUsdMicros(cost.median_usd_micros)} or less; ${formatUsdMicros(cost.total_usd_micros)} in all.${unpriced}`,
    definition:
      "What the runs behind a release's changes cost, with its own release runs, each run counted once. The median per release. A release whose changes are not all known is left out, and so is one none of whose runs has a known cost.",
    covered: cost.covered,
    leftOut: leftOutText(cost.left_out),
    trend: pick((point) => point.cost_usd_micros),
    formatTrend: (value) => formatUsdMicros(value) ?? "",
  });
  return views;
}

/** The known values of a trend, oldest first, or null when there are too few. */
export function trendPoints(trend: readonly (number | null)[]): number[] | null {
  const known = trend.filter((value): value is number => value != null);
  return known.length >= MIN_TREND_RELEASES ? known : null;
}

export const RELEASE_FREQUENCY_DEFINITION =
  "The track's published releases whose publication falls in the period: the date of the GitHub Release, else the end of the run that cut it. A release with neither date is in no period.";
