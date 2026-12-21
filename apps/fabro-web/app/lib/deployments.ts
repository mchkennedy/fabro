import type {
  DeployedRevision,
  DeploymentState,
  Release,
  ReleaseDeployment,
  ReleaseTrack,
  RollbackStatus,
} from "@qltysh/fabro-api-client";

import { formatUtcMoment, isReleasePublished, projectSettingsPath, sentence } from "./releases";

export const DEPLOYMENT_STATE_LABELS: Record<DeploymentState, string> = {
  in_progress: "Deploying",
  current: "Runs here",
  replaced: "Replaced",
  inactive: "Taken down",
  failed: "Failed",
};

export const DEPLOYMENT_STATE_CLASSES: Record<DeploymentState, string> = {
  in_progress: "text-teal-500",
  current: "text-mint",
  replaced: "text-fg-3",
  inactive: "text-fg-3",
  failed: "text-coral",
};

export const ROLLBACK_STATUS_LABELS: Record<RollbackStatus, string> = {
  in_progress: "In progress",
  waiting_for_approval: "Waiting for approval",
  revert_proposed: "Revert proposed",
  rolled_back: "Rolled back",
  failed: "Failed",
};

export const ROLLBACK_STATUS_CLASSES: Record<RollbackStatus, string> = {
  in_progress: "text-teal-500",
  waiting_for_approval: "text-amber",
  revert_proposed: "text-amber",
  rolled_back: "text-mint",
  failed: "text-coral",
};

/** GitHub does not tell the case of an environment's name apart. */
export function isSameTarget(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase();
}

/** When a deployment ran, as far as its state says. */
export function deploymentPeriod(deployment: ReleaseDeployment): string {
  const { state, created_at, deployed_at, ended_at } = deployment;
  const from = formatUtcMoment(deployed_at ?? created_at);
  switch (state) {
    case "in_progress":
      return `Started ${formatUtcMoment(created_at)}`;
    case "current":
      return `Since ${from}`;
    case "failed":
      return `Tried ${formatUtcMoment(created_at)}, and never ran here`;
    default:
      return ended_at ? `From ${from} to ${formatUtcMoment(ended_at)}` : `From ${from}`;
  }
}

/** What ran before or after a deployment, by the name people know it by. */
export function revisionName(revision: DeployedRevision): string {
  return revision.release?.tag ?? `commit ${revision.commit.slice(0, 7)}`;
}

export interface RunningRelease {
  release: Release;
  /** The deployment that says so. */
  deployment: ReleaseDeployment | undefined;
}

/** The deployment of `release` to its track's own deploy target, if any. */
export function deploymentToTarget(
  release: Release,
  target: string | null | undefined,
): ReleaseDeployment | undefined {
  return target
    ? release.deployments.data.find((deployment) => isSameTarget(deployment.target, target))
    : undefined;
}

/** The release that runs on the deploy target of `track` now. */
export function runningRelease(
  releases: readonly Release[],
  track: Pick<ReleaseTrack, "id" | "deploy_target">,
): RunningRelease | undefined {
  const release = releases.find(
    (candidate) => candidate.track_id === track.id && candidate.status === "deployed",
  );
  return release && { release, deployment: deploymentToTarget(release, track.deploy_target) };
}

/** The releases of `track` that are being deployed to its target. */
export function deployingReleases(
  releases: readonly Release[],
  track: Pick<ReleaseTrack, "id" | "deploy_target">,
): Release[] {
  return releases.filter(
    (release) =>
      release.track_id === track.id
      && deploymentToTarget(release, track.deploy_target)?.state === "in_progress",
  );
}

export interface RollbackTarget {
  release: Release;
  /** Whether it is what ran on the deploy target before. */
  ranBefore: boolean;
}

/**
 * The releases that `release` can go back to: the published ones of its track
 * with a lower version. `releases` is in the server's order, which has the
 * published releases of a track from the highest version down.
 *
 * The first is the default the server would take: what ran on the deploy target
 * before, when that is one of them, else the release before.
 */
export function rollbackTargets(
  releases: readonly Release[],
  release: Release,
  track: Pick<ReleaseTrack, "deploy_target"> | undefined,
): RollbackTarget[] {
  const published = releases.filter(
    (candidate) => candidate.track_id === release.track_id && isReleasePublished(candidate),
  );
  const at = published.findIndex((candidate) => candidate.id === release.id);
  if (at === -1) return [];
  const earlier = published.slice(at + 1);
  const before = deploymentToTarget(release, track?.deploy_target)?.replaced?.release?.tag;
  const ran = earlier.filter((candidate) => candidate.tag === before);
  return [
    ...ran.map((candidate) => ({ release: candidate, ranBefore: true })),
    ...earlier
      .filter((candidate) => !ran.includes(candidate))
      .map((candidate) => ({ release: candidate, ranBefore: false })),
  ];
}

export interface UnavailableView {
  message: string;
  link?: { label: string; to: string };
}

/** Why Fabro can't say where releases run, and what a person can do about it. */
export function describeUnavailable(
  project: Parameters<typeof projectSettingsPath>[0],
  unavailable: NonNullable<Release["deployments"]["unavailable"]>,
): UnavailableView {
  if (unavailable.code === "missing_permission") {
    return {
      message:
        "Fabro can't see where releases run, because its GitHub credentials may not read deployments. The owner of the GitHub App has to give it the Deployments permission (read), and an owner of the organization has to accept it on the installation. The GitHub panel in the project's settings lists what is missing.",
      link: { label: "Open project settings", to: projectSettingsPath(project) },
    };
  }
  return {
    message: `GitHub did not say where releases run, so what is shown here may be out of date. Fabro asks it again about once a minute. (${sentence(unavailable.detail)})`,
  };
}
