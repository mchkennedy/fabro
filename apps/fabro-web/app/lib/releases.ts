import type {
  Project,
  Release,
  ReleaseChange,
  ReleaseStatus,
} from "@qltysh/fabro-api-client";

import { ApiError, apiErrorCode } from "./api-client";
import { queryKeys } from "./query-keys";
import type { KeyMatcher, KeyOrMatcher } from "./sse";

export const RELEASE_STATUS_LABELS: Record<ReleaseStatus, string> = {
  planned: "Planned",
  in_progress: "In progress",
  waiting_for_approval: "Waiting for approval",
  approved: "Approved",
  failed: "Failed",
  published: "Published",
  cancelled: "Cancelled",
};

/** Waiting reads as a blocked run does (amber), a failure as a failed one. */
export const RELEASE_STATUS_CLASSES: Record<ReleaseStatus, string> = {
  planned: "text-fg-3",
  in_progress: "text-teal-500",
  waiting_for_approval: "text-amber",
  approved: "text-teal-500",
  failed: "text-coral",
  published: "text-mint",
  cancelled: "text-fg-muted",
};

/**
 * The page of releases every page reads. The server lists open releases first,
 * so the first page has them all unless a project has more than this open.
 */
export const RELEASES_PAGE_SIZE = 50;

export function releasesPath(project: Pick<Project, "id">): string {
  return `/projects/${encodeURIComponent(project.id)}/releases`;
}

/** The page of a release. The id of one made outside Fabro is its tag. */
export function releasePath(project: Pick<Project, "id">, release: Pick<Release, "id">): string {
  return `${releasesPath(project)}/${encodeURIComponent(release.id)}`;
}

/** Whether the release's run is going, so that its page has to follow it. */
export function isReleaseActive(release: Release): boolean {
  return release.status === "in_progress" || release.status === "waiting_for_approval";
}

/** Whether a release is still to be published. */
export function isReleaseOpen(release: Release): boolean {
  return release.status !== "published" && release.status !== "cancelled";
}

/** Whether a cut would be accepted, as far as the release alone says. */
export function canCutRelease(release: Release): boolean {
  return release.recorded && (release.status === "planned" || release.status === "failed");
}

/** Whether a release that is not out can be called off: no run is going. */
export function canCancelRelease(release: Release): boolean {
  return canCutRelease(release) || release.status === "approved";
}

/** The runs behind `releases` that are going. */
export function activeRunIds(releases: readonly Release[]): string[] {
  return releases.flatMap((release) =>
    isReleaseActive(release) && release.run ? [release.run.id] : [],
  );
}

/**
 * The release a project's overview shows: the one waiting for a person, else
 * the one being cut, else the approved one whose pull request has to merge,
 * else the next planned one, else the last published one.
 * `releases` is in the server's order.
 */
export function headlineRelease(releases: readonly Release[]): Release | undefined {
  return (
    releases.find((release) => release.status === "waiting_for_approval")
    ?? releases.find((release) => release.status === "in_progress")
    ?? releases.find((release) => release.status === "approved")
    ?? releases.find(isReleaseOpen)
    ?? releases.find((release) => release.status === "published")
  );
}

/** `2026-03-07` as `Mar 7, 2026`, without moving it between time zones. */
export function formatReleaseDate(date: string): string {
  const parsed = new Date(`${date.slice(0, 10)}T00:00:00Z`);
  if (Number.isNaN(parsed.getTime())) return date;
  return parsed.toLocaleDateString("en-US", {
    timeZone: "UTC",
    year: "numeric",
    month: "short",
    day: "numeric",
  });
}

/** Whether an open release's target date has passed, in the reader's time zone. */
export function isOverdue(release: Release, now: Date = new Date()): boolean {
  if (!release.target_date || !isReleaseOpen(release)) return false;
  const today = [
    now.getFullYear(),
    String(now.getMonth() + 1).padStart(2, "0"),
    String(now.getDate()).padStart(2, "0"),
  ].join("-");
  return release.target_date < today;
}

/** How many of `changes` a Fabro run made. */
export function countFromRuns(changes: readonly ReleaseChange[]): number {
  return changes.filter((change) => change.run !== null).length;
}

export function commitUrl(project: Project, commit: string): string {
  return `https://github.com/${project.repository}/commit/${commit}`;
}

/** The diff a release is of, on GitHub. */
export function compareUrl(project: Project, base: string, head: string): string {
  return `https://github.com/${project.repository}/compare/${encodeURIComponent(base)}...${encodeURIComponent(head)}`;
}

export interface ReleaseDraftText {
  /** What will be published, word for word. */
  notes: string;
  /** The rest of the reply: the risk brief, which is not published. */
  brief: string;
}

const NOTES_START = "<!-- changelog:start -->";
const NOTES_END = "<!-- changelog:end -->";

/**
 * Split what the release workflow shows at its gate into the draft notes and
 * the risk brief. The markers are the ones the workflow's own `entry_ok` stage
 * looks for, and it takes the last pair too. Null when the text has none: a
 * project may have changed its workflow.
 */
export function splitReleaseDraft(text: string): ReleaseDraftText | null {
  const start = text.lastIndexOf(NOTES_START);
  if (start === -1) return null;
  const from = start + NOTES_START.length;
  const end = text.indexOf(NOTES_END, from);
  if (end === -1) return null;
  const notes = text.slice(from, end).trim();
  if (!notes) return null;
  return {
    notes,
    brief: `${text.slice(0, start).trim()}\n\n${text.slice(end + NOTES_END.length).trim()}`.trim(),
  };
}

export interface ReleaseErrorView {
  message: string;
  /** Where the person can fix it. */
  link?: { label: string; to: string };
}

/** `the release is …` as a sentence: a capital first and a full stop last. */
function sentence(text: string): string {
  const trimmed = text.trim();
  if (!trimmed) return trimmed;
  const capital = trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/**
 * What to tell a person when the server refuses something about a release, and
 * where they can put it right.
 */
export function describeReleaseError(
  error: unknown,
  project: Pick<Project, "id" | "default_branch">,
  release?: Pick<Release, "id" | "tag" | "run">,
): ReleaseErrorView {
  const settings = {
    label: "Open project settings",
    to: `/projects/${encodeURIComponent(project.id)}/settings`,
  };
  const reason = error instanceof ApiError ? sentence(error.message) : "";
  switch (apiErrorCode(error)) {
    case "release_run_active":
      return {
        message:
          "This release already has a run in progress. Follow that run, or cancel it and try again.",
        link: release?.run
          ? { label: "Open the run", to: `/runs/${encodeURIComponent(release.run.id)}` }
          : release
            ? { label: "Open the release", to: releasePath(project, release) }
            : undefined,
      };
    case "tag_exists":
      return {
        message: `${release ? `Tag ${release.tag}` : "That tag"} is already on GitHub, and a published tag is never moved. Choose another version.`,
      };
    case "release_exists":
      return {
        message:
          "There is already a release with this version. Use that one, or choose another version.",
      };
    case "release_cancelled":
      return { message: "This release is cancelled. Restore it first, then cut it." };
    case "release_published":
      return { message: "This release is already published, so this can no longer change." };
    case "workflow_not_found":
      return {
        message: `${reason} Or choose another release workflow in the project's settings.`,
        link: settings,
      };
    case "invalid_version":
      return { message: reason };
    case "base_tag_not_found":
      return {
        message: `${reason} It may have been deleted. Refresh the unreleased changes and try again.`,
      };
    case "branch_not_found":
      return {
        message: `${reason} Push a commit to it, or correct the default branch in the project's settings.`,
        link: settings,
      };
    case "github_error":
      return {
        message: `GitHub did not answer as expected, so nothing was changed. Try again in a moment. (${reason})`,
      };
    case "host_not_configured":
      return {
        message:
          "This server is not connected to GitHub, where releases are published. Connect it, then try again.",
        link: { label: "Open integrations", to: "/settings/integrations" },
      };
    default:
      if (isStale(error)) {
        return {
          message: "Someone else changed this in the meantime. Reload the page to see their change.",
        };
      }
      return { message: reason || "Something went wrong. Please try again." };
  }
}

/** A write against a revision that is no longer the current one. */
function isStale(error: unknown): boolean {
  if (!(error instanceof ApiError)) return false;
  return error.status === 412 || (error.status === 409 && error.message.includes("revision is stale"));
}

/** Everything cached about one project's releases, but not its tracks. */
export function releaseCacheMatcher(projectId: string): KeyMatcher {
  const kinds: unknown[] = [
    queryKeys.projects.releases("")[1],
    queryKeys.projects.release("", "")[1],
    queryKeys.projects.unreleased("")[1],
  ];
  return (key) =>
    Array.isArray(key) && key[0] === "projects" && kinds.includes(key[1]) && key[2] === projectId;
}

export function mutateReleaseCaches(
  mutate: (key: KeyOrMatcher) => unknown,
  projectId: string,
): void {
  void mutate(releaseCacheMatcher(projectId));
}
