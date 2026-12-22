import { useState, type ReactNode } from "react";
import { Link, useParams } from "react-router";
import {
  ArrowTopRightOnSquareIcon,
  Cog6ToothIcon,
  CubeTransparentIcon,
  FolderIcon,
} from "@heroicons/react/24/outline";
import { PlusIcon } from "@heroicons/react/20/solid";
import type { Project, ProjectWorkflow } from "@qltysh/fabro-api-client";

import { LAUNCH_SHORTCUTS, launchTitle, projectGithubUrl } from "../../lib/projects";
import { useProject, useProjectWorkflows } from "../../lib/queries";
import { releasesPath } from "../../lib/releases";
import { EmptyState, ErrorState, LoadingState } from "../state";
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../ui";
import { ProjectBreadcrumb } from "./breadcrumb";
import { LaunchDialog } from "./launch-dialog";

/** Loads the project in the route (`:id`) and says why when it cannot. */
export function ProjectPage({ children }: { children: (project: Project) => ReactNode }) {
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
  return <>{children(projectQuery.data)}</>;
}

export type ProjectTab = "overview" | "releases";

/** What every tab of a project shares: its name, its actions and the tabs. */
export function ProjectHeader({ project, tab }: { project: Project; tab: ProjectTab }) {
  const catalog = useProjectWorkflows(project.id);
  const [launching, setLaunching] = useState<ProjectWorkflow | null>(null);
  const workflows = catalog.data?.workflows ?? [];
  const shortcuts = LAUNCH_SHORTCUTS.flatMap((slug) =>
    workflows.filter((workflow) => workflow.slug === slug),
  );
  return (
    <div className="space-y-4">
      <ProjectBreadcrumb project={project} />
      <div className="flex flex-wrap items-start gap-4">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-3">
            <h2 className="text-xl font-semibold text-fg">{project.name}</h2>
            {project.id !== project.name ? (
              <span className="font-mono text-xs text-fg-muted">{project.id}</span>
            ) : null}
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
        <div className="flex flex-wrap gap-2 sm:shrink-0">
          <Link
            to={`/projects/${encodeURIComponent(project.id)}/settings`}
            className={SECONDARY_BUTTON_CLASS}
          >
            <Cog6ToothIcon className="size-4" aria-hidden="true" />
            Settings
          </Link>
          {shortcuts.map((workflow, index) => (
            <button
              key={workflow.slug}
              type="button"
              onClick={() => setLaunching(workflow)}
              className={index === 0 ? PRIMARY_BUTTON_CLASS : SECONDARY_BUTTON_CLASS}
            >
              <PlusIcon className="size-4" aria-hidden="true" />
              {launchTitle(workflow.slug)}
            </button>
          ))}
        </div>
      </div>
      <ProjectTabs project={project} tab={tab} />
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

function ProjectTabs({ project, tab }: { project: Project; tab: ProjectTab }) {
  const tabs = [
    { id: "overview", name: "Overview", to: `/projects/${encodeURIComponent(project.id)}` },
    { id: "releases", name: "Releases", to: releasesPath(project) },
  ] as const;
  return (
    <div className="border-b border-line">
      <nav aria-label="Project" className="-mb-px flex gap-6">
        {tabs.map(({ id, name, to }) => (
          <Link
            key={id}
            to={to}
            aria-current={id === tab ? "page" : undefined}
            className={`border-b-2 pb-3 text-sm font-medium transition-colors ${
              id === tab
                ? "border-teal-500 text-fg"
                : "border-transparent text-fg-muted hover:border-line-strong hover:text-fg-3"
            }`}
          >
            {name}
          </Link>
        ))}
      </nav>
    </div>
  );
}
