import { useState } from "react";
import type { Project, Release, ReleaseTrack } from "@qltysh/fabro-api-client";

import { rollbackTargets, type RollbackTarget } from "../../lib/deployments";
import { useReleases } from "../../lib/queries";
import { describeRollbackError, RELEASES_PAGE_SIZE } from "../../lib/releases";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS } from "../ui";
import { FormDialog } from "./form-dialog";
import { useReleaseWrites } from "./use-release-writes";

/** `v1.3.0 (ran on production before)` */
function targetLabel({ release, ranBefore }: RollbackTarget, target: string | null | undefined) {
  const note = ranBefore ? `ran on ${target} before` : release.name;
  return note ? `${release.tag} (${note})` : release.tag;
}

/** Start the project's rollback workflow, from `release` to an earlier one. */
export function RollbackDialog({
  project,
  release,
  track,
  onClose,
}: {
  project: Project;
  release: Release;
  track: ReleaseTrack | undefined;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = useReleaseWrites(project);
  const list = useReleases(project.id, {
    limit: RELEASES_PAGE_SIZE,
    offset: 0,
    track: release.track_id,
  });
  const targets = rollbackTargets(list.data?.data ?? [], release, track);
  const [chosen, setChosen] = useState<string | null>(null);
  // The one that is shown is the one that is sent, so that nobody approves
  // going back to another release than they read here.
  const to = chosen ?? targets[0]?.release.tag;
  const where = track?.deploy_target ? ` on ${track.deploy_target}` : "";
  // Older releases than the page has may still be there, and the server knows.
  const none = list.data !== undefined && targets.length === 0 && !list.data.meta.has_more;

  return (
    <FormDialog
      title={`Roll back ${release.tag}${where}`}
      description="This starts the project's rollback workflow. Nothing changes before a person approves it."
      submitLabel={to ? `Roll back to ${to}` : "Roll back"}
      pendingLabel="Starting…"
      blocked={none || (!list.data && !list.error)}
      onSubmit={async () => {
        const updated = await writes.rollBack(release, to);
        const back = updated.rollbacks[0]?.to.tag ?? to;
        toast.push({ message: `Rolling back ${release.tag}${back ? ` to ${back}` : ""}.` });
      }}
      describeError={(cause) => describeRollbackError(cause, project)}
      onClose={onClose}
    >
      {targets.length > 0 ? (
        <div>
          <label htmlFor="rollback-to" className="text-sm text-fg-2">
            <Label>Go back to</Label>
          </label>
          <select
            id="rollback-to"
            value={to}
            onChange={(event) => setChosen(event.target.value)}
            className={`${INPUT_CLASS} mt-1.5 font-mono`}
          >
            {targets.map((target) => (
              <option key={target.release.id} value={target.release.tag}>
                {targetLabel(target, track?.deploy_target)}
              </option>
            ))}
          </select>
        </div>
      ) : (
        <p className="text-sm text-fg-3">
          {none
            ? "There is no earlier published release on this track to go back to."
            : list.data || list.error
              ? "Fabro goes back to what ran before, or else to the release before this one."
              : "Reading the earlier releases…"}
        </p>
      )}
      <ol className="list-decimal space-y-1 pl-5 text-sm/6 text-fg-3">
        <li>It sums up what changed between the two releases, and warns about migrations.</li>
        <li>It asks for approval on this page.</li>
        <li>
          It then runs the project's rollback command. A project without one gets a pull request that
          takes the changes out; that has to be merged, released and deployed.
        </li>
      </ol>
      <p className="text-xs/5 text-fg-3">No version and no tag is made, and none is moved.</p>
    </FormDialog>
  );
}
