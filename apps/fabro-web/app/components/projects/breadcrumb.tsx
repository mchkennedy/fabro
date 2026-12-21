import { Link } from "react-router";
import { ChevronRightIcon } from "@heroicons/react/20/solid";
import type { Project } from "@qltysh/fabro-api-client";

export function ProjectBreadcrumb({
  project,
  parent,
  current,
}: {
  project: Project;
  /** The page between the project and the current one. */
  parent?: { label: string; to: string };
  current?: string;
}) {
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
          {parent ? (
            <>
              <Link to={parent.to} className="text-fg-3 hover:text-fg">
                {parent.label}
              </Link>
              <ChevronRightIcon className="size-3" aria-hidden="true" />
            </>
          ) : null}
          <span>{current}</span>
        </>
      ) : (
        <span>{project.name}</span>
      )}
    </nav>
  );
}
