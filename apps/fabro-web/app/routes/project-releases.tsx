import { useState } from "react";
import { Link } from "react-router";
import { ArrowPathIcon, TagIcon } from "@heroicons/react/24/outline";
import type { PaginatedReleaseList, Project, Release, UntrackedTags } from "@qltysh/fabro-api-client";

import { ProjectHeader, ProjectPage } from "../components/projects/project-page";
import { ChangesList, changesSummary } from "../components/releases/changes-list";
import { CutDialog } from "../components/releases/cut-dialog";
import { ReleaseError } from "../components/releases/release-error";
import { ReleaseFormDialog } from "../components/releases/release-form-dialog";
import {
  releaseDetail,
  ReleaseStatusLabel,
  TargetDate,
} from "../components/releases/release-status";
import { Panel } from "../components/settings-panel";
import { EmptyState } from "../components/state";
import { useToast } from "../components/toast";
import {
  COMPACT_SECONDARY_BUTTON_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { apiData, releasesApi } from "../lib/api-client";
import { plural } from "../lib/plural";
import { useReleases, useUnreleased } from "../lib/queries";
import { useReleaseEvents } from "../lib/release-events";
import {
  activeRunIds,
  canCutRelease,
  commitUrl,
  describeReleaseError,
  formatReleaseDate,
  isReleaseOpen,
  releasePath,
  RELEASES_PAGE_SIZE,
} from "../lib/releases";

export const handle = { hideHeader: true, wide: true };

export function meta() {
  return [{ title: "Releases — Fabro" }];
}

export default function ProjectReleases() {
  return <ProjectPage>{(project) => <Releases key={project.id} project={project} />}</ProjectPage>;
}

function Releases({ project }: { project: Project }) {
  const unreleased = useUnreleased(project.id);
  // The first page has the open releases, whatever page of history is shown.
  const first = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: 0 });
  const toast = useToast();
  const [page, setPage] = useState(0);
  const [refreshing, setRefreshing] = useState(false);
  const [cutting, setCutting] = useState(false);
  const [planning, setPlanning] = useState(false);
  const releases = first.data?.data ?? [];
  const open = releases.filter(isReleaseOpen);
  const suggestedVersion = unreleased.data?.suggested_version;
  useReleaseEvents(project.id, activeRunIds(releases));

  async function refresh() {
    setRefreshing(true);
    try {
      // The refresh makes the server read GitHub again; the list then follows.
      await unreleased.mutate(
        apiData(() => releasesApi.getUnreleasedChanges(project.id, undefined, true)),
        { revalidate: false },
      );
      await first.mutate();
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project).message });
    } finally {
      setRefreshing(false);
    }
  }

  return (
    <div className="space-y-6">
      <ProjectHeader project={project} tab="releases" />
      <UnreleasedPanel
        project={project}
        unreleased={unreleased}
        refreshing={refreshing}
        onRefresh={() => void refresh()}
        onCut={() => setCutting(true)}
      />
      {!first.data ? (
        <Panel title="Releases">
          {first.error ? (
            <div className="px-4 py-3.5">
              <ReleaseError error={describeReleaseError(first.error, project)} />
            </div>
          ) : (
            <p className="px-4 py-3.5 text-sm text-fg-muted">Reading releases…</p>
          )}
        </Panel>
      ) : (
        <>
          <OpenReleasesPanel project={project} releases={open} onPlan={() => setPlanning(true)} />
          {releases.length === 0 ? (
            <EmptyState
              icon={TagIcon}
              title="Nothing released yet"
              description="Published releases are listed here, including those made on GitHub or by CI. Cut the first one from the changes above."
            />
          ) : (
            <History project={project} first={first.data} page={page} onPageChange={setPage} />
          )}
          <UntrackedTagsNote project={project} tags={first.data.untracked_tags} />
        </>
      )}
      {cutting && suggestedVersion !== undefined ? (
        <CutDialog
          project={project}
          releases={open.filter(canCutRelease)}
          suggestedVersion={suggestedVersion}
          onClose={() => setCutting(false)}
        />
      ) : null}
      {planning ? (
        <ReleaseFormDialog
          project={project}
          suggestedVersion={suggestedVersion}
          onClose={() => setPlanning(false)}
        />
      ) : null}
    </div>
  );
}

function UnreleasedPanel({
  project,
  unreleased,
  refreshing,
  onRefresh,
  onCut,
}: {
  project: Project;
  unreleased: ReturnType<typeof useUnreleased>;
  refreshing: boolean;
  onRefresh: () => void;
  onCut: () => void;
}) {
  const data = unreleased.data;
  const empty = data !== undefined && data.changes.data.length === 0;
  return (
    <Panel title="Unreleased">
      {!data ? (
        unreleased.error ? (
          <div className="px-4 py-3.5">
            <ReleaseError error={describeReleaseError(unreleased.error, project)} />
          </div>
        ) : (
          <p className="px-4 py-3.5 text-sm text-fg-muted">Reading what has merged…</p>
        )
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-x-6 gap-y-3 px-4 py-3.5">
            <div className="min-w-0 flex-[1_1_18rem]">
              <p className="text-sm font-medium text-fg">{changesSummary(data.changes)}</p>
              <p className="mt-0.5 text-xs text-fg-3">
                {data.base_tag ? (
                  <>
                    On <span className="font-mono">{data.branch}</span> since{" "}
                    <span className="font-mono">{data.base_tag}</span>.
                  </>
                ) : (
                  <>
                    Everything on <span className="font-mono">{data.branch}</span>, since there is
                    no earlier release.
                  </>
                )}{" "}
                Suggested version <span className="font-mono">{data.suggested_version}</span>.
              </p>
            </div>
            <button
              type="button"
              onClick={onCut}
              disabled={empty}
              title={empty ? "There is nothing new to release." : undefined}
              className={PRIMARY_BUTTON_CLASS}
            >
              Cut release
            </button>
          </div>
          <ChangesList project={project} changes={data.changes} />
        </>
      )}
      <div className="flex items-center justify-between gap-4 px-4 py-2.5 text-xs text-fg-muted">
        <span>
          {data?.head_commit ? (
            <>
              Read from <span className="font-mono">{data.branch}</span> at{" "}
              <span className="font-mono">{data.head_commit.slice(0, 7)}</span>
            </>
          ) : null}
        </span>
        <button
          type="button"
          onClick={onRefresh}
          disabled={refreshing}
          className="inline-flex items-center gap-1 hover:text-fg-2 disabled:opacity-60"
        >
          <ArrowPathIcon
            className={`size-3.5 ${refreshing ? "animate-spin [animation-duration:450ms]" : ""}`}
            aria-hidden="true"
          />
          Refresh
        </button>
      </div>
    </Panel>
  );
}

function OpenReleasesPanel({
  project,
  releases,
  onPlan,
}: {
  project: Project;
  releases: Release[];
  onPlan: () => void;
}) {
  return (
    <Panel title="Planned and open">
      {releases.map((release) => (
        <OpenReleaseRow key={release.id} project={project} release={release} />
      ))}
      <div className="flex items-center justify-between gap-4 px-4 py-3">
        <span className="text-sm text-fg-muted">
          {releases.length === 0 ? "No release is planned." : ""}
        </span>
        <button type="button" onClick={onPlan} className={COMPACT_SECONDARY_BUTTON_CLASS}>
          Plan a release
        </button>
      </div>
    </Panel>
  );
}

function OpenReleaseRow({ project, release }: { project: Project; release: Release }) {
  const detail = releaseDetail(release);
  return (
    <Link
      to={releasePath(project, release)}
      className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 text-sm transition-colors hover:bg-overlay"
    >
      <span className="w-24 shrink-0 truncate font-mono text-fg-2">{release.tag}</span>
      <span className="min-w-0 flex-[1_1_12rem]">
        <span className="block truncate text-fg-2">{release.name ?? `Release ${release.version}`}</span>
        {detail ? <span className="block truncate text-xs text-fg-3">{detail}</span> : null}
      </span>
      <ReleaseStatusLabel status={release.status} className="w-36 shrink-0" />
      <span className="w-40 shrink-0 text-xs text-fg-3 sm:text-right">
        <TargetDate release={release} />
      </span>
    </Link>
  );
}

function History({
  project,
  first,
  page,
  onPageChange,
}: {
  project: Project;
  first: PaginatedReleaseList;
  page: number;
  onPageChange: (page: number) => void;
}) {
  // Page 0 is the query the page already has, under the same cache key.
  const query = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: page * RELEASES_PAGE_SIZE });
  const shown = page === 0 ? first : query.data;
  // An open release past the first page has nowhere else to be listed.
  const rows = (shown?.data ?? []).filter((release) => page > 0 || !isReleaseOpen(release));
  const hasOlder = shown?.meta.has_more ?? false;
  return (
    <Panel title="History">
      {query.error && !shown ? (
        <div className="px-4 py-3.5">
          <ReleaseError error={describeReleaseError(query.error, project)} />
        </div>
      ) : rows.length === 0 ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          {shown ? "Nothing released yet." : "Reading releases…"}
        </p>
      ) : (
        rows.map((release) => <HistoryRow key={release.id} project={project} release={release} />)
      )}
      {page > 0 || hasOlder ? (
        <nav aria-label="Release history pages" className="flex justify-end gap-2 px-4 py-3">
          <button
            type="button"
            disabled={page === 0}
            onClick={() => onPageChange(page - 1)}
            className={SECONDARY_BUTTON_CLASS}
          >
            Newer
          </button>
          <button
            type="button"
            disabled={!hasOlder || query.isLoading}
            onClick={() => onPageChange(page + 1)}
            className={SECONDARY_BUTTON_CLASS}
          >
            Older
          </button>
        </nav>
      ) : null}
    </Panel>
  );
}

function HistoryRow({ project, release }: { project: Project; release: Release }) {
  const date = release.publication?.published_at ?? release.cancelled_at;
  const notes = [
    release.recorded ? null : "Made outside Fabro",
    release.publication && !release.publication.url ? "Tag only, no GitHub Release" : null,
    release.change_count === null
      ? null
      : `${release.change_count} ${plural(release.change_count, "change", "changes")}`,
  ].filter(Boolean);
  return (
    <Link
      to={releasePath(project, release)}
      className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 text-sm transition-colors hover:bg-overlay"
    >
      <span className="w-24 shrink-0 truncate font-mono text-fg-2">{release.tag}</span>
      <span className="min-w-0 flex-[1_1_12rem]">
        <span className="block truncate text-fg-2">{release.name ?? `Release ${release.version}`}</span>
        {notes.length > 0 ? (
          <span className="block truncate text-xs text-fg-3">{notes.join(" · ")}</span>
        ) : null}
      </span>
      <ReleaseStatusLabel status={release.status} className="w-36 shrink-0" />
      <span className="w-40 shrink-0 text-xs text-fg-3 sm:text-right">
        {date ? formatReleaseDate(date) : ""}
      </span>
    </Link>
  );
}

/** Tags that are no release here, so that nobody wonders where they went. */
function UntrackedTagsNote({ project, tags }: { project: Project; tags: UntrackedTags }) {
  if (tags.total === 0) return null;
  return (
    <details className="text-sm text-fg-3">
      <summary className="cursor-pointer hover:text-fg-2">
        {tags.total} other {plural(tags.total, "tag is", "tags are")} not listed as{" "}
        {plural(tags.total, "a release", "releases")}
      </summary>
      <p className="mt-2 max-w-[72ch] text-xs/5">
        Their names do not follow the tag prefix and version scheme in this project's{" "}
        <Link
          to={`/projects/${encodeURIComponent(project.id)}/settings`}
          className="text-mint hover:text-fg"
        >
          settings
        </Link>
        .
      </p>
      <ul className="mt-2 flex flex-wrap gap-x-4 gap-y-1 font-mono text-xs">
        {tags.data.map((tag) => (
          <li key={tag.name}>
            <a
              href={commitUrl(project, tag.commit)}
              target="_blank"
              rel="noreferrer"
              className="hover:text-fg"
            >
              {tag.name}
            </a>
          </li>
        ))}
        {tags.total > tags.data.length ? <li>and {tags.total - tags.data.length} more</li> : null}
      </ul>
    </details>
  );
}
