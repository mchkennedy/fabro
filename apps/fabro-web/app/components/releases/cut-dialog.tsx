import { useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type { Project, Release, UntrackedTag } from "@qltysh/fabro-api-client";

import {
  describeReleaseError,
  formatReleaseDate,
  releasePath,
  RELEASES_PAGE_SIZE,
  type ReleaseErrorView,
} from "../../lib/releases";
import { useReleases, useUnreleased } from "../../lib/queries";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../ui";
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
  onClose,
}: {
  project: Project;
  releases: Release[];
  suggestedVersion?: string;
  /** The track of a new release. The default one without it. */
  track?: string;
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
  const first = useFirstBase(project, releases[0]?.track_id ?? track);

  const existing = planned ?? releases.find((release) => release.id === chosen);
  const label = existing?.tag ?? version.trim();
  const blocked = !existing && version.trim() === "";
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
      const cut = await writes.cut(release, baseTag || undefined);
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
            </DialogTitle>
            <p className="mt-1 text-sm/6 text-fg-3">
              This starts a run on the newest commit of{" "}
              <span className="font-mono text-xs">{project.default_branch}</span>. It checks the
              commit, drafts the release notes and then asks for approval. Nothing is published
              before a person approves.
            </p>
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
              {first ? (
                <div>
                  <label htmlFor="cut-base" className="text-sm text-fg-2">
                    <Label optional>Changes since</Label>
                  </label>
                  <select
                    id="cut-base"
                    value={baseTag}
                    onChange={(event) => setBaseTag(event.target.value)}
                    disabled={pending}
                    className={`${INPUT_CLASS} mt-1.5 font-mono`}
                  >
                    <option value="">The start of the repository</option>
                    {first.map((tag) => (
                      <option key={tag.name} value={tag.name}>
                        {tag.name}
                      </option>
                    ))}
                  </select>
                  <p className="mt-1 text-xs/5 text-fg-3">
                    No earlier tag fits this project's tag prefix and version scheme. Choose the tag
                    of the last release, so that only what came after it is in the notes.
                  </p>
                </div>
              ) : null}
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

/**
 * The tags a track's first release can follow, when the repository has tags
 * and none of them is a release of the track. Null when there is no choice.
 */
function useFirstBase(project: Project, track: string | undefined): UntrackedTag[] | null {
  const unreleased = useUnreleased(project.id, track);
  const releases = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: 0, track });
  const tags = releases.data?.untracked_tags.data ?? [];
  return unreleased.data?.base_tag === null && tags.length > 0 ? tags : null;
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
