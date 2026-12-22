import type { ReactNode } from "react";
import { Link } from "react-router";
import type {
  Project,
  ReleaseReference,
  ReleaseTrack,
  UnreleasedChanges,
} from "@qltysh/fabro-api-client";

import { releasePath, trackReleasesPath } from "../../lib/releases";
import { ChangesList, changesSummary } from "./changes-list";

/**
 * What a promoting track releases next: a published release of the track `from`
 * and not what is on the branch.
 */
export function CandidateSummary({
  project,
  candidate,
  from,
  version,
  action,
}: {
  project: Project;
  candidate: ReleaseReference | null;
  from: Pick<ReleaseTrack, "id" | "name">;
  /** The version the candidate has to be of, when there is one. */
  version?: string;
  action?: ReactNode;
}) {
  const releases = (
    <Link to={trackReleasesPath(project, from.id)} className="text-mint hover:text-fg">
      {from.name}
    </Link>
  );
  return (
    <div className="flex flex-wrap items-center gap-x-6 gap-y-3 px-4 py-3.5">
      <div className="min-w-0 flex-[1_1_18rem]">
        {candidate ? (
          <>
            <p className="text-sm font-medium text-fg">
              <Link to={releasePath(project, candidate)} className="font-mono hover:underline">
                {candidate.tag}
              </Link>{" "}
              is ready to be promoted
            </p>
            <p className="mt-0.5 text-xs/5 text-fg-3">
              Releases of this track are promoted from {releases}, not cut from the branch. This is the
              newest one there{version ? ` of ${version}` : ""}.
            </p>
          </>
        ) : (
          <>
            <p className="text-sm font-medium text-fg">Nothing to promote yet</p>
            <p className="mt-0.5 text-xs/5 text-fg-3">
              Releases of this track are promoted from {releases}, which has no published release
              {version ? ` of ${version}` : " that is not out here already"}. Publish one there first.
            </p>
          </>
        )}
      </div>
      {action}
    </div>
  );
}

/** What the branch has, apart from the candidate that is released instead. */
export function BranchChanges({
  project,
  unreleased,
  children,
}: {
  project: Project;
  unreleased: UnreleasedChanges;
  /** What can be done with them. */
  children?: ReactNode;
}) {
  return (
    <details className="group">
      <summary className="cursor-pointer px-4 py-3 text-sm text-fg-3 hover:text-fg-2">
        On <span className="font-mono text-xs">{unreleased.branch}</span>
        {unreleased.base_tag ? (
          <>
            {" "}
            since <span className="font-mono text-xs">{unreleased.base_tag}</span>
          </>
        ) : null}
        : {changesSummary(unreleased.changes)}
      </summary>
      <div className="divide-y divide-line border-t border-line">
        <div className="flex flex-wrap items-center gap-x-6 gap-y-2 px-4 py-2.5">
          <p className="min-w-0 flex-[1_1_16rem] text-xs/5 text-fg-3">
            The candidate may not have all of these. What it does not have waits for the next one.
          </p>
          {children}
        </div>
        <ChangesList project={project} changes={unreleased.changes} />
      </div>
    </details>
  );
}
