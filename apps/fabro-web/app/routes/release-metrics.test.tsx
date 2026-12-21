/**
 * The Metrics view and a release's own figures over a stubbed API: plenty of
 * history, too little for a trend, and none at all.
 */
import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import { SWRConfig } from "swr";
import type {
  Release,
  ReleaseMetrics,
  ReleaseMetricsPoint,
  ReleaseTrack,
} from "@qltysh/fabro-api-client";

import { settle, treeText } from "../components/interview-answer-test-utils";
import { makeCatalog, makeProject } from "../lib/project-fixtures";
import {
  deploymentsOf,
  makeReference,
  makeRelease,
  makeTrack,
  makeUnreleased,
  releaseList,
} from "../lib/release-fixtures";
import { setupReactTestEnv } from "../lib/test-utils";

mock.module("@headlessui/react", () => ({
  Dialog: ({ open, children }: any) => (open === false ? null : createElement("div", null, children)),
  DialogPanel: ({ children }: any) => createElement("div", null, children),
  DialogTitle: ({ children }: any) => createElement("h2", null, children),
  Menu: ({ children }: any) => createElement("div", null, children),
  MenuButton: ({ children }: any) => createElement("button", { type: "button" }, children),
  MenuItems: ({ children }: any) => createElement("div", null, children),
  MenuItem: ({ children }: any) => children,
  Switch: () => null,
}));

const { generatedAxios } = await import("../lib/api-client");
const { default: ProjectReleaseMetrics } = await import("./project-release-metrics");
const { default: ProjectRelease } = await import("./project-release");
mock.restore();

const DAY = 86_400;

function point(version: string, overrides: Partial<ReleaseMetricsPoint> = {}): ReleaseMetricsPoint {
  return {
    release: makeReference(version),
    recorded: true,
    released_at: "2026-12-01T10:00:00Z",
    changes: 4,
    truncated: false,
    changes_with_run: 3,
    lead_time_seconds: 2 * DAY,
    deploy_lead_time_seconds: null,
    unplanned: 1,
    cuts: 1,
    rollbacks: 0,
    gate_answers: 1,
    cost_usd_micros: 2_500_000,
    unpriced_runs: 0,
    ...overrides,
  };
}

function metricsOf(series: ReleaseMetricsPoint[], overrides: Partial<ReleaseMetrics> = {}): ReleaseMetrics {
  const n = series.length;
  return {
    track_id: "production",
    from: "2026-09-22T00:00:00Z",
    to: "2026-12-21T00:00:00Z",
    releases: n,
    undated: 0,
    lead_time: { covered: n, left_out: [], changes: 3 * n, changes_without_run: n, median_seconds: n ? 2 * DAY : null },
    deploy_lead_time: null,
    unplanned: { covered: n, left_out: [], count: n, of: 4 * n },
    recut: { covered: n, left_out: [], count: 0, of: n },
    rolled_back: { covered: n, left_out: [], count: 0, of: n },
    gate_answers: { covered: n, left_out: [], total: n },
    cost: { covered: n, left_out: [], median_usd_micros: n ? 2_500_000 : null, total_usd_micros: 2_500_000 * n, unpriced_runs: 0 },
    series,
    ...overrides,
  };
}

/** Six releases, one of them cut twice and one made outside Fabro. */
const PLENTY = metricsOf(
  [
    point("1.0.0", { lead_time_seconds: 3 * DAY }),
    point("1.1.0", { lead_time_seconds: 4 * DAY }),
    point("1.2.0", { cuts: 2, gate_answers: 3 }),
    point("1.3.0", {
      recorded: false,
      changes: null,
      changes_with_run: null,
      lead_time_seconds: null,
      unplanned: null,
      cuts: null,
      gate_answers: null,
      cost_usd_micros: null,
    }),
    point("1.4.0", { lead_time_seconds: DAY, rollbacks: 1 }),
    point("1.5.0", { lead_time_seconds: DAY / 2 }),
  ],
  {
    releases: 6,
    lead_time: {
      covered: 5,
      left_out: [{ reason: "changes_unknown", releases: 1 }],
      changes: 15,
      changes_without_run: 5,
      median_seconds: 2 * DAY,
    },
    recut: { covered: 5, left_out: [{ reason: "not_recorded", releases: 1 }], count: 1, of: 5 },
    rolled_back: { covered: 6, left_out: [], count: 1, of: 6 },
  },
);

let tracks: ReleaseTrack[];
let metrics: Record<string, ReleaseMetrics>;
let release: Release;
let queries: string[];
let tree: TestRenderer.ReactTestRenderer;
let teardown: () => void;
const originalAdapter = generatedAxios.defaults.adapter;

function answer(path: string, query: URLSearchParams): [number, unknown] {
  if (path === "/projects/web-app") return [200, makeProject()];
  if (path === "/projects/web-app/workflows") return [200, makeCatalog()];
  if (path === "/projects/web-app/release-tracks") return [200, { data: tracks }];
  if (path === "/projects/web-app/unreleased") return [200, makeUnreleased()];
  if (path === "/projects/web-app/releases") return [200, releaseList([release])];
  if (path === "/projects/web-app/release-metrics") {
    queries.push(query.toString());
    const key = query.get("release") ?? query.get("track") ?? "production";
    const found = metrics[key];
    if (!found) return [404, { errors: [{ status: "404", detail: "not found" }] }];
    return [200, found];
  }
  if (path.endsWith("/deployments")) return [200, deploymentsOf()];
  if (path.endsWith("/questions")) return [200, { data: [], meta: { has_more: false } }];
  if (path.startsWith("/projects/web-app/releases/")) return [200, release];
  return [404, { errors: [{ status: "404", detail: `no ${path}` }] }];
}

async function open(path: string): Promise<string> {
  act(() => {
    tree = TestRenderer.create(
      <MemoryRouter initialEntries={[path]}>
        <SWRConfig value={{ provider: () => new Map(), dedupingInterval: 0, shouldRetryOnError: false }}>
          <Routes>
            <Route path="/projects/:id/release-metrics" element={<ProjectReleaseMetrics />} />
            <Route path="/projects/:id/releases/:release" element={<ProjectRelease />} />
          </Routes>
        </SWRConfig>
      </MemoryRouter>,
      { createNodeMock: () => null },
    );
  });
  await settle();
  await settle();
  await settle();
  return treeText(tree);
}

const sparklines = () => tree.root.findAll((node) => node.type === "svg" && node.props.role === "img");
const linksTo = (to: string) =>
  tree.root.findAll((node) => node.type === "a" && node.props.href === to).length;

beforeEach(() => {
  teardown = setupReactTestEnv();
  tracks = [makeTrack()];
  metrics = { production: PLENTY };
  release = makeRelease({ id: "rel-1.5.0", version: "1.5.0", tag: "v1.5.0", status: "published" });
  queries = [];
  generatedAxios.defaults.adapter = async (config) => {
    const url = new URL(config.url ?? "", "http://fabro.test");
    const [status, data] = answer(url.pathname.replace(/^\/api\/v1/, ""), url.searchParams);
    const response = { data, status, statusText: String(status), headers: {}, config };
    if (status >= 400) {
      throw Object.assign(new Error(`Request failed with status ${status}`), {
        isAxiosError: true,
        config,
        response,
      });
    }
    return response;
  };
});

afterEach(() => {
  act(() => tree?.unmount());
  generatedAxios.defaults.adapter = originalAdapter;
  teardown();
});

describe("Release metrics", () => {
  test("show each measure with its number, coverage, trend and definition", async () => {
    const text = await open("/projects/web-app/release-metrics");
    expect(text).toContain("6 releases in the last 90 days");
    expect(text).toContain("Lead time to release");
    expect(text).toContain("2 days");
    expect(text).toContain("Based on 5 of 6 releases");
    expect(text).toContain("Left out: 1 release has changes that have not been worked out yet.");
    expect(text).toContain("5 changes that no run made have no start and are not counted.");
    expect(text).toContain("1 of 5 releases needed more than one release run.");
    expect(text).toContain("1 of 6 releases had a rollback started.");
    expect(text).toContain("Left out: 1 release was made outside Fabro.");
    expect(text).toContain("How this is counted");
    expect(text).toContain("The median over every such change.");
    expect(text).not.toContain("Lead time to deployment");
    // Lead time has five known values, so it has a trend.
    expect(sparklines().length).toBeGreaterThan(0);
    expect(text).toContain("outside Fabro");
    expect(text).toContain("not worked out");
    expect(linksTo("/projects/web-app/releases/rel-1.5.0")).toBe(1);
    expect(queries).toEqual(["track=production&days=90"]);
  });

  test("with two releases show the numbers and no trend", async () => {
    metrics.production = metricsOf([point("1.0.0"), point("1.1.0")]);
    const text = await open("/projects/web-app/release-metrics?days=30");
    expect(queries).toEqual(["track=production&days=30"]);
    expect(text).toContain("2 releases in the last 30 days");
    expect(text).toContain("they show what happened, not a trend");
    expect(text).toContain("Too few releases for a trend");
    expect(text).toContain("Based on all 2 releases");
    expect(sparklines()).toHaveLength(0);
  });

  test("with no releases say so instead of showing zeros", async () => {
    metrics.production = metricsOf([], { undated: 1 });
    const text = await open("/projects/web-app/release-metrics?days=365");
    expect(text).toContain("No releases in the last year");
    expect(text).toContain("1 published release has no known date and is in no period.");
    expect(text).not.toContain("Lead time to release");
    expect(text).not.toContain("0%");
  });

  test("take the track from the switcher and show its deploy lead time", async () => {
    tracks = [
      makeTrack(),
      makeTrack({ id: "beta", name: "Beta", is_default: false, deploy_target: "staging" }),
    ];
    metrics.beta = metricsOf([point("1.0.0-beta.1", { deploy_lead_time_seconds: 3 * DAY })], {
      track_id: "beta",
      deploy_lead_time: {
        covered: 1,
        left_out: [],
        changes: 3,
        changes_without_run: 0,
        median_seconds: 3 * DAY,
      },
    });
    const text = await open("/projects/web-app/release-metrics?track=beta");
    expect(queries).toEqual(["track=beta&days=90"]);
    expect(text).toContain("Lead time to deployment");
    expect(text).toContain("were running on staging within 3 days");
    expect(linksTo("/projects/web-app/release-metrics")).toBeGreaterThan(0);
  });

  test("show the server's refusal", async () => {
    metrics = {};
    const text = await open("/projects/web-app/release-metrics");
    expect(text).not.toContain("Working out metrics");
    expect(text).not.toContain("Lead time to release");
  });
});

describe("A published release's figures", () => {
  test("come from the metrics of that release alone", async () => {
    metrics["v1.5.0"] = metricsOf([
      point("1.5.0", { lead_time_seconds: 36 * 3600, cuts: 2, gate_answers: 3, unpriced_runs: 1 }),
    ]);
    const text = await open("/projects/web-app/releases/rel-1.5.0");
    expect(queries).toContain("release=v1.5.0");
    expect(text).toContain("Figures");
    expect(text).toContain("36 hours");
    expect(text).toContain("over 3 of 4 changes");
    expect(text).toContain("1 of 4");
    expect(text).toContain("3 answers at its gates");
    expect(text).toContain("1 run without a known cost");
    expect(linksTo("/projects/web-app/release-metrics")).toBe(1);
  });

  test("say why a figure is missing", async () => {
    metrics["v1.5.0"] = metricsOf(
      [point("1.5.0", { changes: null, changes_with_run: null, lead_time_seconds: null, unplanned: null, cost_usd_micros: null })],
      { unplanned: { covered: 0, left_out: [{ reason: "changes_unknown", releases: 1 }], count: 0, of: 0 } },
    );
    const text = await open("/projects/web-app/releases/rel-1.5.0");
    expect(text).toContain("Its changes have not been worked out yet.");
    expect(text).toContain("It has changes that have not been worked out yet.");
  });

  test("are not asked for before the release is published", async () => {
    release = makeRelease({ id: "rel-1.5.0", version: "1.5.0", tag: "v1.5.0", status: "planned" });
    const text = await open("/projects/web-app/releases/rel-1.5.0");
    expect(queries).toEqual([]);
    expect(text).not.toContain("Figures");
  });
});
