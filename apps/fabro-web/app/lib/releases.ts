import type {
  Project,
  Release,
  ReleaseChange,
  ReleaseDeployment,
  ReleaseRollback,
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
  deployed: "Deployed",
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
  deployed: "text-mint",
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

export function projectSettingsPath(project: Pick<Project, "id">): string {
  return `/projects/${encodeURIComponent(project.id)}/settings`;
}

/** The page of a release. The id of one made outside Fabro is its tag. */
export function releasePath(project: Pick<Project, "id">, release: Pick<Release, "id">): string {
  return `${releasesPath(project)}/${encodeURIComponent(release.id)}`;
}

/** The releases of one track. */
export function trackReleasesPath(project: Pick<Project, "id">, track: string): string {
  return `${releasesPath(project)}?track=${encodeURIComponent(track)}`;
}

/** Whether the release's run is going, so that its page has to follow it. */
export function isReleaseActive(release: Release): boolean {
  return release.status === "in_progress" || release.status === "waiting_for_approval";
}

/** Whether a release is out: its tag is on GitHub, deployed or not. */
export function isReleasePublished(release: Release): boolean {
  return release.status === "published" || release.status === "deployed";
}

/** Whether a release is still to be published. */
export function isReleaseOpen(release: Release): boolean {
  return !isReleasePublished(release) && release.status !== "cancelled";
}

/** Whether a cut would be accepted, as far as the release alone says. */
export function canCutRelease(release: Release): boolean {
  return release.recorded && (release.status === "planned" || release.status === "failed");
}

/** Whether a release that is not out can be called off: no run is going. */
export function canCancelRelease(release: Release): boolean {
  return canCutRelease(release) || release.status === "approved";
}

/**
 * Whether a release waits for a person: an answer, a merge, or a cut that the
 * server will not or could not do.
 */
export function needsPerson(release: Release): boolean {
  switch (release.status) {
    case "waiting_for_approval":
      return true;
    case "approved":
      return release.pull_request?.state !== "merged" || release.pull_request.problem !== null;
    case "planned":
      return (
        release.schedule !== null
        && release.schedule.due
        && (!release.schedule.automatic || release.schedule.refusal !== null)
      );
    default:
      return false;
  }
}

/** A deployment that says nothing for longer than this is not waited for. */
const DEPLOYMENT_WAIT_MS = 24 * 60 * 60 * 1000;

/** Whether `deployment` is going, and still likely to say how it ended. */
export function isDeploying(deployment: ReleaseDeployment, now: number = Date.now()): boolean {
  return deployment.state === "in_progress"
    && now - Date.parse(deployment.created_at) < DEPLOYMENT_WAIT_MS;
}

/**
 * Whether a rollback has deployed the earlier release and GitHub has not said
 * so yet: `release` still runs where it was rolled back.
 */
function isRollbackSettling(release: Release, now: number): boolean {
  const last = release.rollbacks[0];
  const done = Date.parse(last?.run?.completed_at ?? "");
  return last?.status === "rolled_back" && release.status === "deployed"
    && now - done < DEPLOYMENT_WAIT_MS
    && !release.deployments.data.some(({ deployed_at }) => Date.parse(deployed_at ?? "") > done);
}

/**
 * Whether a release is about to change with no run that says so: its pull
 * request merges on GitHub, the server cuts it because it is due, or GitHub
 * says how a deployment ended.
 */
export function changesUnfollowed(release: Release, now: number = Date.now()): boolean {
  if (release.status === "approved") return true;
  if (release.deployments.data.some((deployment) => isDeploying(deployment, now))) return true;
  if (isRollbackSettling(release, now)) return true;
  return release.status === "planned" && release.schedule !== null
    && release.schedule.due && release.schedule.automatic;
}

/** The releases that are not out, the ones that wait for a person first. */
export function openReleases(releases: readonly Release[]): Release[] {
  const open = releases.filter(isReleaseOpen);
  return [...open.filter(needsPerson), ...open.filter((release) => !needsPerson(release))];
}

/** Whether work can still be planned into a release: it is not out or called off. */
export function acceptsItems(release: Release): boolean {
  return release.recorded && isReleaseOpen(release);
}

/** Whether the run of a rollback is going. */
export function isRollbackActive(rollback: ReleaseRollback): boolean {
  return rollback.status === "in_progress" || rollback.status === "waiting_for_approval";
}

/** The runs that cut `releases` or roll them back, and are going. */
export function activeRunIds(releases: readonly Release[]): string[] {
  return releases.flatMap((release) => [
    ...(isReleaseActive(release) && release.run ? [release.run.id] : []),
    ...release.rollbacks.flatMap((rollback) =>
      isRollbackActive(rollback) && rollback.run ? [rollback.run.id] : [],
    ),
  ]);
}

/**
 * The release a project's overview shows: the one waiting for an answer, else
 * another one that needs a person, else the one being cut, else the next
 * planned one, else the last published one. `releases` is in the server's
 * order.
 */
export function headlineRelease(releases: readonly Release[]): Release | undefined {
  return (
    releases.find((release) => release.status === "waiting_for_approval")
    ?? releases.find(needsPerson)
    ?? releases.find((release) => release.status === "in_progress")
    ?? releases.find(isReleaseOpen)
    ?? releases.find(isReleasePublished)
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

/** `2026-03-13T09:00:00Z` as `Mar 13, 2026, 09:00 UTC`. */
export function formatUtcMoment(at: string): string {
  const parsed = new Date(at);
  if (Number.isNaN(parsed.getTime())) return at;
  return `${formatReleaseDate(parsed.toISOString())}, ${parsed.toISOString().slice(11, 16)} UTC`;
}

/** Whether an open release that has no schedule any more is past its date. */
export function isOverdue(release: Release, now: Date = new Date()): boolean {
  if (!release.target_date || release.schedule || !isReleaseOpen(release)) return false;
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

/**
 * `the release is …` as a sentence: a capital first and a full stop last. A
 * tag that comes first, such as `v1.4.0`, is left as it is.
 */
export function sentence(text: string): string {
  const trimmed = text.trim();
  if (!trimmed) return trimmed;
  const capital = /^\S*\d/.test(trimmed)
    ? trimmed
    : trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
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
    to: projectSettingsPath(project),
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
    case "promotion_required":
      return {
        message:
          "Releases of this track are promoted from a release of another track, so this one can't be cut from the branch by accident. Promote a published release, or choose “Cut from the branch”.",
      };
    case "release_not_published":
      return {
        message:
          "This release is not published, or its tag is gone from GitHub. Reload the page to see where it is.",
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
    case "release_closed":
      return {
        message:
          "That release is already out or cancelled, so nothing more can be planned into it. Choose another release.",
      };
    case "planning_unsupported":
      return {
        message: `The place this project's planned items come from does not let Fabro do that. Change the item there. (${reason})`,
      };
    case "planning_unavailable":
      return {
        message: `The planned items can't be read right now, so nothing was changed. Try again in a moment. (${reason})`,
      };
    case "planned_item_not_found":
      return { message: "This planned item is gone. Someone may have deleted it. Reload the page." };
    case "planned_item_slug_taken":
      return { message: "Another planned item of this project has this slug. Choose another one." };
    case "planned_item_not_in_release":
      return {
        message:
          "This item is no longer planned into this release, so there is nothing to move. Reload the page.",
      };
    case "invalid_carry_over":
      return { message: `${reason} Choose another release, or unscheduled.` };
    case "run_not_found":
      return { message: "There is no run with this id." };
    case "run_of_another_repository":
      return { message: "That run works on another repository, so it can't belong to this item." };
    case "release_track_exists":
      return { message: "There is already a track with this id. Choose another name or suffix." };
    case "release_suffix_taken":
      return {
        message:
          "Another track already has this suffix, and a tag can be on one track only. Choose another suffix.",
      };
    case "release_track_default":
      return {
        message:
          "The default track can't be deleted or unset. Make another track the default first.",
      };
    case "release_track_in_use":
      return {
        message: `${reason} Release, cancel or delete what is planned on it, or change the track that names it, and try again.`,
      };
    case "release_track_busy":
      return {
        message: `${reason} Two releases of one track are not cut at once.`,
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

/**
 * What to tell a person when a release can't be promoted. `candidate` is the
 * one that was to be promoted; the refusal is often about the other one.
 */
export function describePromotionError(
  error: unknown,
  project: Pick<Project, "id" | "default_branch">,
  candidate: Pick<Release, "tag">,
): ReleaseErrorView {
  const reason = error instanceof ApiError ? sentence(error.message) : "";
  const releases = { label: "Open the releases", to: releasesPath(project) };
  switch (apiErrorCode(error)) {
    case "tag_exists":
      return {
        message: `The version of ${candidate.tag} is already released on that track, so there is nothing to promote. (${reason})`,
      };
    case "release_cancelled":
      return {
        message: `The release that ${candidate.tag} would become is planned and was cancelled. Restore it first, then promote.`,
        link: releases,
      };
    case "release_run_active":
      return {
        message: `The release that ${candidate.tag} would become already has a run in progress. Follow that run, or cancel it and try again.`,
        link: releases,
      };
    case "release_not_promotable":
      return {
        message: `${reason} Which track promotes from which is in the project's settings, under “Promotes from”.`,
        link: { label: "Open project settings", to: projectSettingsPath(project) },
      };
    case "release_track_required":
      return { message: "Several tracks promote releases of this one. Choose which it goes to." };
    default:
      return describeReleaseError(error, project);
  }
}

/** What to tell a person when a release can't be rolled back. */
export function describeRollbackError(
  error: unknown,
  project: Pick<Project, "id" | "default_branch">,
): ReleaseErrorView {
  const reason = error instanceof ApiError ? sentence(error.message) : "";
  switch (apiErrorCode(error)) {
    case "rollback_active":
      return { message: `${reason} A track has one rollback at a time.` };
    case "workflow_not_found":
      // Which workflow rolls back is not a setting, unlike the one that releases.
      return { message: `${reason} Nothing was rolled back.` };
    case "rollback_target_not_found":
      return {
        message:
          "There is no earlier published release on this track to go back to. Fix what is wrong in a new release instead.",
      };
    case "invalid_rollback_target":
      return {
        message: `${reason} Choose an earlier published release of the same track.`,
      };
    default:
      return describeReleaseError(error, project);
  }
}

/** A write against a revision that is no longer the current one. */
function isStale(error: unknown): boolean {
  if (!(error instanceof ApiError)) return false;
  return error.status === 412 || (error.status === 409 && error.message.includes("revision is stale"));
}

/** Everything cached about one project's releases and its plan, but not its tracks. */
export function releaseCacheMatcher(projectId: string): KeyMatcher {
  const kinds: unknown[] = [
    queryKeys.projects.releases("")[1],
    queryKeys.projects.release("", "")[1],
    queryKeys.projects.releaseDeployments("", "")[1],
    queryKeys.projects.releaseMetrics("", {})[1],
    queryKeys.projects.unreleased("")[1],
    queryKeys.projects.plannedItems("")[1],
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
