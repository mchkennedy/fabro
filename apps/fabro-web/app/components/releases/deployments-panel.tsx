import { useId, useState, type ReactNode } from "react";
import { Link } from "react-router";
import type {
  DeployedRevision,
  DeploymentsUnavailable,
  Project,
  Release,
  ReleaseDeployment,
  ReleaseTrack,
} from "@qltysh/fabro-api-client";

import {
  DEPLOYMENT_STATE_CLASSES,
  DEPLOYMENT_STATE_LABELS,
  deployingReleases,
  deploymentPeriod,
  describeUnavailable,
  revisionName,
  runningRelease,
} from "../../lib/deployments";
import { useReleaseDeployments } from "../../lib/queries";
import {
  commitUrl,
  describeReleaseError,
  isReleasePublished,
  projectSettingsPath,
  releasePath,
} from "../../lib/releases";
import { ExternalLink } from "../projects/github-panel";
import { Panel } from "../settings-panel";
import { ReleaseError } from "./release-error";

/** Why Fabro can't say where releases run, and who can change that. */
export function DeploymentsUnavailableNote({
  project,
  unavailable,
}: {
  project: Project;
  unavailable: DeploymentsUnavailable;
}) {
  const { message, link } = describeUnavailable(project, unavailable);
  return (
    <p className="px-4 py-3 text-sm/6 text-fg-3">
      <span className="text-amber">Deployments unavailable.</span> {message}
      {link ? (
        <>
          {" "}
          <Link to={link.to} className="text-mint hover:text-fg">
            {link.label}
          </Link>
        </>
      ) : null}
    </p>
  );
}

/** Where `release` runs or ran: its last deployment to each deploy target. */
export function DeploymentsPanel({
  project,
  release,
  track,
}: {
  project: Project;
  release: Release;
  track: ReleaseTrack | undefined;
}) {
  const { data, unavailable } = release.deployments;
  if (!isReleasePublished(release) && data.length === 0) return null;
  return (
    <Panel title="Deploy targets">
      {unavailable ? (
        <DeploymentsUnavailableNote project={project} unavailable={unavailable} />
      ) : null}
      {data.map((deployment) => (
        <DeploymentRow key={deployment.id} project={project} deployment={deployment} />
      ))}
      {data.length === 0 && !unavailable ? (
        <p className="px-4 py-3.5 text-sm text-fg-3">
          GitHub reports no deployment of this release
          {track?.deploy_target ? <>, to {track.deploy_target} or anywhere else</> : null}.
        </p>
      ) : null}
      {track && !track.deploy_target ? (
        <p className="px-4 py-2.5 text-xs/5 text-fg-3">
          This track has no deploy target, so its releases are never shown as Deployed. Name one in
          the{" "}
          <Link to={projectSettingsPath(project)} className="text-mint hover:text-fg">
            project's settings
          </Link>
          .
        </p>
      ) : null}
      {data.length > 0 ? <AllDeployments project={project} release={release} /> : null}
    </Panel>
  );
}

/** Every deployment of the release. Nothing is read before it is asked for. */
function AllDeployments({ project, release }: { project: Project; release: Release }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const history = useReleaseDeployments(project.id, release.id, open);
  return (
    <>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen(!open)}
        className="block w-full px-4 py-2.5 text-left text-xs text-mint hover:text-fg"
      >
        {open ? "Hide all deployments" : "Show all deployments"}
      </button>
      {open ? (
        <div id={id} className="divide-y divide-line bg-overlay/40">
          {history.data ? (
            <>
              {history.data.data.map((deployment) => (
                <DeploymentRow key={deployment.id} project={project} deployment={deployment} full />
              ))}
              {history.data.truncated ? (
                <p className="px-4 py-2.5 text-xs text-fg-3">
                  Only the newest deployments of the repository were read, so older ones are missing
                  here.
                </p>
              ) : null}
            </>
          ) : history.error ? (
            <div className="px-4 py-3">
              <ReleaseError error={describeReleaseError(history.error, project)} />
            </div>
          ) : (
            <p className="px-4 py-3 text-sm text-fg-muted">Reading deployments…</p>
          )}
        </div>
      ) : null}
    </>
  );
}

function DeploymentRow({
  project,
  deployment,
  full = false,
}: {
  project: Project;
  deployment: ReleaseDeployment;
  /** Whether to say which commit it was, and how it was tied to the release. */
  full?: boolean;
}) {
  const { state, target, replaced, replaced_by, url, log_url, commit, matched_by } = deployment;
  return (
    <div className="flex flex-wrap items-start gap-x-4 gap-y-1 px-4 py-3 text-sm">
      <span
        className={`w-24 shrink-0 pt-0.5 text-xs font-medium ${DEPLOYMENT_STATE_CLASSES[state]}`}
      >
        {DEPLOYMENT_STATE_LABELS[state]}
      </span>
      <div className="min-w-0 flex-[1_1_14rem]">
        <p className="truncate font-mono text-fg-2" title={target}>
          {target}
        </p>
        <p className="mt-0.5 text-xs/5 text-fg-3">{deploymentPeriod(deployment)}</p>
        {replaced || replaced_by ? (
          <p className="text-xs/5 text-fg-3">
            {replaced ? (
              <>
                Replaced <Revision project={project} revision={replaced} />
              </>
            ) : null}
            {replaced && replaced_by ? ", and was " : null}
            {replaced_by ? (
              <>
                {replaced ? "replaced by " : "Replaced by "}
                <Revision project={project} revision={replaced_by} />
              </>
            ) : null}
          </p>
        ) : null}
        {full ? (
          <p className="text-xs/5 text-fg-3">
            At{" "}
            <a
              href={commitUrl(project, commit)}
              target="_blank"
              rel="noreferrer"
              className="font-mono hover:text-fg hover:underline"
            >
              {commit.slice(0, 7)}
            </a>
            {matched_by === "tag" ? ", deployed by its tag" : ", known by its commit"}
          </p>
        ) : null}
      </div>
      <span className="flex shrink-0 gap-x-4 pt-0.5 text-xs">
        {url ? <ExternalLink href={url}>Open it</ExternalLink> : null}
        {log_url ? <ExternalLink href={log_url}>Log</ExternalLink> : null}
      </span>
    </div>
  );
}

function Revision({ project, revision }: { project: Project; revision: DeployedRevision }) {
  return revision.release ? (
    <Link
      to={releasePath(project, revision.release)}
      className="font-mono text-mint hover:text-fg"
    >
      {revision.release.tag}
    </Link>
  ) : (
    <a
      href={commitUrl(project, revision.commit)}
      target="_blank"
      rel="noreferrer"
      className="hover:text-fg hover:underline"
    >
      {revisionName(revision)}
    </a>
  );
}

/**
 * What runs on the deploy target of `track` now, as rows of a panel. Nothing
 * for a track without one.
 */
export function RunningNow({
  project,
  track,
  releases,
}: {
  project: Project;
  track: ReleaseTrack;
  releases: readonly Release[];
}) {
  if (!track.deploy_target) return null;
  const running = runningRelease(releases, track);
  const deploying = deployingReleases(releases, track);
  const link = (release: Release) => (
    <Link to={releasePath(project, release)} className="font-mono text-mint hover:text-fg">
      {release.tag}
    </Link>
  );
  let what: ReactNode = "No release is known to run here.";
  if (running) {
    what = (
      <>
        {link(running.release)}
        {running.deployment ? (
          <span className="text-xs text-fg-3">
            {" "}
            {deploymentPeriod(running.deployment).replace("Since", "since")}
          </span>
        ) : null}
      </>
    );
  }
  return (
    <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 px-4 py-3 text-sm">
      <span className="w-36 shrink-0 truncate text-xs text-fg-3" title={track.deploy_target}>
        On <span className="font-mono">{track.deploy_target}</span>
      </span>
      <span className="min-w-0 flex-[1_1_12rem] text-fg-3">
        {what}
        {deploying.map((release) => (
          <span key={release.id} className="block text-xs/5">
            {link(release)} is being deployed
          </span>
        ))}
      </span>
    </div>
  );
}

/** Why the releases have no deployments, when none of them could be read. */
export function unavailableForAll(releases: readonly Release[]): DeploymentsUnavailable | null {
  const unavailable = releases[0]?.deployments.unavailable ?? null;
  return releases.every((release) => release.deployments.unavailable) ? unavailable : null;
}
