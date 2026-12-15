import { useState } from "react";
import { Link } from "react-router";
import { useSWRConfig } from "swr";
import { PlusIcon } from "@heroicons/react/20/solid";
import { FolderIcon, MagnifyingGlassIcon } from "@heroicons/react/24/outline";
import type { Project } from "@qltysh/fabro-api-client";

import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { PRIMARY_BUTTON_CLASS } from "../components/ui";
import { ACTIVE_RUN_COLUMNS } from "../lib/projects";
import { useAttention, useProjectRuns, useProjects } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";

export function meta() {
  return [{ title: "Projects — Fabro" }];
}

export const handle = { hideHeader: true };

const NEW_PROJECT_PATH = "/projects/new";
const ATTENTION_REFRESH_MS = 30_000;

function NewProjectButton() {
  return (
    <Link
      to={NEW_PROJECT_PATH}
      className="inline-flex shrink-0 items-center gap-1.5 rounded-md border border-mint/20 px-3 py-2 text-sm font-medium text-mint transition-colors hover:border-mint/50 hover:bg-mint/10 hover:text-fg"
    >
      <PlusIcon className="size-3.5" aria-hidden="true" />
      New project
    </Link>
  );
}

export default function Projects() {
  const { mutate } = useSWRConfig();
  const projectsQuery = useProjects();
  const attention = useAttention({ refreshInterval: ATTENTION_REFRESH_MS });
  const projects = projectsQuery.data?.data ?? [];
  const attentionCounts = new Map<string, number>();
  for (const item of attention.data?.data ?? []) {
    attentionCounts.set(item.project_id, (attentionCounts.get(item.project_id) ?? 0) + 1);
  }
  const [query, setQuery] = useState("");
  const lowerQuery = query.toLowerCase();
  const filtered = projects.filter(
    (project) =>
      project.name.toLowerCase().includes(lowerQuery)
      || project.repository.includes(lowerQuery),
  );

  if (projectsQuery.isLoading) return <LoadingState label="Loading projects…" />;
  if (projectsQuery.error) {
    return (
      <ErrorState
        title="Couldn't load projects"
        description="Something went wrong while loading your projects."
        onRetry={() => mutate(queryKeys.projects.list())}
      />
    );
  }
  if (projects.length === 0) {
    return (
      <EmptyState
        icon={FolderIcon}
        title="Add your first project"
        description="A project is a GitHub repository your team tracks here. Once it is added, anyone can start briefs and explorations on it from this page, GitHub, Slack or their coding agent."
        action={
          <Link to={NEW_PROJECT_PATH} className={PRIMARY_BUTTON_CLASS}>
            <PlusIcon className="size-4" aria-hidden="true" />
            Add a project
          </Link>
        }
      />
    );
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative w-64">
          <MagnifyingGlassIcon className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-fg-muted" />
          <input
            type="text"
            aria-label="Search projects"
            placeholder="Search projects…"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            className="w-full rounded-md border border-line bg-panel/80 py-2 pl-9 pr-3 text-sm text-fg-2 placeholder-fg-muted outline-none transition-colors focus:border-focus focus:ring-0"
          />
        </div>
        <div className="ml-auto">
          <NewProjectButton />
        </div>
      </div>
      <div className="space-y-3">
        {filtered.map((project) => (
          <ProjectCard
            key={project.id}
            project={project}
            attentionCount={attention.data ? (attentionCounts.get(project.id) ?? 0) : undefined}
          />
        ))}
        {filtered.length === 0 ? (
          <p className="py-8 text-center text-sm text-fg-muted">No projects match your search.</p>
        ) : null}
      </div>
    </div>
  );
}

function ProjectCard({
  project,
  attentionCount,
}: {
  project: Project;
  attentionCount: number | undefined;
}) {
  const active = useProjectRuns(project.id, { limit: 1, status: ACTIVE_RUN_COLUMNS });
  const activeCount = active.data?.meta.total;
  return (
    <Link
      to={`/projects/${encodeURIComponent(project.id)}`}
      className="group flex items-center gap-4 rounded-md border border-line bg-panel/80 p-4 transition-all duration-200 hover:border-line-strong hover:bg-panel hover:shadow-lg hover:shadow-black/20"
    >
      <div className="flex size-9 shrink-0 items-center justify-center rounded-md border border-teal-500/20 bg-panel-alt/60 text-teal-500">
        <FolderIcon className="size-4" aria-hidden="true" />
      </div>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm font-medium text-fg-2 group-hover:text-fg">{project.name}</span>
          <span className="font-mono text-xs text-fg-muted">{project.repository}</span>
        </div>
        <p className="mt-1 text-xs text-fg-muted">
          {activeCount === undefined
            ? "Counting active runs…"
            : `${activeCount} active ${activeCount === 1 ? "run" : "runs"}`}
          {attentionCount ? (
            <>
              {" · "}
              <span className="font-medium text-fg-2">
                {attentionCount} {attentionCount === 1 ? "needs" : "need"} a response
              </span>
            </>
          ) : null}
          {" · "}
          {project.default_branch}
          {" · "}
          {project.environment_id}
        </p>
      </div>
    </Link>
  );
}
