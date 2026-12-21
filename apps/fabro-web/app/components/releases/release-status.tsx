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

/** What an approved release waits for. */
export function approvedDetail(release: Release): string {
  const pull = release.pull_request;
  if (pull?.problem) return pull.problem;
  if (!pull) return "Published when its pull request merges";
  return pull.state === "merged"
    ? `Pull request #${pull.number} has merged, and the release is being published`
    : `Published when pull request #${pull.number} merges`;
}

/** Where a release is, in the few words that fit under its name. */
export function releaseDetail(release: Release): string | null {
  switch (release.status) {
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
  return (
    <span className={isOverdue(release) ? "text-amber" : undefined}>
      {formatReleaseDate(release.target_date)}
      {isOverdue(release) ? " · overdue" : ""}
    </span>
  );
}
