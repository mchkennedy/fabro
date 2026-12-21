import type { Release, ReleaseStatus } from "@qltysh/fabro-api-client";

import {
  formatReleaseDate,
  isOverdue,
  RELEASE_STATUS_CLASSES,
  RELEASE_STATUS_LABELS,
} from "../../lib/releases";

export function ReleaseStatusLabel({
  status,
  className = "",
}: {
  status: ReleaseStatus;
  className?: string;
}) {
  return (
    <span className={`text-xs font-medium ${RELEASE_STATUS_CLASSES[status]} ${className}`}>
      {RELEASE_STATUS_LABELS[status]}
    </span>
  );
}

/** What happens to a planned release on its date, in a few words. */
export function scheduleDetail(release: Release): string | null {
  const { schedule } = release;
  if (!schedule) return null;
  if (schedule.refusal) return `Not cut: ${schedule.refusal.detail}`;
  if (schedule.due) {
    return schedule.automatic
      ? "Due, and Fabro is about to cut it"
      : "Due, and waiting for someone to cut it";
  }
  return schedule.automatic ? "Cut automatically on its date" : "Someone is asked to cut it on its date";
}

/** What an approved release waits for. */
export function approvedDetail(release: Release): string {
  const pull = release.pull_request;
  if (pull?.problem) return pull.problem;
  if (!pull) return "Merge its pull request to publish it";
  return pull.state === "merged"
    ? `Pull request #${pull.number} has merged, and the release is being published`
    : `Merge pull request #${pull.number} to publish it`;
}

/** Where a release is, in the few words that fit under its name. */
export function releaseDetail(release: Release): string | null {
  switch (release.status) {
    case "planned":
      return scheduleDetail(release);
    case "in_progress":
      return release.run?.stage ? `At ${release.run.stage.label}` : "Starting";
    case "waiting_for_approval":
      return "Read the draft notes and answer";
    case "approved":
      return approvedDetail(release);
    case "failed":
      return release.run?.failure ?? "The release run ended without publishing";
    default:
      return null;
  }
}

export function TargetDate({ release }: { release: Release }) {
  if (!release.target_date) return <span className="text-fg-muted">No date</span>;
  const note = release.schedule?.due ? " · due" : isOverdue(release) ? " · overdue" : "";
  return (
    <span className={note ? "text-amber" : undefined}>
      {formatReleaseDate(release.target_date)}
      {note}
    </span>
  );
}
