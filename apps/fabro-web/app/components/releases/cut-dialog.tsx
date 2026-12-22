import { useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type { Project, Release } from "@qltysh/fabro-api-client";

import {
  describeReleaseError,
  formatReleaseDate,
  releasePath,
  type ReleaseErrorView,
} from "../../lib/releases";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../ui";
import { BaseTagField } from "./base-tag-field";
import { ReleaseError } from "./release-error";
import { useReleaseWrites } from "./use-release-writes";

/** The choice that makes a release instead of cutting a planned one. */
const NEW = "";

/**
 * Cut a release: one of `releases`, or a new one when `suggestedVersion` is
 * given. A new release is planned first and then cut. When only the cut is
 * refused the planned release stays, and trying again cuts that one.
 */
export function CutDialog({
  project,
  releases,
  suggestedVersion,
  track,
  promotesFrom,
  onClose,
}: {
  project: Project;
  releases: Release[];
  suggestedVersion?: string;
  /** The track of a new release. The default one without it. */
  track?: string;
  /**
   * The name of the track whose releases are promoted to this one. The cut
   * then skips them, on purpose.
   */
  promotesFrom?: string;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const toast = useToast();
  const writes = useReleaseWrites(project);
  const inFlight = useRef(false);
  const [chosen, setChosen] = useState(releases[0]?.id ?? NEW);
  const [version, setVersion] = useState(suggestedVersion ?? "");
  const [planned, setPlanned] = useState<Release | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<ReleaseErrorView | null>(null);

  const [baseTag, setBaseTag] = useState("");

  const existing = planned ?? releases.find((release) => release.id === chosen);
  const label = existing?.tag ?? version.trim();
  const blocked = !existing && version.trim() === "";
  // A failed promotion is cut again from the same candidate.
  const candidate = promotesFrom ? null : (existing?.promoted_from ?? null);
  const choosing = suggestedVersion !== undefined && releases.length > 0;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || blocked) return;
    inFlight.current = true;
    setPending(true);
    setError(null);
    let release = existing;
    try {
      if (!release) {
        release = await writes.plan({
          version: version.trim(),
          ...(track ? { track } : {}),
        });
        setPlanned(release);
      }
      const cut = await writes.cut(release, {
        baseTag: baseTag || undefined,
        fromBranch: promotesFrom !== undefined,
      });
      toast.push({ message: `Cutting ${cut.tag}.` });
      onClose();
      void navigate(releasePath(project, cut));
    } catch (cause) {
      setError(describeReleaseError(cause, project, release));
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
              {choosing || !existing ? "Cut a release" : `Cut ${existing.tag}`}
              {promotesFrom ? " from the branch" : ""}
            </DialogTitle>
            <p className="mt-1 text-sm/6 text-fg-3">
              {candidate ? (
                <>
                  This starts a run on the commit of{" "}
                  <span className="font-mono text-xs">{candidate.tag}</span> again.
                </>
              ) : (
                <>
                  This starts a run on the newest commit of{" "}
                  <span className="font-mono text-xs">{project.default_branch}</span>.
                </>
              )}{" "}
              It checks the
              commit, drafts the release notes and then asks for approval. Nothing is published
              before a person approves.
            </p>
            {promotesFrom ? (
              <p className="mt-3 rounded-md bg-amber/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-amber/40">
                This skips {promotesFrom}. What is on the branch now has not been released there, so
                nobody has tried it. Use it for a fix that can't wait.
              </p>
            ) : null}
            <div className="mt-4 space-y-4">
              {choosing && !planned ? (
                <fieldset disabled={pending} className="space-y-2">
                  <legend className="mb-2 text-sm text-fg-2">Release</legend>
                  {releases.map((release) => (
                    <Choice
                      key={release.id}
                      checked={chosen === release.id}
                      onChange={() => setChosen(release.id)}
                      title={release.tag}
                      detail={[
                        release.name,
                        release.status === "failed" ? "failed before" : "planned",
                        release.target_date ? formatReleaseDate(release.target_date) : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    />
                  ))}
                  <Choice
                    checked={chosen === NEW}
                    onChange={() => setChosen(NEW)}
                    title="A new release"
                  />
                </fieldset>
              ) : null}
              {!existing ? (
                <div>
                  <label htmlFor="cut-version" className="text-sm text-fg-2">
                    <Label required>Version</Label>
                  </label>
                  <input
                    id="cut-version"
                    type="text"
                    value={version}
                    onChange={(event) => setVersion(event.target.value)}
                    disabled={pending}
                    spellCheck={false}
                    className={`${INPUT_CLASS} mt-1.5 font-mono`}
                  />
                  <p className="mt-1 text-xs/5 text-fg-3">Without the tag prefix.</p>
                </div>
              ) : null}
              <BaseTagField
                project={project}
                track={releases[0]?.track_id ?? track}
                value={baseTag}
                disabled={pending}
                onChange={setBaseTag}
              />
              {planned && error ? (
                <p className="text-sm text-fg-3">
                  {planned.tag} is planned, but it was not cut. You can try again here, or cut it
                  later from the Releases tab.
                </p>
              ) : null}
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
                {pending ? "Cutting…" : `Cut ${label}`.trim()}
              </button>
            </div>
          </form>
        </DialogPanel>
      </div>
    </Dialog>
  );
}

function Choice({
  checked,
  onChange,
  title,
  detail,
}: {
  checked: boolean;
  onChange: () => void;
  title: string;
  detail?: string;
}) {
  return (
    <label className="flex cursor-pointer items-center gap-3 rounded-lg bg-panel-alt px-3.5 py-2.5 text-sm outline-1 -outline-offset-1 outline-white/10 has-checked:outline-teal-500">
      <input
        type="radio"
        name="cut-release"
        aria-label={title}
        checked={checked}
        onChange={onChange}
        className="accent-teal-500"
      />
      <span className="text-fg-2">{title}</span>
      {detail ? <span className="min-w-0 truncate text-xs text-fg-3">{detail}</span> : null}
    </label>
  );
}
