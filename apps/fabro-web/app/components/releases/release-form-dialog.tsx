import { useRef, useState, type FormEvent } from "react";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type { Project, Release } from "@qltysh/fabro-api-client";

import {
  describeReleaseError,
  isReleaseActive,
  isReleasePublished,
  type ReleaseErrorView,
} from "../../lib/releases";
import { useReleaseTracks } from "../../lib/queries";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../ui";
import { ReleaseError } from "./release-error";
import { useReleaseWrites } from "./use-release-writes";

/** Plan a release, or change `release`: its version, name and target date. */
export function ReleaseFormDialog({
  project,
  release,
  track: trackId,
  suggestedVersion = "",
  onClose,
}: {
  project: Project;
  release?: Release;
  /** The track of a new release. The default one without it. */
  track?: string;
  suggestedVersion?: string;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = useReleaseWrites(project);
  const tracks = useReleaseTracks(project.id);
  const track = tracks.data?.data.find((candidate) => {
    const id = release?.track_id ?? trackId;
    return id ? candidate.id === id : candidate.is_default;
  });
  const from = tracks.data?.data.find((candidate) => candidate.id === track?.promotes_from);
  const inFlight = useRef(false);
  const [version, setVersion] = useState(release?.version ?? suggestedVersion);
  const [name, setName] = useState(release?.name ?? "");
  const [targetDate, setTargetDate] = useState(release?.target_date ?? "");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<ReleaseErrorView | null>(null);

  // The run has the version, and a published tag is never moved.
  const versionFixed =
    release !== undefined && (isReleasePublished(release) || isReleaseActive(release));
  const blocked = release !== undefined && version.trim() === "";

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || blocked) return;
    inFlight.current = true;
    setPending(true);
    setError(null);
    const details = { name: name.trim() || null, target_date: targetDate || null };
    try {
      if (release) {
        const saved = await writes.replace(release, { ...details, version: version.trim() });
        toast.push({ message: `${saved.tag} saved.` });
      } else {
        const planned = await writes.plan({
          ...details,
          ...(version.trim() ? { version: version.trim() } : {}),
          ...(trackId ? { track: trackId } : {}),
        });
        toast.push({ message: `${planned.tag} planned.` });
      }
      onClose();
    } catch (cause) {
      setError(describeReleaseError(cause, project));
    } finally {
      inFlight.current = false;
      setPending(false);
    }
  }

  return (
    <Dialog
      open
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      className="relative z-50"
    >
      <div className="fixed inset-0 bg-black/60 backdrop-blur-sm" aria-hidden="true" />
      <div className="fixed inset-0 flex items-start justify-center overflow-y-auto px-4 pt-[12vh] pb-8">
        <DialogPanel className="w-full max-w-lg rounded-lg border border-line-strong bg-panel shadow-2xl shadow-black/40">
          <form onSubmit={(event) => void submit(event)} className="px-5 py-4">
            <DialogTitle className="text-sm font-semibold text-fg">
              {release ? `Edit ${release.tag}` : "Plan a release"}
            </DialogTitle>
            <div className="mt-4 space-y-4">
              <div>
                <label htmlFor="release-version" className="text-sm text-fg-2">
                  <Label required={release !== undefined} optional={release === undefined}>
                    Version
                  </Label>
                </label>
                <input
                  id="release-version"
                  type="text"
                  value={version}
                  onChange={(event) => setVersion(event.target.value)}
                  disabled={versionFixed}
                  spellCheck={false}
                  className={`${INPUT_CLASS} mt-1.5 font-mono disabled:opacity-60`}
                />
                <p className="mt-1 text-xs/5 text-fg-3">
                  {versionFixed
                    ? "The version is fixed once the release is being cut or is published."
                    : release
                      ? "Without the tag prefix."
                      : "Without the tag prefix. Leave it empty to take the next version."}
                </p>
              </div>
              <div>
                <label htmlFor="release-name" className="text-sm text-fg-2">
                  <Label optional>Name</Label>
                </label>
                <input
                  id="release-name"
                  type="text"
                  value={name}
                  onChange={(event) => setName(event.target.value)}
                  className={`${INPUT_CLASS} mt-1.5`}
                />
              </div>
              <div>
                <label htmlFor="release-target-date" className="text-sm text-fg-2">
                  <Label optional>Target date</Label>
                </label>
                <input
                  id="release-target-date"
                  type="date"
                  value={targetDate}
                  onChange={(event) => setTargetDate(event.target.value)}
                  className={`${INPUT_CLASS} mt-1.5 scheme-dark`}
                />
                <p className="mt-1 text-xs/5 text-fg-3">
                  {track?.cut === "ask"
                    ? "On this day Fabro asks for someone to cut the release."
                    : from
                      ? `Fabro promotes the newest published ${from.name} release of this version on this day, in UTC. It then waits for approval, so nothing is published without a person.`
                      : "Fabro cuts the release on this day, in UTC. It then waits for approval, so nothing is published without a person."}
                </p>
              </div>
              {error ? <ReleaseError error={error} /> : null}
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={onClose}
                disabled={pending}
                className={SECONDARY_BUTTON_CLASS}
              >
                Cancel
              </button>
              <button type="submit" disabled={pending || blocked} className={PRIMARY_BUTTON_CLASS}>
                {pending ? "Saving…" : release ? "Save" : "Plan release"}
              </button>
            </div>
          </form>
        </DialogPanel>
      </div>
    </Dialog>
  );
}
