import type {
  AttentionItem,
  PaginatedRunList,
  Project,
  ProjectIntegrations,
  ProjectWorkflowCatalog,
  Run,
} from "@qltysh/fabro-api-client";

import { TEST_PRINCIPAL, makeUsage } from "./test-fixtures";

/** A project as the server returns it, for tests. */
export function makeProject(overrides: Partial<Project> = {}): Project {
  return {
    id: "web-app",
    revision: "a".repeat(64),
    name: "Web app",
    repository: "acme/web-app",
    default_branch: "main",
    environment_id: "default",
    settings: {
      version: 1,
      trigger_workflows: ["brief", "explore"],
      github: { comment_commands: true, label_triggers: false, max_active_triggered_runs: 3 },
      slack: { channel_id: null, channel_name: null, allow_start: true, notify: ["run.completed", "run.failed"] },
    },
    created_by: TEST_PRINCIPAL,
    created_at: "2026-12-01T10:00:00Z",
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

/** A run summary on a project's repository, for tests. */
export function makeProjectRun(id: string, overrides: Partial<Run> = {}): Run {
  return {
    id,
    goal: `Run ${id}`,
    title: `Run ${id}`,
    workflow: { slug: "brief", name: "brief", graph_name: null, node_count: 0, edge_count: 0 },
    automation: null,
    repository: { name: "acme/web-app", origin_url: null, provider: "github" },
    created_by: TEST_PRINCIPAL,
    origin: { kind: "api" },
    labels: {},
    lifecycle: {
      status: { kind: "running" },
      approval: null,
      pending_control: null,
      queue_position: null,
      error: null,
      archived: false,
      archived_at: null,
    },
    sandbox: null,
    models: [],
    source_directory: null,
    timestamps: {
      created_at: "2026-12-01T12:00:00Z",
      started_at: "2026-12-01T12:01:00Z",
      last_event_at: "2026-12-01T12:04:00Z",
      completed_at: null,
    },
    usage: makeUsage(),
    size: "XS",
    diff: null,
    pull_request: null,
    current_question: null,
    superseded_by: null,
    retried_from: null,
    links: { web: null },
    ...overrides,
  } as Run;
}

export function runPage(runs: Run[]): PaginatedRunList {
  return { data: runs, meta: { has_more: false, total: runs.length } };
}

/** A workflow catalog with `brief`, `explore` and one other workflow. */
export function makeCatalog(overrides: Partial<ProjectWorkflowCatalog> = {}): ProjectWorkflowCatalog {
  const requestInputs = [
    { name: "issue_number", default: "", required: false },
    { name: "request", default: null, required: true },
  ];
  return {
    setup: "ready",
    branch: "main",
    commit: "4f1c2a9e8b7d6c5f4e3d2c1b0a9f8e7d6c5b4a39",
    workflows: [
      { slug: "brief", description: "Investigate a request", inputs: requestInputs },
      { slug: "deliver", description: "Ship a change", inputs: [] },
      { slug: "explore", description: "Compare options", inputs: requestInputs },
    ],
    ...overrides,
  };
}

/** An attention item on the `web-app` project, for tests. */
export function makeAttentionItem(overrides: Partial<AttentionItem> = {}): AttentionItem {
  return {
    run_id: "run-1",
    release_id: null,
    rollback: false,
    project_id: "web-app",
    kind: "question",
    title: "Investigate login",
    workflow: "brief",
    summary: "Known enough to build?",
    at: "2026-12-01T12:04:00Z",
    ...overrides,
  };
}

/** A project's integration status, for tests: everything ready. */
export function makeIntegrations(
  overrides: {
    github?: Partial<ProjectIntegrations["github"]>;
    slack?: Partial<ProjectIntegrations["slack"]>;
    mcp?: Partial<ProjectIntegrations["mcp"]>;
  } = {},
): ProjectIntegrations {
  return {
    github: {
      configured: true,
      repository_access: true,
      install_url: null,
      missing_permissions: [],
      delivery_mode: "webhook",
      webhook_url: "https://fabro.example.com/api/v1/webhooks/github",
      subscribed_events: ["issue_comment", "issues", "push"],
      missing_events: [],
      app_settings_url: "https://github.com/settings/apps/fabro",
      last_delivery: null,
      ...overrides.github,
    },
    slack: {
      status: "connected",
      team: "Acme",
      channel_id: null,
      channel_name: null,
      channel_reachable: null,
      ...overrides.slack,
    },
    mcp: { server_url: "https://fabro.example.com", ...overrides.mcp },
  };
}
