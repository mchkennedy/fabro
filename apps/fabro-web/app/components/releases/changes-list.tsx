import { useState } from "react";
import { Link } from "react-router";
import type { Project, ReleaseChange, ReleaseChangeList } from "@qltysh/fabro-api-client";

import { formatRelativeTime, formatUsdMicros } from "../../lib/format";
import { plural } from "../../lib/plural";
import { commitUrl, countFromRuns } from "../../lib/releases";

/** Enough to read at a glance; the rest is one click away. */
const COLLAPSED_CHANGES = 20;

/** `3 changes, 1 from a Fabro run` */
export function changesSummary(changes: ReleaseChangeList): string {
  const total = changes.data.length;
  const count = `${total}${changes.truncated ? "+" : ""} ${plural(total, "change", "changes")}`;
  if (total === 0) return count;
  const fromRuns = countFromRuns(changes.data);
  return `${count}, ${fromRuns === 0 ? "none" : fromRuns === total ? "all" : fromRuns} from Fabro runs`;
}

/** The changes of a release or of what is not released, as rows of a panel. */
export function ChangesList({
  project,
  changes,
  collapsed = COLLAPSED_CHANGES,
}: {
  project: Project;
  changes: ReleaseChangeList;
  /** How many are shown before the rest is asked for. */
  collapsed?: number;
}) {
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? changes.data : changes.data.slice(0, collapsed);
  return (
    <>
      {shown.map((change) => (
        <ChangeRow key={change.commit} project={project} change={change} />
      ))}
      {shown.length < changes.data.length ? (
        <button
          type="button"
          onClick={() => setShowAll(true)}
          className="block w-full px-4 py-2.5 text-left text-xs text-mint hover:text-fg"
        >
          Show all {changes.data.length} changes
        </button>
      ) : null}
      {changes.truncated ? (
        <p className="px-4 py-2.5 text-xs text-fg-3">
          Only the newest commits were read, so the oldest changes are missing here.
        </p>
      ) : null}
    </>
  );
}

function ChangeRow({ project, change }: { project: Project; change: ReleaseChange }) {
  const cost = formatUsdMicros(change.run?.cost_usd_micros);
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 text-sm">
      <div className="min-w-0 flex-[1_1_18rem]">
        <div className="truncate text-fg-2" title={change.title}>
          {change.title}
        </div>
        <div className="mt-0.5 flex flex-wrap gap-x-2 text-xs text-fg-3">
          <a
            href={commitUrl(project, change.commit)}
            target="_blank"
            rel="noreferrer"
            className="font-mono hover:text-fg"
          >
            {change.commit.slice(0, 7)}
          </a>
          <span>{change.author.login ?? change.author.name}</span>
          {change.committed_at ? <span>{formatRelativeTime(change.committed_at)}</span> : null}
          {cost ? <span title="What the run cost">{cost}</span> : null}
        </div>
      </div>
      {change.pull_request ? (
        <a
          href={change.pull_request.url}
          target="_blank"
          rel="noreferrer"
          aria-label={`Pull request ${change.pull_request.number}`}
          className="shrink-0 font-mono text-xs text-fg-3 hover:text-fg"
        >
          #{change.pull_request.number}
        </a>
      ) : null}
      <span className="w-32 shrink-0 truncate text-xs sm:text-right">
        {change.run ? (
          <Link
            to={`/runs/${encodeURIComponent(change.run.id)}`}
            title={change.run.title}
            className="text-mint hover:text-fg"
          >
            {change.run.workflow ?? "Fabro"} run
          </Link>
        ) : (
          <span className="text-fg-muted">No run</span>
        )}
      </span>
    </div>
  );
}
