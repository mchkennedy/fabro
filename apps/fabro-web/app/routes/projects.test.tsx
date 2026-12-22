import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import type { AttentionItem, PaginatedRunList, Project } from "@qltysh/fabro-api-client";

import { makeAttentionItem, makeProject, makeProjectRun, runPage } from "../lib/project-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let projects: Project[] = [];
let activeRuns: PaginatedRunList = runPage([]);
let attention: AttentionItem[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useProjects: () => ({ data: { data: projects }, isLoading: false, error: undefined }),
  useProjectRuns: () => ({ data: activeRuns, isLoading: false, error: undefined }),
  useAttention: () => ({ data: { data: attention }, isLoading: false, error: undefined }),
}));

const { default: Projects } = await import("./projects");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/projects"]}>
        <Projects />
      </MemoryRouter>,
    );
  });
  return textContent(renderer.root);
}

describe("Projects list", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    attention = [];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("leads to onboarding when there are no projects", () => {
    projects = [];
    const text = render();
    expect(text).toContain("Add your first project");
    const links = renderer.root.findAll((node) => node.props.to === "/projects/new");
    expect(links.length).toBeGreaterThan(0);
  });

  test("shows one card per project with its repository and active runs", () => {
    projects = [makeProject(), makeProject({ id: "api", name: "API", repository: "acme/api" })];
    activeRuns = runPage([makeProjectRun("run-1"), makeProjectRun("run-2")]);
    const text = render();
    expect(text).toContain("Web app");
    expect(text).toContain("acme/web-app");
    expect(text).toContain("API");
    expect(text).toContain("2 active runs");
    const cards = renderer.root.findAll(
      (node) => typeof node.props.to === "string" && node.props.to.startsWith("/projects/") && node.props.to !== "/projects/new",
    );
    expect(cards.map((node) => node.props.to)).toEqual(["/projects/web-app", "/projects/api"]);
  });

  test("counts what needs a response on each project", () => {
    projects = [makeProject(), makeProject({ id: "api", name: "API", repository: "acme/api" })];
    activeRuns = runPage([]);
    attention = [
      makeAttentionItem(),
      makeAttentionItem({ run_id: "run-2", kind: "approval" }),
      makeAttentionItem({ kind: "release_due", run_id: null, release_id: "rel-1", project_id: "api" }),
    ];
    const text = render();
    expect(text).toContain("2 need a response");
    expect(text).toContain("1 needs a response");
  });
});
