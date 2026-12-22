import type { Project, UntrackedTag } from "@qltysh/fabro-api-client";

import { useReleases, useUnreleased } from "../../lib/queries";
import { RELEASES_PAGE_SIZE } from "../../lib/releases";
import { Label } from "../settings-panel";
import { INPUT_CLASS } from "../ui";

/**
 * The tag a track's first release follows. Shown only when the repository has
 * tags and none of them is a release of `track`; there is no choice otherwise.
 */
export function BaseTagField({
  project,
  track,
  value,
  disabled = false,
  onChange,
}: {
  project: Project;
  /** The default track without it. */
  track?: string;
  value: string;
  disabled?: boolean;
  onChange: (tag: string) => void;
}) {
  const tags = useFirstBase(project, track);
  if (!tags) return null;
  return (
    <div>
      <label htmlFor="cut-base" className="text-sm text-fg-2">
        <Label optional>Changes since</Label>
      </label>
      <select
        id="cut-base"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        disabled={disabled}
        className={`${INPUT_CLASS} mt-1.5 font-mono`}
      >
        <option value="">The start of the repository</option>
        {tags.map((tag) => (
          <option key={tag.name} value={tag.name}>
            {tag.name}
          </option>
        ))}
      </select>
      <p className="mt-1 text-xs/5 text-fg-3">
        No earlier tag fits this project's tag prefix and version scheme. Choose the tag of the last
        release, so that only what came after it is in the notes.
      </p>
    </div>
  );
}

function useFirstBase(project: Project, track: string | undefined): UntrackedTag[] | null {
  const unreleased = useUnreleased(project.id, track);
  const releases = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: 0, track });
  const tags = releases.data?.untracked_tags.data ?? [];
  return unreleased.data?.base_tag === null && tags.length > 0 ? tags : null;
}
