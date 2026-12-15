import { useCallback, useState } from "react";
import { Link, useParams } from "react-router";
import { ChevronRightIcon } from "@heroicons/react/20/solid";
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  CubeTransparentIcon,
  FolderIcon,
} from "@heroicons/react/24/outline";
import { PlusIcon } from "@heroicons/react/20/solid";
import type {
  ListRunsSortEnum,
  Project,
  ProjectWorkflow,
  Run,
} from "@qltysh/fabro-api-client";

import { mapRunListItem } from "../data/runs";
import { Panel } from "../components/settings-panel";
import { RunsListView } from "../components/runs-list/runs-list-view";
import { DEFAULT_HIDDEN_RUN_LIST_COLUMNS } from "../components/runs-list/preferences";
import type { ToggleableColumn } from "../components/runs-list/toggleable-column";
import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { AttentionPanel } from "../components/projects/attention-panel";
import { LaunchDialog } from "../components/projects/launch-dialog";
import {
  COMPACT_SECONDARY_BUTTON_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { ApiError, apiNullableData, projectsApi } from "../lib/api-client";
import { formatRelativeTime } from "../lib/format";
import {
  ACTIVE_RUN_COLUMNS,
  LAUNCH_SHORTCUTS,
  launchTitle,
  projectGithubUrl,
} from "../lib/projects";
import { useProject, useProjectRuns, useProjectWorkflows } from "../lib/queries";
import { useTickingNow } from "../lib/time";

export const handle = { hideHeader: true, wide: true };

export function meta() {
  return [{ title: "Project — Fabro" }];
}

const ACTIVE_REFRESH_MS = 10_000;

export default function ProjectDetail() {
  const { id } = useParams<{ id: string }>();
  const projectQuery = useProject(id);

  if (projectQuery.error) {
    return (
      <div className="py-12">
        <ErrorState
          title="Couldn't load this project"
          description="The server returned an error. Try again in a moment."
          onRetry={() => void projectQuery.mutate()}
        />
      </div>
    );
  }
  if (projectQuery.isLoading) return <LoadingState label="Loading project…" />;
  if (!projectQuery.data) {
    return (
      <div className="py-12">
        <EmptyState
          icon={FolderIcon}
          title="Project not found"
          description="It may have been deleted."
          action={
            <Link to="/projects" className="text-sm text-mint hover:text-fg">
              Back to projects
            </Link>
          }
        />
      </div>
    );
  }

  return <ProjectOverview project={projectQuery.data} />;
}

function ProjectOverview({ project }: { project: Project }) {
  const catalog = useProjectWorkflows(project.id);
  const [launching, setLaunching] = useState<ProjectWorkflow | null>(null);
  const workflows = catalog.data?.workflows ?? [];
  const shortcuts = LAUNCH_SHORTCUTS.flatMap((slug) =>
    workflows.filter((workflow) => workflow.slug === slug),
  );
  return (
    <div className="space-y-6">
      <ProjectHeader project={project} shortcuts={shortcuts} onLaunch={setLaunching} />
      <AttentionPanel projectId={project.id} />
      <ActiveRunsPanel project={project} />
      <WorkflowsPanel project={project} catalog={catalog} onLaunch={setLaunching} />
      <RecentRuns project={project} />
      {launching ? (
        <LaunchDialog
          project={project}
          workflow={launching}
          onClose={() => setLaunching(null)}
        />
      ) : null}
    </div>
  );
}

export function ProjectBreadcrumb({ project, current }: { project: Project; current?: string }) {
  return (
    <nav className="flex items-center gap-1 text-sm text-fg-muted">
      <Link to="/projects" className="text-fg-3 hover:text-fg">
        Projects
      </Link>
      <ChevronRightIcon className="size-3" aria-hidden="true" />
      {current ? (
        <>
          <Link to={`/projects/${encodeURIComponent(project.id)}`} className="text-fg-3 hover:text-fg">
            {project.name}
          </Link>
          <ChevronRightIcon className="size-3" aria-hidden="true" />
          <span>{current}</span>
        </>
      ) : (
        <span>{project.name}</span>
      )}
    </nav>
  );
}

function ProjectHeader({
  project,
  shortcuts,
  onLaunch,
}: {
  project: Project;
  shortcuts: ProjectWorkflow[];
  onLaunch: (workflow: ProjectWorkflow) => void;
}) {
  return (
    <div className="space-y-4">
      <ProjectBreadcrumb project={project} />
      <div className="flex flex-wrap items-start gap-4">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-3">
            <h2 className="text-xl font-semibold text-fg">{project.name}</h2>
            <span className="font-mono text-xs text-fg-muted">{project.id}</span>
          </div>
          <div className="mt-2 flex flex-wrap items-center gap-x-5 gap-y-2 font-mono text-xs text-fg-muted">
            <a
              href={projectGithubUrl(project)}
              target="_blank"
              rel="noreferrer"
              className="flex items-center gap-1.5 hover:text-fg-2"
            >
              <FolderIcon className="size-3.5" aria-hidden="true" />
              {project.repository} · {project.default_branch}
              <ArrowTopRightOnSquareIcon className="size-3" aria-hidden="true" />
            </a>
            <span className="flex items-center gap-1.5">
              <CubeTransparentIcon className="size-3.5" aria-hidden="true" />
              {project.environment_id}
            </span>
          </div>
        </div>
        {shortcuts.length > 0 ? (
          <div className="flex shrink-0 gap-2">
            {shortcuts.map((workflow, index) => (
              <button
                key={workflow.slug}
                type="button"
                onClick={() => onLaunch(workflow)}
                className={index === 0 ? PRIMARY_BUTTON_CLASS : SECONDARY_BUTTON_CLASS}
              >
                <PlusIcon className="size-4" aria-hidden="true" />
                {launchTitle(workflow.slug)}
              </button>
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
}

function WorkflowsPanel({
  project,
  catalog,
  onLaunch,
}: {
  project: Project;
  catalog: ReturnType<typeof useProjectWorkflows>;
  onLaunch: (workflow: ProjectWorkflow) => void;
}) {
  const [refreshing, setRefreshing] = useState(false);
  async function refresh() {
    setRefreshing(true);
    try {
      await catalog.mutate(
        apiNullableData(() => projectsApi.listProjectWorkflows(project.id, true)),
        { revalidate: false },
      );
    } catch {
      // The panel shows the error state from the hook's next read.
      void catalog.mutate();
    } finally {
      setRefreshing(false);
    }
  }

  const data = catalog.data;
  return (
    <Panel title="Workflows">
      {catalog.error && !data ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          Couldn't read the workflows from {project.repository}.{" "}
          <button type="button" onClick={() => void refresh()} className="text-mint hover:text-fg">
            Try again
          </button>
        </p>
      ) : !data ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Reading the default branch…</p>
      ) : data.setup === "not_set_up" ? (
        <div className="space-y-2 px-4 py-3.5 text-sm text-fg-3">
          <p>
            <span className="font-mono text-xs">{data.branch}</span> has no{" "}
            <span className="font-mono text-xs">.fabro/workflows</span> yet.
          </p>
          <p>
            <Link to="/repositories/setup" className="text-mint hover:text-fg">
              Set up the repository
            </Link>{" "}
            to add workflows. Setup arrives as a pull request; once it is merged,{" "}
            <button type="button" onClick={() => void refresh()} className="text-mint hover:text-fg">
              check again
            </button>
            .
          </p>
        </div>
      ) : (
        <>
          {data.workflows.length === 0 ? (
            <p className="px-4 py-3.5 text-sm text-fg-muted">
              No workflows on {data.branch}.
            </p>
          ) : (
            data.workflows.map((workflow) => (
              <div key={workflow.slug} className="flex items-center gap-4 px-4 py-3">
                <div className="min-w-0 flex-1">
                  <div className="font-mono text-sm text-fg-2">{workflow.slug}</div>
                  {workflow.description ? (
                    <div className="mt-0.5 truncate text-xs text-fg-3">{workflow.description}</div>
                  ) : null}
                </div>
                <button
                  type="button"
                  onClick={() => onLaunch(workflow)}
                  className={COMPACT_SECONDARY_BUTTON_CLASS}
                  aria-label={`Start ${workflow.slug}`}
                >
                  Start
                </button>
              </div>
            ))
          )}
          <div className="flex items-center justify-between gap-4 px-4 py-2.5 text-xs text-fg-muted">
            <span>
              Read from <span className="font-mono">{data.branch}</span> at{" "}
              <span className="font-mono">{data.commit.slice(0, 7)}</span>
            </span>
            <button
              type="button"
              onClick={() => void refresh()}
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
        </>
      )}
    </Panel>
  );
}

function ActiveRunsPanel({ project }: { project: Project }) {
  const active = useProjectRuns(project.id, {
    limit: 20,
    status: ACTIVE_RUN_COLUMNS,
    refreshInterval: ACTIVE_REFRESH_MS,
  });
  const now = useTickingNow(true, 15_000);
  const runs = active.data?.data ?? [];
  return (
    <Panel title="Active runs">
      {active.isLoading ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Loading…</p>
      ) : runs.length === 0 ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Nothing is running on this project.</p>
      ) : (
        runs.map((run) => <ActiveRunRow key={run.id} run={run} now={now} />)
      )}
    </Panel>
  );
}

function ActiveRunRow({ run, now }: { run: Run; now: number }) {
  const item = mapRunListItem(run);
  return (
    <Link
      to={`/runs/${run.id}`}
      className="flex items-center gap-4 px-4 py-3 text-sm transition-colors hover:bg-overlay"
    >
      <span className="min-w-0 flex-1 truncate text-fg-2">{item.title}</span>
      <span className="shrink-0 font-mono text-xs text-fg-muted">{item.workflow}</span>
      <span className="w-28 shrink-0 text-right text-xs text-fg-3">{item.lifecycleStatusLabel}</span>
      <span className="hidden w-24 shrink-0 text-right font-mono text-xs text-fg-muted sm:inline">
        {item.createdAt ? formatRelativeTime(item.createdAt, now) : ""}
      </span>
    </Link>
  );
}

const PAGE_SIZE = 25;
// The repository column says the same thing on every row of a project.
const HIDDEN_COLUMNS = new Set<ToggleableColumn>([...DEFAULT_HIDDEN_RUN_LIST_COLUMNS, "repo"]);

function RecentRuns({ project }: { project: Project }) {
  const [sort, setSort] = useState<ListRunsSortEnum>("created_at");
  const [direction, setDirection] = useState<"asc" | "desc">("desc");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(PAGE_SIZE);
  const runs = useProjectRuns(project.id, {
    limit: pageSize,
    offset: (page - 1) * pageSize,
    sort,
    direction,
  });
  const refresh = useCallback(() => void runs.mutate(), [runs]);
  const onSortClick = (key: ListRunsSortEnum) => {
    if (sort === key) {
      setDirection(direction === "asc" ? "desc" : "asc");
    } else {
      setSort(key);
      setDirection("desc");
    }
    setPage(1);
  };

  const apiError = runs.error instanceof ApiError ? runs.error : null;
  return (
    <section className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-xs font-medium uppercase tracking-wider text-fg-muted">Runs</h3>
        <button
          type="button"
          onClick={refresh}
          disabled={runs.isValidating}
          aria-label={runs.isValidating ? "Refreshing runs" : "Refresh runs"}
          title="Refresh"
          className="inline-flex size-8 items-center justify-center rounded-md border border-line bg-panel/80 text-fg-3 transition-colors hover:bg-panel hover:text-fg disabled:opacity-60"
        >
          <ArrowPathIcon
            className={`size-4 ${runs.isValidating ? "animate-spin [animation-duration:450ms]" : ""}`}
            aria-hidden="true"
          />
        </button>
      </div>
      {apiError && !runs.data ? (
        <ErrorState
          title="Couldn't load runs"
          description={`Server returned ${apiError.status}.`}
          onRetry={refresh}
        />
      ) : (
        <RunsListView
          data={runs.data ?? undefined}
          isLoading={runs.data == null && runs.isLoading}
          emptyState={
            <EmptyState
              title="No runs yet"
              description="Runs on this repository appear here, whether they were started from this page, GitHub, Slack, a coding agent or the CLI."
            />
          }
          sort={sort}
          direction={direction}
          page={page}
          pageSize={pageSize}
          hiddenColumns={HIDDEN_COLUMNS}
          onSortClick={onSortClick}
          onPageChange={setPage}
          onPageSizeChange={(next) => {
            setPageSize(next);
            setPage(1);
          }}
          query=""
          repoFilter="all"
          workflowFilter="all"
          createdCutoffMs={null}
        />
      )}
    </section>
  );
}
