import type {
  PaginatedReleaseList,
  PlannedItem,
  PlannedItemRun,
  PlanningCapabilities,
  Release,
  ReleaseChange,
  ReleaseDeployment,
  ReleaseReference,
  ReleaseRollback,
  ReleasePlan,
  ReleaseRun,
  ReleaseSchedule,
  ReleaseTrack,
  UnreleasedChanges,
} from "@qltysh/fabro-api-client";

import { TEST_PRINCIPAL } from "./test-fixtures";

/** A planned release of the `web-app` project, for tests. */
export function makeRelease(overrides: Partial<Release> = {}): Release {
  const version = overrides.version ?? "1.5.0";
  return {
    id: `rel-${version}`,
    recorded: true,
    revision: "b".repeat(64),
    project_id: "web-app",
    track_id: "production",
    name: null,
    version,
    tag: `v${version}`,
    prerelease: false,
    target_date: null,
    status: "planned",
    run: null,
    pull_request: null,
    base_tag: null,
    head_sha: null,
    publication: null,
    promoted_from: null,
    promoted_to: [],
    can_promote_to: [],
    candidate: null,
    deployments: { unavailable: null, truncated: false, data: [] },
    rollbacks: [],
    change_count: null,
    changes: null,
    schedule: null,
    landing: null,
    divergence: null,
    plan: null,
    cancelled_at: null,
    created_by: TEST_PRINCIPAL,
    created_at: "2026-12-01T10:00:00Z",
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

export function makeReleaseRun(overrides: Partial<ReleaseRun> = {}): ReleaseRun {
  return {
    id: "run-rel",
    title: "Release v1.5.0",
    status: { kind: "running" },
    stage: null,
    question: null,
    failure: null,
    created_at: "2026-12-01T12:00:00Z",
    completed_at: null,
    ...overrides,
  };
}

export function makeChange(overrides: Partial<ReleaseChange> = {}): ReleaseChange {
  return {
    commit: "a1b2c3d4e5f60718293a4b5c6d7e8f9001122334",
    title: "Retry failed webhooks",
    author: { name: "Maya", login: "maya" },
    committed_at: "2026-12-01T09:00:00Z",
    pull_request: { number: 412, url: "https://github.com/acme/web-app/pull/412" },
    run: { id: "run-1", title: "Implement webhook retries", workflow: "deliver", cost_usd_micros: null },
    ...overrides,
  };
}

/** One change a run made and one a person pushed. */
export const TEST_CHANGES: ReleaseChange[] = [
  makeChange(),
  makeChange({
    commit: "0f9e8d7c6b5a49382716051423324150617283940",
    title: "Bump the base image",
    author: { name: "Theo", login: null },
    pull_request: null,
    run: null,
  }),
];

export function makeTrack(overrides: Partial<ReleaseTrack> = {}): ReleaseTrack {
  return {
    id: "production",
    revision: "c".repeat(64),
    project_id: "web-app",
    name: "Production",
    is_default: true,
    tag_prefix: "v",
    suffix: null,
    version_scheme: "semver",
    branch: null,
    workflow: "release",
    cadence: null,
    cut: "automatic",
    promotes_from: null,
    deploy_target: null,
    created_at: "2026-12-01T10:00:00Z",
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

export function makeUnreleased(overrides: Partial<UnreleasedChanges> = {}): UnreleasedChanges {
  return {
    track: makeTrack(),
    branch: "main",
    base_tag: "v1.4.0",
    base_commit: "9".repeat(40),
    head_commit: TEST_CHANGES[0].commit,
    suggested_version: "1.6.0",
    candidate: null,
    changes: { data: TEST_CHANGES, truncated: false },
    divergence: null,
    ...overrides,
  };
}

export function releaseList(
  data: Release[],
  overrides: Partial<PaginatedReleaseList> = {},
): PaginatedReleaseList {
  return {
    data,
    meta: { has_more: false, total: data.length },
    untracked_tags: { data: [], total: 0 },
    ...overrides,
  };
}

/** What Fabro's own planning provider allows: everything. */
export const ALL_CAPABILITIES: PlanningCapabilities = {
  create: true,
  edit: true,
  assign: true,
  reorder: true,
  delete: true,
};

/** What a provider allows that Fabro may only read. */
export const READ_ONLY_CAPABILITIES: PlanningCapabilities = {
  create: false,
  edit: false,
  assign: false,
  reorder: false,
  delete: false,
};

export function makeItem(overrides: Partial<PlannedItem> = {}): PlannedItem {
  return {
    provider: "fabro",
    key: "item-1",
    title: "Webhook retries",
    slug: null,
    url: null,
    release_id: null,
    position: 0,
    state: "planned",
    runs: [],
    shipped_in: [],
    ...overrides,
  };
}

export function makeItemRun(overrides: Partial<PlannedItemRun> = {}): PlannedItemRun {
  return {
    id: "run-1",
    title: "Implement webhook retries",
    workflow: "deliver",
    status: { kind: "succeeded", reason: "completed" },
    link: "started",
    pull_request: null,
    created_at: "2026-12-01T08:00:00Z",
    ...overrides,
  };
}

export function makePlan(overrides: Partial<ReleasePlan> = {}): ReleasePlan {
  return {
    provider: "fabro",
    capabilities: ALL_CAPABILITIES,
    unavailable: null,
    items: [],
    reconciliation: null,
    ...overrides,
  };
}

export function makeSchedule(overrides: Partial<ReleaseSchedule> = {}): ReleaseSchedule {
  return {
    due_at: "2026-12-17T09:00:00Z",
    due: false,
    automatic: true,
    refusal: null,
    ...overrides,
  };
}

export function makeReference(version: string, track = "production"): ReleaseReference {
  return { id: `rel-${version}`, track_id: track, version, tag: `v${version}` };
}

/** A deployment to `production` that runs there now. */
export function makeDeployment(overrides: Partial<ReleaseDeployment> = {}): ReleaseDeployment {
  return {
    id: 1,
    target: "production",
    state: "current",
    matched_by: "tag",
    commit: "9".repeat(40),
    created_at: "2026-12-03T11:00:00Z",
    deployed_at: "2026-12-03T11:05:00Z",
    ended_at: null,
    replaced: null,
    replaced_by: null,
    url: null,
    log_url: null,
    ...overrides,
  };
}

/** What a release has with `data` as its deployments. */
export function deploymentsOf(...data: ReleaseDeployment[]): Release["deployments"] {
  return { unavailable: null, truncated: false, data };
}

export function makeRollback(overrides: Partial<ReleaseRollback> = {}): ReleaseRollback {
  return {
    run_id: "run-back",
    to: makeReference("1.4.0"),
    deploy_target: "production",
    status: "in_progress",
    pull_request: null,
    run: makeReleaseRun({ id: "run-back", title: "Roll back v1.5.0 to v1.4.0" }),
    started_by: TEST_PRINCIPAL,
    created_at: "2026-12-04T10:00:00Z",
    ...overrides,
  };
}
