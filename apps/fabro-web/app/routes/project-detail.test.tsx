import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type { PaginatedRunList, Project } from "@qltysh/fabro-api-client";

import { makeProject, makeProjectRun, runPage } from "../lib/project-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let project: Project | null = makeProject();
let runs: PaginatedRunList = runPage([]);
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useProject: () => ({ data: project, isLoading: false, error: undefined, mutate: () => Promise.resolve() }),
  useProjectRuns: () => ({
    data: runs,
    isLoading: false,
    isValidating: false,
    error: undefined,
    mutate: () => Promise.resolve(),
  }),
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

  test("says when nothing is running", () => {
    runs = runPage([]);
    expect(render()).toContain("Nothing is running on this project.");
  });

  test("reports a missing project", () => {
    project = null;
    expect(render()).toContain("Project not found");
  });
});
