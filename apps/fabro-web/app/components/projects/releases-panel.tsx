import { useState } from "react";
import { useSWRConfig } from "swr";
import type {
  CreateReleaseTrackRequest,
  Project,
  ReleaseTrack,
  ReleaseTrackListResponse,
  ReleaseVersionScheme,
  TrackCut,
} from "@qltysh/fabro-api-client";

import { apiData, releasesApi } from "../../lib/api-client";
import { useMaySetIntegrationBranch } from "../../lib/flags";
import { useProjectWorkflows, useReleaseTracks } from "../../lib/queries";
import { queryKeys } from "../../lib/query-keys";
import { describeReleaseError, mutateReleaseCaches } from "../../lib/releases";
import { FormDialog } from "../releases/form-dialog";
import { Label, Panel, Row } from "../settings-panel";
import { useToast } from "../toast";
import {
  COMPACT_SECONDARY_BUTTON_CLASS,
  ConfirmDialog,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../ui";

const VERSION_SCHEMES: { value: ReleaseVersionScheme; label: string; example: string }[] = [
  { value: "semver", label: "Semantic versions", example: "1.4.0" },
  { value: "calver", label: "Calendar versions", example: "2026.12.0" },
];

const CUTS: { value: TrackCut; label: string }[] = [
  { value: "automatic", label: "Fabro cuts it" },
  { value: "ask", label: "Fabro asks someone to cut it" },
];

const CUT_HELP =
  "What happens on a planned release's target date. Either way, nothing is published before a person approves it.";

const CADENCES: { label: string; value: string }[] = [
  { label: "Mondays", value: "0 9 * * 1" },
  { label: "Second Thursday of the month", value: "0 9 * * 4#2" },
  { label: "First of the month", value: "0 9 1 * *" },
];

/** `v1.4.0`, or `v1.4.0-beta.1` with a suffix. */
function exampleTag(prefix: string, scheme: ReleaseVersionScheme, suffix: string | null): string {
  const version = VERSION_SCHEMES.find(({ value }) => value === scheme)?.example;
  return `${prefix}${version}${suffix ? `-${suffix}.1` : ""}`;
}

/** Writes to the project's tracks, which the server's answers are shown from. */
function useTrackWrites(project: Project) {
  const { mutate } = useSWRConfig();

  /** Show the tracks as `change` leaves them. */
  async function show(change: (tracks: ReleaseTrack[]) => ReleaseTrack[]) {
    await mutate(
      queryKeys.projects.releaseTracks(project.id),
      (current: ReleaseTrackListResponse | undefined) => ({ data: change(current?.data ?? []) }),
      { revalidate: false },
    );
    // Which tags are releases, and when one is due, depends on the tracks.
    mutateReleaseCaches(mutate, project.id);
  }

  return {
    create: async (request: CreateReleaseTrackRequest): Promise<ReleaseTrack> => {
      const created = await apiData(() => releasesApi.createReleaseTrack(project.id, request));
      await show((tracks) => [...tracks, created]);
      return created;
    },
    replace: async (
      track: ReleaseTrack,
      request: Parameters<typeof releasesApi.replaceReleaseTrack>[3],
    ): Promise<void> => {
      const saved = await apiData(() =>
        releasesApi.replaceReleaseTrack(project.id, track.id, `"${track.revision}"`, request),
      );
      if (saved.is_default && !track.is_default) {
        // The track that was the default changed as well, and its revision.
        await mutate(queryKeys.projects.releaseTracks(project.id));
        mutateReleaseCaches(mutate, project.id);
        return;
      }
      await show((tracks) => tracks.map((other) => (other.id === saved.id ? saved : other)));
    },
    remove: async (track: ReleaseTrack): Promise<void> => {
      await apiData(() =>
        releasesApi.deleteReleaseTrack(project.id, track.id, `"${track.revision}"`),
      );
      await show((tracks) => tracks.filter((other) => other.id !== track.id));
    },
  };
}

/** How the project tags its releases, on each of its tracks, and what cuts them. */
export function ReleasesPanel({ project }: { project: Project }) {
  const tracks = useReleaseTracks(project.id);
  const [selected, setSelected] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const all = tracks.data?.data ?? [];
  const track =
    all.find((candidate) => candidate.id === selected)
    ?? all.find((candidate) => candidate.is_default);
  if (!track) {
    return (
      <Panel title="Releases">
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          {tracks.error ? describeReleaseError(tracks.error, project).message : "Loading…"}
        </p>
      </Panel>
    );
  }
  return (
    <Panel title="Releases">
      {all.length > 1 ? (
        <div role="group" aria-label="Release track" className="flex flex-wrap gap-1.5 px-4 py-2.5">
          {all.map((candidate) => (
            <button
              key={candidate.id}
              type="button"
              aria-pressed={candidate.id === track.id}
              onClick={() => setSelected(candidate.id)}
              className={`rounded-md px-3 py-1.5 text-sm transition-colors ${
                candidate.id === track.id
                  ? "bg-overlay-strong font-medium text-fg"
                  : "text-fg-3 hover:bg-overlay hover:text-fg-2"
              }`}
            >
              {candidate.name}
            </button>
          ))}
        </div>
      ) : null}
      <TrackForm
        key={`${track.id}:${track.revision}`}
        project={project}
        track={track}
        tracks={all}
        onDeleted={() => setSelected(null)}
      />
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-3">
        <p className="min-w-0 flex-[1_1_16rem] text-xs/5 text-fg-3">
          A track is a line of releases with versions and dates of its own, such as a beta before
          each release.
        </p>
        <button
          type="button"
          onClick={() => setAdding(true)}
          className={COMPACT_SECONDARY_BUTTON_CLASS}
        >
          Add a track
        </button>
      </div>
      {adding ? (
        <AddTrackDialog
          project={project}
          tracks={all}
          onAdded={(added) => setSelected(added.id)}
          onClose={() => setAdding(false)}
        />
      ) : null}
    </Panel>
  );
}

function TrackForm({
  project,
  track,
  tracks,
  onDeleted,
}: {
  project: Project;
  track: ReleaseTrack;
  tracks: ReleaseTrack[];
  onDeleted: () => void;
}) {
  const catalog = useProjectWorkflows(project.id);
  const toast = useToast();
  const writes = useTrackWrites(project);
  const [name, setName] = useState(track.name);
  const [prefix, setPrefix] = useState(track.tag_prefix);
  const [scheme, setScheme] = useState(track.version_scheme);
  const [workflow, setWorkflow] = useState(track.workflow);
  const [cut, setCut] = useState(track.cut);
  const [cadence, setCadence] = useState(track.cadence ?? "");
  const [promotesFrom, setPromotesFrom] = useState(track.promotes_from ?? "");
  const [deployTarget, setDeployTarget] = useState(track.deploy_target ?? "");
  const [isDefault, setIsDefault] = useState(track.is_default);
  const [branch, setBranch] = useState(track.branch ?? "");
  const maySetBranch = useMaySetIntegrationBranch();
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const dirty =
    name.trim() !== track.name
    || prefix.trim() !== track.tag_prefix
    || scheme !== track.version_scheme
    || workflow !== track.workflow
    || cut !== track.cut
    || cadence.trim() !== (track.cadence ?? "")
    || promotesFrom !== (track.promotes_from ?? "")
    || deployTarget.trim() !== (track.deploy_target ?? "")
    || isDefault !== track.is_default
    || branchValue(branch, project) !== (track.branch ?? null);
  const valid = name.trim() !== "";
  const others = tracks.filter((other) => other.id !== track.id);

  const onBranch = catalog.data?.workflows.map((candidate) => candidate.slug) ?? [];
  // The saved workflow stays selectable when the branch does not have it.
  const slugs = onBranch.includes(workflow) ? onBranch : [workflow, ...onBranch];
  const missing = catalog.data != null && !onBranch.includes(workflow);

  async function save() {
    setSaving(true);
    try {
      await writes.replace(track, {
        name: name.trim(),
        tag_prefix: prefix.trim(),
        version_scheme: scheme,
        branch: branchValue(branch, project),
        workflow,
        cut,
        cadence: cadence.trim() || null,
        promotes_from: promotesFrom || null,
        deploy_target: deployTarget.trim() || null,
        ...(isDefault !== track.is_default ? { is_default: isDefault } : {}),
      });
      toast.push({ message: "Release settings saved." });
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project).message });
    } finally {
      setSaving(false);
    }
  }

  async function remove() {
    setSaving(true);
    try {
      await writes.remove(track);
      toast.push({ message: `Track ${track.name} deleted.` });
      onDeleted();
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project).message });
    } finally {
      setSaving(false);
      setDeleting(false);
    }
  }

  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (dirty && valid && !saving) void save();
      }}
      className="divide-y divide-line"
    >
      <Row title="Name" help="What this line of releases is called.">
        <input
          type="text"
          aria-label="Release line name"
          value={name}
          onChange={(event) => setName(event.target.value)}
          className={INPUT_CLASS}
        />
      </Row>
      <Row
        title="Tag prefix"
        help="Comes before the version in a tag. Tags with another prefix are not listed as releases."
      >
        <input
          type="text"
          aria-label="Tag prefix"
          value={prefix}
          onChange={(event) => setPrefix(event.target.value)}
          spellCheck={false}
          className={`${INPUT_CLASS} font-mono`}
        />
        <p className="mt-1 text-xs text-fg-3">
          Tags look like{" "}
          <span className="font-mono">{exampleTag(prefix.trim(), scheme, track.suffix)}</span>.
        </p>
      </Row>
      {track.suffix ? (
        <Row
          title="Suffix"
          help="Tells this track's tags apart. It cannot change, because the tags are already named after it."
        >
          <span className="font-mono text-xs">{track.suffix}</span>
        </Row>
      ) : null}
      <Row title="Version scheme" help="Used to suggest the next version and to read existing tags.">
        <select
          aria-label="Version scheme"
          value={scheme}
          onChange={(event) => setScheme(event.target.value as ReleaseVersionScheme)}
          className={INPUT_CLASS}
        >
          {VERSION_SCHEMES.map(({ value, label, example }) => (
            <option key={value} value={value}>
              {label} ({example})
            </option>
          ))}
        </select>
      </Row>
      {maySetBranch ? (
        <Row title="Integration branch" help={INTEGRATION_BRANCH_HELP}>
          <BranchInput project={project} value={branch} onChange={setBranch} />
        </Row>
      ) : track.branch ? (
        <Row title="Integration branch" help={INTEGRATION_BRANCH_HELP}>
          <span className="font-mono text-xs">{track.branch}</span>
        </Row>
      ) : null}
      <Row title="Workflow" help="The workflow that checks, documents and publishes a release.">
        <select
          aria-label="Release workflow"
          value={workflow}
          onChange={(event) => setWorkflow(event.target.value)}
          className={`${INPUT_CLASS} font-mono`}
        >
          {slugs.map((slug) => (
            <option key={slug} value={slug}>
              {slug}
            </option>
          ))}
        </select>
        {missing ? (
          <p className="mt-1 text-xs/5 text-amber">
            Not on {catalog.data?.branch}. Add it with{" "}
            <span className="font-mono">fabro repo init --pack sdlc</span> and merge the result, or
            choose another workflow.
          </p>
        ) : null}
      </Row>
      <Row title="On the target date" help={CUT_HELP}>
        <CutSelect value={cut} onChange={setCut} />
      </Row>
      <Row
        title="Cadence"
        help="Plans the next release when one is published. A cron expression in UTC. Empty for none, and the first release is planned by hand."
      >
        <CadenceInput value={cadence} onChange={setCadence} />
      </Row>
      <Row title="Deploy target" help={DEPLOY_TARGET_HELP}>
        <DeployTargetInput value={deployTarget} onChange={setDeployTarget} />
      </Row>
      {others.length > 0 ? (
        <>
          <Row
            title="Promotes from"
            help="Releases of this track are then cut from a published release of that one, at the same commit, with a full check and an approval of their own. Cutting from the branch instead has to be chosen on purpose."
          >
            <select
              aria-label="Promotes from"
              value={promotesFrom}
              onChange={(event) => setPromotesFrom(event.target.value)}
              className={INPUT_CLASS}
            >
              <option value="">None, cut from the branch</option>
              {others.map((other) => (
                <option key={other.id} value={other.id}>
                  {other.name}
                </option>
              ))}
            </select>
          </Row>
          <Row title="Default track" help="The one the Releases tab opens with.">
            {track.is_default ? (
              <span className="text-fg-3">Yes. To change it, make another track the default.</span>
            ) : (
              <label className="flex items-center gap-2 text-fg-2">
                <input
                  type="checkbox"
                  aria-label="Make this the default track"
                  checked={isDefault}
                  onChange={(event) => setIsDefault(event.target.checked)}
                  className="size-4 accent-teal-500"
                />
                Make this the default track
              </label>
            )}
          </Row>
        </>
      ) : null}
      <div className="flex flex-wrap items-center justify-end gap-2 px-4 py-3">
        {others.length > 0 ? (
          <button
            type="button"
            disabled={saving || track.is_default}
            title={
              track.is_default
                ? "The default track can't be deleted. Make another track the default first."
                : undefined
            }
            onClick={() => setDeleting(true)}
            className={`${SECONDARY_BUTTON_CLASS} text-coral`}
          >
            Delete track
          </button>
        ) : null}
        <button type="submit" disabled={!dirty || !valid || saving} className={PRIMARY_BUTTON_CLASS}>
          {saving ? "Saving…" : "Save"}
        </button>
      </div>
      <ConfirmDialog
        open={deleting}
        title={`Delete the track ${track.name}?`}
        description="Its tags and GitHub Releases stay on GitHub, and are listed as other tags. A track with a planned release or a run in progress can't be deleted."
        confirmLabel="Delete track"
        pendingLabel="Deleting…"
        pending={saving}
        onConfirm={() => void remove()}
        onCancel={() => setDeleting(false)}
      />
    </form>
  );
}

const INTEGRATION_BRANCH_HELP =
  "A standing branch this track's releases are cut from, such as next, instead of the default branch. Empty to cut from the default branch.";

/** The branch as it is sent: `null` for the project's default branch. */
function branchValue(value: string, project: Project): string | null {
  const branch = value.trim();
  return branch === "" || branch === project.default_branch ? null : branch;
}

/** A track's integration branch, and what it costs. */
function BranchInput({
  project,
  value,
  onChange,
}: {
  project: Project;
  value: string;
  onChange: (next: string) => void;
}) {
  const main = project.default_branch;
  return (
    <>
      <input
        type="text"
        aria-label="Integration branch"
        value={value}
        placeholder={main}
        spellCheck={false}
        autoCapitalize="none"
        onChange={(event) => onChange(event.target.value)}
        className={`${INPUT_CLASS} font-mono`}
      />
      <p className="mt-1 text-xs/5 text-fg-3">
        Fabro creates it from <span className="font-mono">{main}</span> when it is saved, if
        GitHub does not have it. It costs three things:
      </p>
      <ul className="mt-1 list-disc space-y-1 pl-4 text-xs/5 text-fg-3">
        <li>
          <span className="font-mono">{main}</span> no longer has everything that is merged: a run
          started from it does not see work waiting on the integration branch. Each release lands
          on it by a pull request that someone merges, with a merge commit.
        </li>
        <li>
          The two branches drift apart. Work merged into{" "}
          <span className="font-mono">{main}</span> directly is not released, and makes the next
          landing conflict.
        </li>
        <li>
          Pull requests have to target the integration branch. Runs for planned items do; one
          merged into <span className="font-mono">{main}</span> is listed on the release as
          merged into the wrong branch.
        </li>
      </ul>
    </>
  );
}

function CutSelect({
  id,
  value,
  onChange,
}: {
  id?: string;
  value: TrackCut;
  onChange: (next: TrackCut) => void;
}) {
  return (
    <select
      id={id}
      aria-label="On the target date"
      value={value}
      onChange={(event) => onChange(event.target.value as TrackCut)}
      className={INPUT_CLASS}
    >
      {CUTS.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
}

const DEPLOY_TARGET_HELP =
  "The name of the GitHub environment this track deploys to. The release that runs there is shown as Deployed. Fabro reads this from GitHub and does not deploy. Empty for none.";

function DeployTargetInput({
  id,
  value,
  onChange,
}: {
  id?: string;
  value: string;
  onChange: (next: string) => void;
}) {
  return (
    <input
      id={id}
      type="text"
      aria-label="Deploy target"
      value={value}
      placeholder="production"
      spellCheck={false}
      autoCapitalize="none"
      onChange={(event) => onChange(event.target.value)}
      className={`${INPUT_CLASS} font-mono`}
    />
  );
}

function CadenceInput({
  id,
  value,
  onChange,
}: {
  id?: string;
  value: string;
  onChange: (next: string) => void;
}) {
  return (
    <>
      <input
        id={id}
        type="text"
        aria-label="Cadence"
        value={value}
        placeholder="0 9 * * 4#2"
        spellCheck={false}
        onChange={(event) => onChange(event.target.value)}
        className={`${INPUT_CLASS} font-mono`}
      />
      <div className="mt-2 flex flex-wrap gap-1.5">
        {CADENCES.map((preset) => (
          <button
            key={preset.value}
            type="button"
            aria-pressed={value.trim() === preset.value}
            onClick={() => onChange(preset.value)}
            className={`rounded-md border px-2 py-0.5 text-xs transition-colors ${
              value.trim() === preset.value
                ? "border-teal-500 text-fg"
                : "border-line text-fg-3 hover:bg-overlay hover:text-fg-2"
            }`}
          >
            {preset.label}
          </button>
        ))}
      </div>
    </>
  );
}

const SUFFIX_PATTERN = /^[a-z]{1,20}$/;

/** A track with a suffix. Its other settings start as the default track's. */
function AddTrackDialog({
  project,
  tracks,
  onAdded,
  onClose,
}: {
  project: Project;
  tracks: ReleaseTrack[];
  onAdded: (track: ReleaseTrack) => void;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = useTrackWrites(project);
  const model = tracks.find((track) => track.is_default) ?? tracks[0];
  const [name, setName] = useState("");
  const [suffix, setSuffix] = useState("");
  const [cut, setCut] = useState<TrackCut>("automatic");
  const [cadence, setCadence] = useState("");
  const [deployTarget, setDeployTarget] = useState("");
  const identifier = suffix.trim();
  const invalid = identifier !== "" && !SUFFIX_PATTERN.test(identifier);

  return (
    <FormDialog
      title="Add a release track"
      description="Its releases are GitHub prereleases, with a suffix after the version."
      submitLabel="Add track"
      pendingLabel="Adding…"
      blocked={name.trim() === "" || identifier === "" || invalid}
      onSubmit={async () => {
        const added = await writes.create({
          name: name.trim(),
          suffix: identifier,
          tag_prefix: model.tag_prefix,
          version_scheme: model.version_scheme,
          workflow: model.workflow,
          cut,
          cadence: cadence.trim() || null,
          deploy_target: deployTarget.trim() || null,
        });
        toast.push({ message: `Track ${added.name} added.` });
        onAdded(added);
      }}
      describeError={(cause) => describeReleaseError(cause, project)}
      onClose={onClose}
    >
      <div>
        <label htmlFor="track-name" className="text-sm text-fg-2">
          <Label required>Name</Label>
        </label>
        <input
          id="track-name"
          type="text"
          value={name}
          placeholder="Beta"
          onChange={(event) => setName(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5`}
        />
      </div>
      <div>
        <label htmlFor="track-suffix" className="text-sm text-fg-2">
          <Label required>Suffix</Label>
        </label>
        <input
          id="track-suffix"
          type="text"
          value={suffix}
          placeholder="beta"
          spellCheck={false}
          autoCapitalize="none"
          aria-invalid={invalid || undefined}
          onChange={(event) => setSuffix(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5 font-mono`}
        />
        <p className={`mt-1 text-xs/5 ${invalid ? "text-coral" : "text-fg-3"}`}>
          {invalid ? (
            "Use 1 to 20 lowercase letters."
          ) : (
            <>
              Tags look like{" "}
              <span className="font-mono">
                {exampleTag(model.tag_prefix, model.version_scheme, identifier || "beta")}
              </span>
              . Tags that already do become this track's history. It cannot change later.
            </>
          )}
        </p>
      </div>
      <div>
        <label htmlFor="track-cut" className="text-sm text-fg-2">
          On the target date
        </label>
        <div className="mt-1.5">
          <CutSelect id="track-cut" value={cut} onChange={setCut} />
        </div>
      </div>
      <div>
        <label htmlFor="track-cadence" className="text-sm text-fg-2">
          <Label optional>Cadence</Label>
        </label>
        <div className="mt-1.5">
          <CadenceInput id="track-cadence" value={cadence} onChange={setCadence} />
        </div>
        <p className="mt-1 text-xs/5 text-fg-3">
          A cron expression in UTC. The next release is planned by it when one is published.
        </p>
      </div>
      <div>
        <label htmlFor="track-deploy-target" className="text-sm text-fg-2">
          <Label optional>Deploy target</Label>
        </label>
        <div className="mt-1.5">
          <DeployTargetInput
            id="track-deploy-target"
            value={deployTarget}
            onChange={setDeployTarget}
          />
        </div>
        <p className="mt-1 text-xs/5 text-fg-3">
          The GitHub environment its releases are deployed to, such as staging.
        </p>
      </div>
    </FormDialog>
  );
}
