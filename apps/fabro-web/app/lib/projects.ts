import type { BoardColumn, Environment, Project, Run } from "@qltysh/fabro-api-client";

import { isCloneBasedEnvironment } from "./environment-providers";

/** Board columns of runs still in progress. */
export const ACTIVE_RUN_COLUMNS: BoardColumn[] = [
  "pending",
  "runnable",
  "initializing",
  "running",
  "blocked",
];

/** The environments a project may run in: Docker, Daytona or Boat, by id. */
export function projectEnvironments(environments: Environment[] | undefined): Environment[] {
  return (environments ?? [])
    .filter(isCloneBasedEnvironment)
    .sort((left, right) => left.id.localeCompare(right.id));
}

/** The environment to preselect: `default` when it qualifies, else the first. */
export function defaultProjectEnvironmentId(environments: Environment[] | undefined): string {
  const compatible = projectEnvironments(environments);
  return (
    compatible.find((environment) => environment.id === "default")?.id
    ?? compatible[0]?.id
    ?? ""
  );
}

/** The project a run belongs to: a GitHub run whose `owner/name` matches. */
export function projectForRun(run: Run, projects: Project[]): Project | undefined {
  const repository = githubRepositoryOf(run);
  if (!repository) return undefined;
  return projects.find((project) => project.repository === repository);
}

/** A run's GitHub `owner/name`, lowercase, or undefined for other hosts. */
export function githubRepositoryOf(run: Run): string | undefined {
  if (run.repository?.provider !== "github") return undefined;
  return run.repository.name.toLowerCase();
}

export function projectGithubUrl(project: Project): string {
  return `https://github.com/${project.repository}`;
}

/** The workflows the overview offers as their own buttons, in order. */
export const LAUNCH_SHORTCUTS = ["brief", "explore"] as const;

/** The title of the dialog and button that start `workflow`. */
export function launchTitle(workflow: string): string {
  switch (workflow) {
    case "brief":
      return "New brief";
    case "explore":
      return "New exploration";
    default:
      return `Run ${workflow}`;
  }
}
