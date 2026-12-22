import { Link, useSearchParams } from "react-router";
import { ChartBarIcon } from "@heroicons/react/24/outline";
import type { Project, ReleaseMetrics, ReleaseTrack } from "@qltysh/fabro-api-client";

import { ProjectHeader, ProjectPage } from "../components/projects/project-page";
import { MeasureCard, ReleasesViewNav } from "../components/releases/metrics";
import { ReleaseError } from "../components/releases/release-error";
import { EmptyState, LoadingState } from "../components/state";
import { plural } from "../lib/plural";
import { useReleaseMetrics, useReleaseTracks } from "../lib/queries";
import {
  formatLeadTime,
  frequencyText,
  measureViews,
  METRIC_PERIODS,
  MIN_TREND_RELEASES,
  parsePeriod,
  periodLabel,
  RELEASE_FREQUENCY_DEFINITION,
  releaseMetricsPath,
} from "../lib/release-metrics";
import { describeReleaseError, formatReleaseDate, releasePath } from "../lib/releases";
import { TrackSwitcher } from "./project-releases";

export const handle = { hideHeader: true, wide: true };

export function meta() {
  return [{ title: "Release metrics — Fabro" }];
}

export default function ProjectReleaseMetrics() {
  return <ProjectPage>{(project) => <TrackedMetrics project={project} />}</ProjectPage>;
}

function TrackedMetrics({ project }: { project: Project }) {
  const [params] = useSearchParams();
  const tracks = useReleaseTracks(project.id);
  const all = tracks.data?.data ?? [];
  const track =
    all.find((candidate) => candidate.id === params.get("track"))
    ?? all.find((candidate) => candidate.is_default);
  const days = parsePeriod(params.get("days"));
  const named = track && !track.is_default ? track.id : undefined;
  return (
    <div className="space-y-6">
      <ProjectHeader project={project} tab="releases" />
      <div className="flex flex-wrap items-center justify-between gap-3">
        <ReleasesViewNav project={project} view="metrics" track={named} />
        <PeriodSwitcher project={project} track={named} days={days} />
      </div>
      {all.length > 1 && track ? (
        <TrackSwitcher
          tracks={all}
          current={track}
          pathFor={(candidate) =>
            releaseMetricsPath(project, {
              track: candidate.is_default ? undefined : candidate.id,
              days,
            })
          }
        />
      ) : null}
      {tracks.data || tracks.error ? (
        <Metrics project={project} track={track} days={days} />
      ) : (
        <LoadingState label="Loading metrics…" />
      )}
    </div>
  );
}

function PeriodSwitcher({
  project,
  track,
  days,
}: {
  project: Project;
  track?: string;
  days: number;
}) {
  return (
    <nav aria-label="Period" className="flex gap-1 text-xs">
      {[...METRIC_PERIODS].sort((a, b) => a - b).map((period) => (
        <Link
          key={period}
          to={releaseMetricsPath(project, { track, days: period })}
          aria-current={period === days ? "page" : undefined}
          className={`rounded-md px-2.5 py-1 transition-colors ${
            period === days
              ? "bg-overlay-strong font-medium text-fg"
              : "text-fg-3 hover:bg-overlay hover:text-fg-2"
          }`}
        >
          {period === 365 ? "1 year" : `${period} days`}
        </Link>
      ))}
    </nav>
  );
}

function Metrics({
  project,
  track,
  days,
}: {
  project: Project;
  track?: ReleaseTrack;
  days: number;
}) {
  const metrics = useReleaseMetrics(project.id, { track: track?.id, days });
  if (metrics.error) {
    return <ReleaseError error={describeReleaseError(metrics.error, project)} />;
  }
  if (!metrics.data) return <LoadingState label="Working out metrics…" />;
  return <MetricsBody project={project} metrics={metrics.data} track={track} days={days} />;
}

export function MetricsBody({
  project,
  metrics,
  track,
  days,
}: {
  project: Project;
  metrics: ReleaseMetrics;
  track?: ReleaseTrack;
  days: number;
}) {
  const { releases, undated } = metrics;
  const undatedNote =
    undated > 0
      ? `${undated} published ${plural(undated, "release has", "releases have")} no known date and ${plural(undated, "is", "are")} in no period.`
      : null;
  if (releases === 0) {
    return (
      <EmptyState
        icon={ChartBarIcon}
        title={`No releases in ${periodLabel(days)}`}
        description={[
          "Metrics are worked out from published releases. Choose a longer period, or come back after the next release.",
          undatedNote,
        ]
          .filter(Boolean)
          .join(" ")}
      />
    );
  }
  const views = measureViews(metrics, track?.deploy_target);
  const thin = releases < MIN_TREND_RELEASES;
  return (
    <div className="space-y-4">
      <section
        aria-labelledby="measure-frequency"
        className="rounded-md border border-line bg-panel/40 p-4"
      >
        <div className="flex flex-wrap items-baseline justify-between gap-3">
          <h3
            id="measure-frequency"
            className="text-xs font-medium uppercase tracking-wider text-fg-muted"
          >
            Releases
          </h3>
          <span className="text-xs text-fg-muted">
            {metrics.from ? `${formatReleaseDate(metrics.from)} – ` : ""}
            {formatReleaseDate(metrics.to)}
          </span>
        </div>
        <p className="mt-2 text-2xl font-semibold text-fg tabular-nums">{releases}</p>
        <p className="mt-1 text-sm/6 text-fg-2">{frequencyText(releases, days)}</p>
        {thin ? (
          <p className="mt-1 text-xs/5 text-fg-3 text-pretty">
            With {releases} {plural(releases, "release", "releases")} the numbers below are
            small; they show what happened, not a trend.
          </p>
        ) : null}
        {undatedNote ? <p className="mt-1 text-xs/5 text-fg-3">{undatedNote}</p> : null}
        <details className="mt-2 text-xs/5 text-fg-3">
          <summary className="cursor-pointer select-none text-fg-muted hover:text-fg-3">
            How this is counted
          </summary>
          <p className="mt-1.5 text-pretty">{RELEASE_FREQUENCY_DEFINITION}</p>
        </details>
      </section>
      <div className="grid gap-4 md:grid-cols-2">
        {views.map((view) => (
          <MeasureCard key={view.id} view={view} releases={releases} />
        ))}
      </div>
      <ReleaseTable project={project} metrics={metrics} />
    </div>
  );
}

/** Each release of the period with its own figures, newest first. */
function ReleaseTable({ project, metrics }: { project: Project; metrics: ReleaseMetrics }) {
  const rows = [...metrics.series].reverse();
  return (
    <section className="overflow-hidden rounded-md border border-line bg-panel/40">
      <header className="border-b border-line bg-overlay px-4 py-2.5">
        <h2 className="text-xs font-medium uppercase tracking-wider text-fg-muted">
          Each release
        </h2>
      </header>
      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm">
          <thead className="text-xs text-fg-muted">
            <tr>
              <th scope="col" className="px-4 py-2 font-normal">Release</th>
              <th scope="col" className="px-4 py-2 font-normal">Published</th>
              <th scope="col" className="px-4 py-2 font-normal">Changes</th>
              <th scope="col" className="px-4 py-2 font-normal">Lead time</th>
              <th scope="col" className="px-4 py-2 font-normal">Release runs</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {rows.map((point) => (
              <tr key={point.release.tag}>
                <td className="px-4 py-2 font-mono text-xs">
                  <Link
                    to={releasePath(project, point.release)}
                    className="text-fg-2 hover:text-fg hover:underline"
                  >
                    {point.release.tag}
                  </Link>
                  {point.recorded ? null : (
                    <span className="ml-2 font-sans text-fg-muted">outside Fabro</span>
                  )}
                </td>
                <td className="px-4 py-2 text-fg-3">
                  {point.released_at ? formatReleaseDate(point.released_at) : "—"}
                </td>
                <td className="px-4 py-2 text-fg-3 tabular-nums">
                  {point.changes ?? "not worked out"}
                  {point.truncated ? "+" : ""}
                </td>
                <td className="px-4 py-2 text-fg-3">
                  {point.lead_time_seconds != null ? formatLeadTime(point.lead_time_seconds) : "—"}
                </td>
                <td className="px-4 py-2 text-fg-3 tabular-nums">
                  {point.cuts ?? "—"}
                  {point.rollbacks > 0 ? (
                    <span className="ml-2 text-coral">rolled back</span>
                  ) : null}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}
