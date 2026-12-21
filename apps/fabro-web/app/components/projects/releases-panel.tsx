import { useState } from "react";
import { useSWRConfig } from "swr";
import type { Project, ReleaseTrack, ReleaseVersionScheme } from "@qltysh/fabro-api-client";

import { apiData, releasesApi } from "../../lib/api-client";
import { useProjectWorkflows, useReleaseTracks } from "../../lib/queries";
import { queryKeys } from "../../lib/query-keys";
import { describeReleaseError, mutateReleaseCaches } from "../../lib/releases";
import { Panel, Row } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS, PRIMARY_BUTTON_CLASS } from "../ui";

const VERSION_SCHEMES: { value: ReleaseVersionScheme; label: string; example: string }[] = [
  { value: "semver", label: "Semantic versions", example: "1.4.0" },
  { value: "calver", label: "Calendar versions", example: "2026.12.0" },
];

/** How the project tags its releases, and the workflow that cuts them. */
export function ReleasesPanel({ project }: { project: Project }) {
  const tracks = useReleaseTracks(project.id);
  const track = tracks.data?.data.find((candidate) => candidate.is_default);
  if (track) return <TrackForm key={track.revision} project={project} track={track} />;
  return (
    <Panel title="Releases">
      <p className="px-4 py-3.5 text-sm text-fg-muted">
        {tracks.error ? describeReleaseError(tracks.error, project).message : "Loading…"}
      </p>
    </Panel>
  );
}

function TrackForm({ project, track }: { project: Project; track: ReleaseTrack }) {
  const catalog = useProjectWorkflows(project.id);
  const toast = useToast();
  const { mutate } = useSWRConfig();
  const [name, setName] = useState(track.name);
  const [prefix, setPrefix] = useState(track.tag_prefix);
  const [scheme, setScheme] = useState(track.version_scheme);
  const [workflow, setWorkflow] = useState(track.workflow);
  const [saving, setSaving] = useState(false);
  const dirty =
    name.trim() !== track.name
    || prefix.trim() !== track.tag_prefix
    || scheme !== track.version_scheme
    || workflow !== track.workflow;
  const valid = name.trim() !== "";

  const onBranch = catalog.data?.workflows.map((candidate) => candidate.slug) ?? [];
  // The saved workflow stays selectable when the branch does not have it.
  const slugs = onBranch.includes(workflow) ? onBranch : [workflow, ...onBranch];
  const missing = catalog.data != null && !onBranch.includes(workflow);
  const example = VERSION_SCHEMES.find((candidate) => candidate.value === scheme)?.example;

  async function save() {
    setSaving(true);
    try {
      const saved = await apiData(() =>
        releasesApi.replaceReleaseTrack(project.id, track.id, `"${track.revision}"`, {
          name: name.trim(),
          tag_prefix: prefix.trim(),
          version_scheme: scheme,
          branch: track.branch,
          workflow,
        }),
      );
      await mutate(
        queryKeys.projects.releaseTracks(project.id),
        (current: { data: ReleaseTrack[] } | undefined) => ({
          data: (current?.data ?? [track]).map((other) => (other.id === saved.id ? saved : other)),
        }),
        { revalidate: false },
      );
      // Which tags are releases depends on the prefix and the scheme.
      mutateReleaseCaches(mutate, project.id);
      toast.push({ message: "Release settings saved." });
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project).message });
    } finally {
      setSaving(false);
    }
  }

  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (dirty && valid && !saving) void save();
      }}
    >
      <Panel title="Releases">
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
            <span className="font-mono">
              {prefix.trim()}
              {example}
            </span>
            .
          </p>
        </Row>
        <Row title="Version scheme" help="Used to suggest the next version and to read existing tags.">
          <select
            aria-label="Version scheme"
            value={scheme}
            onChange={(event) => setScheme(event.target.value as ReleaseVersionScheme)}
            className={INPUT_CLASS}
          >
            {VERSION_SCHEMES.map(({ value, label, example: version }) => (
              <option key={value} value={value}>
                {label} ({version})
              </option>
            ))}
          </select>
        </Row>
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
        <div className="flex justify-end px-4 py-3">
          <button type="submit" disabled={!dirty || !valid || saving} className={PRIMARY_BUTTON_CLASS}>
            {saving ? "Saving…" : "Save"}
          </button>
        </div>
      </Panel>
    </form>
  );
}
