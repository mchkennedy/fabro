// Pure helpers behind the project settings panels: the replace request a
// change makes, and the GitHub status as sentences.

import type {
  GithubDeliveryMode,
  GithubProjectSettings,
  GithubTriggerOutcome,
  Project,
  ProjectGithubIntegration,
  ProjectNotifyEvent,
  ProjectSettings,
  ReplaceProjectRequest,
  SlackProjectSettings,
} from "@qltysh/fabro-api-client";

/** The server's defaults for settings a stored project may leave out. */
export const GITHUB_DEFAULTS: Required<GithubProjectSettings> = {
  comment_commands: true,
  label_triggers: false,
  max_active_triggered_runs: 3,
};

export const SLACK_DEFAULTS: Required<SlackProjectSettings> = {
  channel_id: null,
  channel_name: null,
  allow_start: true,
  notify: ["run.completed", "run.failed"],
};

export const NOTIFY_EVENTS: { event: ProjectNotifyEvent; label: string }[] = [
  { event: "run.started", label: "Run started" },
  { event: "run.completed", label: "Run completed" },
  { event: "run.failed", label: "Run failed" },
  { event: "release.waiting", label: "Release waiting for approval" },
  { event: "release.published", label: "Release published" },
  { event: "release.deployed", label: "Release deployed" },
  { event: "release.failed", label: "Release failed" },
  { event: "release.rolled_back", label: "Release rolled back" },
];

export function githubSettings(project: Project): Required<GithubProjectSettings> {
  return { ...GITHUB_DEFAULTS, ...project.settings.github };
}

export function slackSettings(project: Project): Required<SlackProjectSettings> {
  return { ...SLACK_DEFAULTS, ...project.settings.slack };
}

export function triggerWorkflows(project: Project): string[] {
  return project.settings.trigger_workflows ?? ["brief", "explore"];
}

/** The project as a replace request, with `change` applied. */
export function replaceRequest(
  project: Project,
  change: {
    name?: string;
    default_branch?: string;
    environment_id?: string;
    settings?: (settings: ProjectSettings) => ProjectSettings;
  } = {},
): ReplaceProjectRequest {
  const settings: ProjectSettings = {
    ...project.settings,
    trigger_workflows: triggerWorkflows(project),
    github: githubSettings(project),
    slack: slackSettings(project),
  };
  return {
    name: change.name ?? project.name,
    default_branch: change.default_branch ?? project.default_branch,
    environment_id: change.environment_id ?? project.environment_id,
    settings: change.settings ? change.settings(settings) : settings,
  };
}

export function withGithub(
  project: Project,
  patch: Partial<GithubProjectSettings>,
): ReplaceProjectRequest {
  return replaceRequest(project, {
    settings: (settings) => ({ ...settings, github: { ...settings.github, ...patch } }),
  });
}

export function withSlack(
  project: Project,
  patch: Partial<SlackProjectSettings>,
): ReplaceProjectRequest {
  return replaceRequest(project, {
    settings: (settings) => ({ ...settings, slack: { ...settings.slack, ...patch } }),
  });
}

export function withTriggerWorkflow(
  project: Project,
  workflow: string,
  allowed: boolean,
): ReplaceProjectRequest {
  return replaceRequest(project, {
    settings: (settings) => {
      const current = settings.trigger_workflows ?? [];
      const next = allowed
        ? current.includes(workflow)
          ? current
          : [...current, workflow]
        : current.filter((slug) => slug !== workflow);
      return { ...settings, trigger_workflows: next };
    },
  });
}

export function toggleNotify(
  notify: ProjectNotifyEvent[],
  event: ProjectNotifyEvent,
  on: boolean,
): ProjectNotifyEvent[] {
  const without = notify.filter((existing) => existing !== event);
  return on
    ? NOTIFY_EVENTS.map((entry) => entry.event).filter(
        (candidate) => candidate === event || without.includes(candidate),
      )
    : without;
}

export function deliveryModeLabel(mode: GithubDeliveryMode): string {
  switch (mode) {
    case "webhook":
      return "Webhooks";
    case "funnel":
      return "Webhooks through Tailscale Funnel";
    case "poll":
      return "Polling every minute";
  }
}

export function deliveryModeHelp(mode: GithubDeliveryMode): string {
  switch (mode) {
    case "webhook":
      return "GitHub sends events to this server's public URL as they happen.";
    case "funnel":
      return "GitHub sends events through a Tailscale Funnel to this server.";
    case "poll":
      return "GitHub cannot reach this server, so Fabro checks for new comments and labels every minute. Replies can take up to a minute.";
  }
}

export function triggerOutcomeLabel(outcome: GithubTriggerOutcome): string {
  switch (outcome) {
    case "received":
      return "received";
    case "started":
      return "started a run";
    case "ignored":
      return "ignored";
    case "refused":
      return "refused";
  }
}

export type CheckItem = { ok: boolean; text: string };

/** The GitHub status as checks, in the order a person fixes them. */
export function githubChecks(github: ProjectGithubIntegration): CheckItem[] {
  if (!github.configured) {
    return [{ ok: false, text: "GitHub is not configured on this server." }];
  }
  const checks: CheckItem[] = [
    github.repository_access
      ? { ok: true, text: "Fabro can reach the repository." }
      : { ok: false, text: "The GitHub App is not installed on this repository." },
  ];
  if (github.repository_access) {
    checks.push(
      github.missing_permissions.length === 0
        ? { ok: true, text: "The App has every permission Fabro needs." }
        : {
            ok: false,
            text: `The App is missing permissions: ${github.missing_permissions.join(", ")}.`,
          },
    );
  }
  if (github.delivery_mode !== "poll") {
    checks.push(
      github.missing_events.length === 0
        ? { ok: true, text: "The App subscribes to every event Fabro uses." }
        : {
            ok: false,
            text: `The App does not subscribe to: ${github.missing_events.join(", ")}.`,
          },
    );
  }
  return checks;
}
