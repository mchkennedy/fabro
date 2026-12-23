import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type {
  AttentionItem,
  PaginatedRunList,
  PaginatedReleaseList,
  Project,
  ProjectWorkflowCatalog,
  ReleaseTrack,
} from "@qltysh/fabro-api-client";

import {
  makeAttentionItem,
  makeCatalog,
  makeProject,
  makeProjectRun,
  runPage,
} from "../lib/project-fixtures";
import {
  deploymentsOf,
  makeDeployment,
  makeRelease,
  makeReleaseRun,
  makeTrack,
  releaseList,
} from "../lib/release-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let project: Project | null = makeProject();
let runs: PaginatedRunList = runPage([]);
let catalog: ProjectWorkflowCatalog | null = makeCatalog();
let attention: AttentionItem[] = [];
let releases: PaginatedReleaseList = releaseList([]);
let tracks: ReleaseTrack[] = [];
let attentionMine: boolean[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useAuthMe: () => ({ data: undefined }),
  useProject: () => ({ data: project, isLoading: false, error: undefined, mutate: () => Promise.resolve() }),
  useProjectRuns: () => ({
    data: runs,
    isLoading: false,
    isValidating: false,
    error: undefined,
    mutate: () => Promise.resolve(),
  }),
  useProjectAttention: (_id: string, opts: { mine?: boolean }) => {
    attentionMine.push(opts.mine ?? false);
    return { data: { data: attention }, isLoading: false, error: undefined };
  },
  useReleaseDeployments: () => ({ data: undefined, isLoading: false, error: undefined }),
  useReleases: () => ({ data: releases, isLoading: false, error: undefined }),
  useReleaseTracks: () => ({ data: { data: tracks }, isLoading: false, error: undefined }),
  useProjectWorkflows: () => ({
    data: catalog,
    isLoading: false,
    error: undefined,
    mutate: () => Promise.resolve(),
  }),
}));
// The launch dialog has its own tests; here it only has to open.
mock.module("../components/projects/launch-dialog", () => ({
  LaunchDialog: ({ workflow }: { workflow: { slug: string } }) =>
    createElement("dialog", { "aria-label": "Launch" }, `Launching ${workflow.slug}`),
}));
// The run table has its own tests; here it only has to receive the page.
mock.module("../components/runs-list/runs-list-view", () => ({
  RunsListView: ({ data }: { data?: PaginatedRunList }) =>
    createElement("output", { "aria-label": "Run table" }, `${data?.data.length ?? 0} runs`),
}));

const { default: ProjectDetail } = await import("./project-detail");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/projects/web-app"]}>
        <Routes>
          <Route path="/projects/:id" element={<ProjectDetail />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  return textContent(renderer.root);
}

describe("Project overview", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    project = makeProject();
    catalog = makeCatalog();
    attention = [];
    releases = releaseList([]);
    tracks = [];
    attentionMine = [];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("shows the project, its active runs and its run list", () => {
    runs = runPage([makeProjectRun("run-1", { title: "Investigate login" })]);
    const text = render();
    expect(text).toContain("Web app");
    expect(text).toContain("acme/web-app · main");
    expect(text).toContain("Active runs");
    expect(text).toContain("Investigate login");
    expect(text).toContain("1 runs");
    expect(renderer.root.findAll((node) => node.props.to === "/runs/run-1").length).toBe(1);
  });

  test("shows the project id beside its name only when they differ", () => {
    const idBadges = () =>
      renderer.root.findAll(
        (node) => node.type === "span" && node.props.className === "font-mono text-xs text-fg-muted",
      );
    render();
    expect(idBadges().map((node) => textContent(node))).toEqual(["web-app"]);
    act(() => renderer.unmount());

    project = makeProject({ id: "regcom", name: "regcom" });
    render();
    expect(idBadges()).toHaveLength(0);
    expect(renderer.root.findAllByType("h2").some((node) => textContent(node) === "regcom")).toBe(true);
  });

  test("leads to the project's releases", () => {
    const text = render();
    expect(text).toContain("Nothing is planned or released yet.");
    expect(
      renderer.root.findAll((node) => node.type === "a" && node.props.href === "/projects/web-app/releases").length,
    ).toBe(2);
  });

  test("shows the release waiting for approval, and labels its run as one", () => {
    releases = releaseList([
      makeRelease({ version: "1.7.0" }),
      makeRelease({ status: "waiting_for_approval", run: makeReleaseRun() }),
    ]);
    attention = [
      makeAttentionItem({
        kind: "question",
        run_id: "run-rel",
        release_id: "rel-1.5.0",
        title: "Release v1.5.0",
      }),
    ];
    const text = render();
    expect(text).toContain("Next release");
    expect(text).toContain("Read the draft notes and answer");
    expect(text).not.toContain("v1.7.0");
    expect(
      renderer.root.findAll((node) => node.type === "a" && node.props.href === "/projects/web-app/releases/rel-1.5.0")
        .length,
    ).toBe(2);
    expect(renderer.root.findAll((node) => node.type === "a" && node.props.href === "/runs/run-rel").length).toBe(0);
  });

  test("shows what runs on each deploy target, or why it can't", () => {
    tracks = [
      makeTrack({ deploy_target: "production" }),
      makeTrack({ id: "beta", deploy_target: "staging", is_default: false }),
    ];
    releases = releaseList([
      makeRelease({ version: "1.7.0" }),
      makeRelease({ version: "1.4.0", status: "deployed", deployments: deploymentsOf(makeDeployment()) }),
    ]);
    let text = render();
    expect(text).toContain("On productionv1.4.0 since Dec 3, 2026, 11:05 UTC");
    expect(text).toContain("On stagingNo release is known to run here.");
    act(() => renderer.unmount());
    const unavailable = { code: "missing_permission", detail: "no" } as const;
    releases = releaseList([makeRelease({ deployments: { ...deploymentsOf(), unavailable } })]);
    text = render();
    expect(text).toContain("The GitHub panel in the project's settings lists what is missing.");
    expect(text).not.toContain("On production");
  });

  test("says when nothing is running", () => {
    runs = runPage([]);
    expect(render()).toContain("Nothing is running on this project.");
  });

  test("offers brief and exploration buttons and lists every workflow", () => {
    const text = render();
    expect(text).toContain("New brief");
    expect(text).toContain("New exploration");
    expect(text).toContain("Workflows");
    expect(text).toContain("deliver");
    expect(text).toContain("Read from main at 4f1c2a9");
    const start = renderer.root.find((node) => node.props["aria-label"] === "Start deliver");
    act(() => start.props.onClick());
    expect(textContent(renderer.root)).toContain("Launching deliver");
  });

  test("has no shortcut for a workflow the branch lacks", () => {
    catalog = makeCatalog({
      workflows: [{ slug: "deliver", description: null, inputs: [] }],
    });
    const text = render();
    expect(text).not.toContain("New brief");
    expect(text).not.toContain("New exploration");
  });

  test("points an unset repository at setup", () => {
    catalog = makeCatalog({ setup: "not_set_up", workflows: [] });
    const text = render();
    expect(text).toContain("has no .fabro/workflows yet.");
    expect(renderer.root.findAll((node) => node.props.to === "/repositories/setup").length).toBe(1);
  });

  test("lists what needs a response and can narrow it to mine", () => {
    attention = [
      makeAttentionItem(),
      makeAttentionItem({ run_id: "run-2", kind: "failed", title: "Fix flaky test", summary: "the checks failed" }),
    ];
    const text = render();
    expect(text).toContain("Needs a response");
    expect(text).toContain("Question");
    expect(text).toContain("Known enough to build?");
    expect(text).toContain("Failed");
    expect(text).toContain("the checks failed");
    expect(renderer.root.findAll((node) => node.props.to === "/runs/run-2").length).toBe(1);

    const mine = renderer.root.find(
      (node) => node.type === "button" && node.props["aria-pressed"] === false && textContent(node) === "Mine",
    );
    act(() => mine.props.onClick());
    expect(attentionMine.at(-1)).toBe(true);
  });

  test("says when nothing needs a response", () => {
    expect(render()).toContain("Nothing needs a response.");
  });

  test("reports a missing project", () => {
    project = null;
    expect(render()).toContain("Project not found");
  });
});
