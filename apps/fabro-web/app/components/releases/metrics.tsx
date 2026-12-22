import { Link } from "react-router";
import type { Project, Release, ReleaseTrack } from "@qltysh/fabro-api-client";

import { Muted, Panel, Row } from "../settings-panel";
import { formatUsdMicros } from "../../lib/format";
import { plural } from "../../lib/plural";
import { useReleaseMetrics } from "../../lib/queries";
import {
  coverageText,
  formatLeadTime,
  formatShare,
  type MeasureView,
  releaseGapText,
  releaseMetricsPath,
  trendPoints,
} from "../../lib/release-metrics";
import { releasesPath, trackReleasesPath } from "../../lib/releases";

/** "Releases" and "Metrics" under the project's Releases tab. */
export function ReleasesViewNav({
  project,
  view,
  track,
}: {
  project: Project;
  view: "releases" | "metrics";
  /** The track shown, when it is not the default one. */
  track?: string;
}) {
  const links = [
    {
      id: "releases",
      name: "Releases",
      to: track ? trackReleasesPath(project, track) : releasesPath(project),
    },
    { id: "metrics", name: "Metrics", to: releaseMetricsPath(project, { track }) },
  ] as const;
  return (
    <nav aria-label="Releases view" className="flex gap-4 text-sm">
      {links.map((link) => (
        <Link
          key={link.id}
          to={link.to}
          aria-current={link.id === view ? "page" : undefined}
          className={
            link.id === view
              ? "font-medium text-fg"
              : "text-fg-muted transition-colors hover:text-fg-3"
          }
        >
          {link.name}
        </Link>
      ))}
    </nav>
  );
}

const SPARK_WIDTH = 120;
const SPARK_HEIGHT = 28;

/** A line through `values`, oldest first, scaled to its own range. */
export function Sparkline({ values, label }: { values: readonly number[]; label: string }) {
  const low = Math.min(...values);
  const high = Math.max(...values);
  const span = high - low || 1;
  const step = SPARK_WIDTH / Math.max(values.length - 1, 1);
  const points = values
    .map((value, index) => {
      const x = index * step;
      const y = SPARK_HEIGHT - 2 - ((value - low) / span) * (SPARK_HEIGHT - 4);
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
  const last = points.split(" ").at(-1)?.split(",") ?? ["0", "0"];
  return (
    <svg
      role="img"
      aria-label={label}
      viewBox={`-2 0 ${SPARK_WIDTH + 4} ${SPARK_HEIGHT}`}
      className="h-7 w-32 overflow-visible text-teal-500"
    >
      <polyline
        points={points}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinejoin="round"
        strokeLinecap="round"
      />
      <circle cx={last[0]} cy={last[1]} r="2" fill="currentColor" />
    </svg>
  );
}

/** One measure: its number, its sentence, its trend, and what it counts. */
export function MeasureCard({ view, releases }: { view: MeasureView; releases: number }) {
  const trend = trendPoints(view.trend);
  return (
    <section
      aria-labelledby={`measure-${view.id}`}
      className="flex flex-col gap-2 rounded-md border border-line bg-panel/40 p-4"
    >
      <div className="flex items-start justify-between gap-3">
        <h3 id={`measure-${view.id}`} className="text-xs font-medium uppercase tracking-wider text-fg-muted">
          {view.title}
        </h3>
        <span className="text-xs text-fg-muted">{coverageText(view.covered, releases)}</span>
      </div>
      <div className="flex flex-wrap items-end justify-between gap-3">
        <p className="text-2xl font-semibold text-fg tabular-nums">{view.value ?? "—"}</p>
        {trend ? (
          <Sparkline
            values={trend}
            label={`Trend over ${trend.length} releases: from ${view.formatTrend(trend[0]!)} to ${view.formatTrend(trend.at(-1)!)}`}
          />
        ) : view.covered > 0 ? (
          <span className="text-xs text-fg-muted">Too few releases for a trend</span>
        ) : null}
      </div>
      <p className="text-sm/6 text-fg-2 text-pretty">{view.sentence}</p>
      {view.leftOut ? <p className="text-xs/5 text-fg-3 text-pretty">{view.leftOut}</p> : null}
      <details className="text-xs/5 text-fg-3">
        <summary className="cursor-pointer select-none text-fg-muted hover:text-fg-3">
          How this is counted
        </summary>
        <p className="mt-1.5 text-pretty">{view.definition}</p>
      </details>
    </section>
  );
}

/**
 * A published release's own figures, where its page does not show them
 * already: how long its changes took, how much was unplanned, how often it
 * was cut and answered, and what it cost.
 */
export function ReleaseFigures({
  project,
  release,
  track,
}: {
  project: Project;
  release: Release;
  track?: ReleaseTrack;
}) {
  const metrics = useReleaseMetrics(project.id, { release: release.tag });
  const point = metrics.data?.series[0];
  if (!point) return null;
  const gaps = metrics.data?.lead_time.left_out ?? [];
  const unknown = (reason: string) => gaps.some((gap) => gap.reason === reason);
  const unplannedGap = metrics.data?.unplanned.left_out[0];
  const unplannedWhy = !point.recorded
    ? "Made outside Fabro, so it has no plan."
    : unplannedGap
      ? releaseGapText(unplannedGap.reason)
      : "Not known.";
  return (
    <Panel title="Figures">
      <Row
        title="Lead time to release"
        help="Half of its changes reached it within this time of their first run."
      >
        {point.lead_time_seconds != null ? (
          <>
            {formatLeadTime(point.lead_time_seconds)}
            <Muted>
              {" "}
              over {point.changes_with_run} of {point.changes}{" "}
              {plural(point.changes ?? 0, "change", "changes")}
            </Muted>
          </>
        ) : (
          <Muted>
            {point.changes == null
              ? "Its changes have not been worked out yet."
              : point.truncated
                ? "Its change list was cut, so its oldest changes are missing."
                : unknown("undated")
                  ? "Its date is not known."
                  : "No change in it was made by a Fabro run."}
          </Muted>
        )}
      </Row>
      {track?.deploy_target ? (
        <Row title="Lead time to deployment" help={`To the first time it ran on ${track.deploy_target}.`}>
          {point.deploy_lead_time_seconds != null ? (
            formatLeadTime(point.deploy_lead_time_seconds)
          ) : (
            <Muted>Not seen on {track.deploy_target}.</Muted>
          )}
        </Row>
      ) : null}
      <Row title="Unplanned changes" help="Changes in no item planned into it.">
        {point.unplanned != null && point.changes != null ? (
          <>
            {point.unplanned} of {point.changes}
            <Muted> ({formatShare(point.unplanned, point.changes)})</Muted>
          </>
        ) : (
          <Muted>{unplannedWhy}</Muted>
        )}
      </Row>
      {point.cuts != null ? (
        <Row title="Release runs" help="More than one is a release cut again or retried.">
          {point.cuts}
          {point.gate_answers != null ? (
            <Muted>
              {" "}
              · {point.gate_answers} {plural(point.gate_answers, "answer", "answers")} at its gates
            </Muted>
          ) : null}
        </Row>
      ) : null}
      <Row title="Cost" help="Its changes' runs and its release runs.">
        {point.cost_usd_micros != null ? (
          <>
            {formatUsdMicros(point.cost_usd_micros)}
            {point.unpriced_runs > 0 ? (
              <Muted>
                {" "}
                · {point.unpriced_runs} {plural(point.unpriced_runs, "run", "runs")} without a known
                cost
              </Muted>
            ) : null}
          </>
        ) : (
          <Muted>Not known.</Muted>
        )}
      </Row>
      <div className="px-4 py-2.5 text-xs">
        <Link
          to={releaseMetricsPath(project, { track: track?.is_default ? undefined : track?.id })}
          className="text-fg-muted hover:text-fg-3"
        >
          The track's metrics and how each is counted
        </Link>
      </div>
    </Panel>
  );
}
