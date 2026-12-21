import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import type { AttentionItem } from "@qltysh/fabro-api-client";

import { makeAttentionItem, makeProject } from "../../lib/project-fixtures";
import { setupReactTestEnv, textContent } from "../../lib/test-utils";

let attention: AttentionItem[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../../lib/queries", () => ({
  useProjectAttention: () => ({ data: { data: attention }, isLoading: false, error: undefined }),
}));

const { AttentionPanel } = await import("./attention-panel");
mock.restore();

function kindLabel(text: string) {
  return renderer.root.find(
    (node) => node.type === "span" && typeof node.props.className === "string"
      && node.props.className.includes("w-20") && textContent(node) === text,
  );
}

describe("AttentionPanel", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("colors questions and approvals amber, failures coral", () => {
    attention = [
      makeAttentionItem({ kind: "question", run_id: "run-q", workflow: "Deliver" }),
      makeAttentionItem({ kind: "approval", run_id: "run-a" }),
      makeAttentionItem({ kind: "failed", run_id: "run-f" }),
    ];
    act(() => {
      renderer = TestRenderer.create(
        <MemoryRouter>
          <AttentionPanel project={makeProject()} />
        </MemoryRouter>,
      );
    });

    expect(kindLabel("Question").props.className).toContain("text-amber");
    expect(kindLabel("Approval").props.className).toContain("text-amber");
    expect(kindLabel("Failed").props.className).toContain("text-coral");
    expect(kindLabel("Question").props.className).not.toContain("text-mint");
    expect(textContent(renderer.root)).toContain("Deliver");
  });

  test("opens a release that is due, which has no run", () => {
    attention = [
      makeAttentionItem({ kind: "release_due", run_id: null, release_id: "rel-1", title: "Release v1.5.0" }),
    ];
    act(() => {
      renderer = TestRenderer.create(
        <MemoryRouter>
          <AttentionPanel project={makeProject()} />
        </MemoryRouter>,
      );
    });

    expect(kindLabel("Release due").props.className).toContain("text-amber");
    const links = renderer.root.findAllByType("a").map((link) => link.props.href);
    expect(links).toContain("/projects/web-app/releases/rel-1");
  });

  test("names the release of a waiting run, and one that has to be merged", () => {
    attention = [
      makeAttentionItem({ kind: "question", run_id: "run-1", release_id: "rel-1", project_id: "api" }),
      makeAttentionItem({ kind: "release_approved", run_id: null, release_id: "rel-2" }),
      makeAttentionItem({ kind: "failed", run_id: "run-3", release_id: "rel-3" }),
      makeAttentionItem({ kind: "question", run_id: "run-4", release_id: "v1.4.0", rollback: true }),
    ];
    act(() => {
      renderer = TestRenderer.create(
        <MemoryRouter>
          <AttentionPanel project={makeProject()} />
        </MemoryRouter>,
      );
    });

    expect(kindLabel("Release").props.className).toContain("text-amber");
    expect(kindLabel("Rollback").props.className).toContain("text-amber");
    expect(kindLabel("Merge").props.className).toContain("text-amber");
    expect(kindLabel("Failed").props.className).toContain("text-coral");
    expect(renderer.root.findAllByType("a").map((link) => link.props.href)).toEqual([
      "/projects/api/releases/rel-1",
      "/projects/web-app/releases/rel-2",
      "/projects/web-app/releases/rel-3",
      "/projects/web-app/releases/v1.4.0",
    ]);
  });
});
