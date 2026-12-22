import { useState } from "react";
import { useNavigate } from "react-router";
import type { Project, Release, ReleaseTrack } from "@qltysh/fabro-api-client";

import { describePromotionError, releasePath } from "../../lib/releases";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS } from "../ui";
import { BaseTagField } from "./base-tag-field";
import { FormDialog } from "./form-dialog";
import { useReleaseWrites } from "./use-release-writes";

/**
 * Cut a release of another track from the published release `candidate`.
 * `targets` are the tracks it can go to, by id; `tracks` has their names.
 */
export function PromoteDialog({
  project,
  candidate,
  targets,
  tracks,
  onClose,
}: {
  project: Project;
  candidate: Pick<Release, "id" | "tag">;
  targets: string[];
  tracks: readonly ReleaseTrack[];
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const toast = useToast();
  const writes = useReleaseWrites(project);
  const several = targets.length > 1;
  const [target, setTarget] = useState(several ? "" : (targets[0] ?? ""));
  const [baseTag, setBaseTag] = useState("");
  const nameOf = (id: string) => tracks.find((track) => track.id === id)?.name ?? id;

  return (
    <FormDialog
      title={`Promote ${candidate.tag}${several ? "" : ` to ${nameOf(target)}`}`}
      description={
        <>
          This cuts a release {several ? "on another track" : `on the ${nameOf(target)} track`} at the
          commit of <span className="font-mono text-xs">{candidate.tag}</span>. The release run
          verifies that commit in full, drafts new release notes and asks for approval again: nothing
          of the earlier approval is reused. Nothing is published before a person approves.
        </>
      }
      submitLabel="Promote"
      pendingLabel="Promoting…"
      blocked={target === ""}
      onSubmit={async () => {
        const cut = await writes.promote(candidate, target, baseTag || undefined);
        toast.push({ message: `Cutting ${cut.tag} from ${candidate.tag}.` });
        void navigate(releasePath(project, cut));
      }}
      describeError={(cause) => describePromotionError(cause, project, candidate)}
      onClose={onClose}
    >
      {several ? (
        <div>
          <label htmlFor="promote-track" className="text-sm text-fg-2">
            <Label required>Track</Label>
          </label>
          <select
            id="promote-track"
            value={target}
            onChange={(event) => {
              setTarget(event.target.value);
              setBaseTag("");
            }}
            className={`${INPUT_CLASS} mt-1.5`}
          >
            <option value="" disabled>
              Choose a track
            </option>
            {targets.map((id) => (
              <option key={id} value={id}>
                {nameOf(id)}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      {target ? (
        <BaseTagField project={project} track={target} value={baseTag} onChange={setBaseTag} />
      ) : null}
    </FormDialog>
  );
}
