import { useState } from "react";
import { Link, useSearchParams } from "react-router";
import { ArrowPathIcon, TagIcon } from "@heroicons/react/24/outline";
import type {
  PaginatedReleaseList,
  PlannedItem,
  Project,
  Release,
  ReleaseTrack,
  UntrackedTags,
} from "@qltysh/fabro-api-client";

import { ProjectHeader, ProjectPage } from "../components/projects/project-page";
import { BranchChanges, CandidateSummary } from "../components/releases/candidate-panel";
import { ChangesList, changesSummary } from "../components/releases/changes-list";
import { CutDialog } from "../components/releases/cut-dialog";
import { DivergenceNote, landingNote } from "../components/releases/landing-panel";
import {
  DeploymentsUnavailableNote,
  RunningNow,
  unavailableForAll,
} from "../components/releases/deployments-panel";
import { ReleasesViewNav } from "../components/releases/metrics";
import { AddItem, PlannedItems } from "../components/releases/planned-items";
import { PromoteDialog } from "../components/releases/promote-dialog";
import { ReleaseError } from "../components/releases/release-error";
import { ReleaseFormDialog } from "../components/releases/release-form-dialog";
import {
  releaseDetail,
  ReleaseStatusLabel,
  TargetDate,
} from "../components/releases/release-status";
import { Panel } from "../components/settings-panel";
import { EmptyState, LoadingState } from "../components/state";
import { useToast } from "../components/toast";
import {
  COMPACT_SECONDARY_BUTTON_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { apiData, releasesApi } from "../lib/api-client";
import { runningRelease } from "../lib/deployments";
import { plural } from "../lib/plural";
import { activeItemRunIds, planProgress } from "../lib/planning";
import { usePlannedItems, useReleases, useReleaseTracks, useUnreleased } from "../lib/queries";
import { useReleaseEvents } from "../lib/release-events";
import {
  activeRunIds,
  canCutRelease,
  commitUrl,
  describeReleaseError,
  formatReleaseDate,
  isReleaseOpen,
  isRollbackActive,
  openReleases,
  releasePath,
  releasesPath,
  RELEASES_PAGE_SIZE,
  trackReleasesPath,
} from "../lib/releases";

export const handle = { hideHeader: true, wide: true };

export function meta() {
  return [{ title: "Releases — Fabro" }];
}

export default function ProjectReleases() {
  return <ProjectPage>{(project) => <TrackedReleases project={project} />}</ProjectPage>;
}

/** The releases of the track in the address (`?track=`), or of the default one. */
function TrackedReleases({ project }: { project: Project }) {
  const [params] = useSearchParams();
  const tracks = useReleaseTracks(project.id);
  const all = tracks.data?.data ?? [];
  const track =
    all.find((candidate) => candidate.id === params.get("track"))
    ?? all.find((candidate) => candidate.is_default);
  return (
    <div className="space-y-6">
      <ProjectHeader project={project} tab="releases" />
      <ReleasesViewNav
        project={project}
        view="releases"
        track={track && !track.is_default ? track.id : undefined}
      />
      {all.length > 1 && track ? (
        <TrackSwitcher
          tracks={all}
          current={track}
          pathFor={(candidate) =>
            candidate.is_default ? releasesPath(project) : trackReleasesPath(project, candidate.id)
          }
        />
      ) : null}
      {tracks.data || tracks.error ? (
        // One track is the whole project, and its name is never shown.
        <Releases
          key={`${project.id}:${track?.id}`}
          project={project}
          track={all.length > 1 ? track : undefined}
          tracks={all}
        />
      ) : (
        <LoadingState label="Loading releases…" />
      )}
    </div>
  );
}

/** The tracks of a project, each a link to the same view of that track. */
export function TrackSwitcher({
  tracks,
  current,
  pathFor,
}: {
  tracks: ReleaseTrack[];
  current: ReleaseTrack;
  pathFor: (track: ReleaseTrack) => string;
}) {
  const ordered = [...tracks].sort((a, b) => Number(b.is_default) - Number(a.is_default));
  return (
    <nav aria-label="Release track" className="flex flex-wrap gap-1.5">
      {ordered.map((track) => (
        <Link
          key={track.id}
          to={pathFor(track)}
          aria-current={track.id === current.id ? "page" : undefined}
          className={`rounded-md px-3 py-1.5 text-sm transition-colors ${
            track.id === current.id
              ? "bg-overlay-strong font-medium text-fg"
              : "text-fg-3 hover:bg-overlay hover:text-fg-2"
          }`}
        >
          {track.name}
        </Link>
      ))}
    </nav>
  );
}

function Releases({
  project,
  track,
  tracks,
}: {
  project: Project;
  track?: ReleaseTrack;
  tracks: ReleaseTrack[];
}) {
  // The track that is shown, also when it is the only one.
  const shown = track ?? tracks.find((candidate) => candidate.is_default);
  const from = tracks.find((candidate) => candidate.id === shown?.promotes_from);
  const unreleased = useUnreleased(project.id, track?.id);
  // The first page has the open releases, whatever page of history is shown.
  const first = useReleases(project.id, {
    limit: RELEASES_PAGE_SIZE,
    offset: 0,
    track: track?.id,
  });
  const plan = usePlannedItems(project.id);
  const toast = useToast();
  const [page, setPage] = useState(0);
  const [refreshing, setRefreshing] = useState(false);
  const [dialog, setDialog] = useState<"cut" | "promote" | null>(null);
  const [planning, setPlanning] = useState(false);
  const releases = first.data?.data ?? [];
  const open = openReleases(releases);
  const newTrack = track && !track.is_default ? track.id : undefined;
  const candidate = unreleased.data?.candidate ?? null;
  const suggestedVersion = unreleased.data?.suggested_version;
  useReleaseEvents(project.id, [
    ...activeRunIds(releases),
    ...activeItemRunIds(plan.data?.data ?? []),
  ]);

  async function refresh() {
    setRefreshing(true);
    try {
      // The refresh makes the server read GitHub again; the list then follows.
      await unreleased.mutate(
        apiData(() => releasesApi.getUnreleasedChanges(project.id, track?.id, true)),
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
    <>
      <UnreleasedPanel
        project={project}
        unreleased={unreleased}
        refreshing={refreshing}
        onRefresh={() => void refresh()}
        from={from}
        onCut={() => setDialog("cut")}
        onPromote={() => setDialog("promote")}
      />
      {shown?.deploy_target && first.data ? (
        <DeployTargetPanel project={project} track={shown} releases={releases} />
      ) : null}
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
          <OpenReleasesPanel
            project={project}
            releases={open}
            items={plan.data?.data ?? []}
            onPlan={() => setPlanning(true)}
          />
          <UnscheduledPanel project={project} plan={plan} />
          {releases.length === 0 ? (
            <EmptyState
              icon={TagIcon}
              title="Nothing released yet"
              description="Published releases are listed here, including those made on GitHub or by CI. Cut the first one from the changes above."
            />
          ) : (
            <History
              project={project}
              track={track?.id}
              first={first.data}
              page={page}
              onPageChange={setPage}
            />
          )}
          <UntrackedTagsNote project={project} tags={first.data.untracked_tags} />
        </>
      )}
      {dialog === "promote" && candidate && shown ? (
        <PromoteDialog
          project={project}
          candidate={candidate}
          targets={[shown.id]}
          tracks={tracks}
          onClose={() => setDialog(null)}
        />
      ) : null}
      {dialog === "cut" && suggestedVersion !== undefined ? (
        <CutDialog
          project={project}
          releases={open.filter(canCutRelease)}
          suggestedVersion={suggestedVersion}
          track={newTrack}
          promotesFrom={from?.name}
          onClose={() => setDialog(null)}
        />
      ) : null}
      {planning ? (
        <ReleaseFormDialog
          project={project}
          track={newTrack}
          suggestedVersion={suggestedVersion}
          onClose={() => setPlanning(false)}
        />
      ) : null}
    </>
  );
}

/** What runs on the track's deploy target now. */
function DeployTargetPanel({
  project,
  track,
  releases,
}: {
  project: Project;
  track: ReleaseTrack;
  releases: Release[];
}) {
  const unavailable = unavailableForAll(releases);
  return (
    <Panel title="Deploy target">
      {unavailable ? (
        <DeploymentsUnavailableNote project={project} unavailable={unavailable} />
      ) : null}
      {unavailable && !runningRelease(releases, track) ? null : (
        <RunningNow project={project} track={track} releases={releases} />
      )}
    </Panel>
  );
}

function UnreleasedPanel({
  project,
  unreleased,
  refreshing,
  from,
  onRefresh,
  onCut,
  onPromote,
}: {
  project: Project;
  unreleased: ReturnType<typeof useUnreleased>;
  refreshing: boolean;
  /** The track whose releases are promoted to this one, if any. */
  from: ReleaseTrack | undefined;
  onRefresh: () => void;
  onCut: () => void;
  onPromote: () => void;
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
      ) : from ? (
        <>
          <CandidateSummary
            project={project}
            candidate={data.candidate}
            from={from}
            action={
              <button
                type="button"
                onClick={onPromote}
                disabled={!data.candidate}
                title={data.candidate ? undefined : `There is no ${from.name} release to promote.`}
                className={PRIMARY_BUTTON_CLASS}
              >
                Cut release
              </button>
            }
          />
          <BranchChanges project={project} unreleased={data}>
            {empty ? null : (
              <button type="button" onClick={onCut} className={COMPACT_SECONDARY_BUTTON_CLASS}>
                Cut from the branch…
              </button>
            )}
          </BranchChanges>
        </>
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
      {data ? <DivergenceNote project={project} divergence={data.divergence} /> : null}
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
  items,
  onPlan,
}: {
  project: Project;
  releases: Release[];
  items: PlannedItem[];
  onPlan: () => void;
}) {
  return (
    <Panel title="Planned and open">
      {releases.map((release) => (
        <OpenReleaseRow
          key={release.id}
          project={project}
          release={release}
          progress={planProgress(items, release.id)}
        />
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

/** The items in no release, wherever they are going. */
function UnscheduledPanel({
  project,
  plan,
}: {
  project: Project;
  plan: ReturnType<typeof usePlannedItems>;
}) {
  const items = (plan.data?.data ?? []).filter((item) => item.release_id === null);
  return (
    <Panel title="Unscheduled">
      {plan.data ? (
        <>
          <PlannedItems project={project} items={items} capabilities={plan.data.capabilities} />
          {plan.data.delivery_error ? (
            <p className="px-4 py-2.5 text-xs text-fg-3">
              GitHub could not be read, so how far an item has got may be out of date: here and in
              the releases above. ({plan.data.delivery_error})
            </p>
          ) : null}
          <AddItem
            project={project}
            capabilities={plan.data.capabilities}
            empty={
              items.length === 0
                ? "Work that is meant for a release, but not for a certain one yet, is listed here."
                : undefined
            }
          />
        </>
      ) : plan.error ? (
        <div className="px-4 py-3.5">
          <ReleaseError error={describeReleaseError(plan.error, project)} />
        </div>
      ) : (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Reading planned items…</p>
      )}
    </Panel>
  );
}

function OpenReleaseRow({
  project,
  release,
  progress,
}: {
  project: Project;
  release: Release;
  progress: string | null;
}) {
  const detail = [releaseDetail(release), progress].filter(Boolean).join(" · ");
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
  track,
  first,
  page,
  onPageChange,
}: {
  project: Project;
  track?: string;
  first: PaginatedReleaseList;
  page: number;
  onPageChange: (page: number) => void;
}) {
  // Page 0 is the query the page already has, under the same cache key.
  const query = useReleases(project.id, {
    limit: RELEASES_PAGE_SIZE,
    offset: page * RELEASES_PAGE_SIZE,
    track,
  });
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
  const rollback = release.rollbacks.find(isRollbackActive);
  const notes = [
    rollback
      ? rollback.status === "waiting_for_approval"
        ? `Rollback to ${rollback.to.tag} waits for approval`
        : `Being rolled back to ${rollback.to.tag}`
      : null,
    landingNote(release),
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
