import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";

import { setupReactTestEnv } from "../lib/test-utils";

let filesData: unknown;
let filesError: Error | undefined;
let sourceData: string | null | undefined;
const sourceEnabled: boolean[] = [];

mock.module("../lib/queries", () => ({
  useRun: () => ({ data: undefined }),
  useRunState: () => ({ data: undefined }),
  useRunStages: () => ({ data: undefined }),
  useRunGraphFiles: () => ({ data: filesData, error: filesError }),
  useRunGraphSource: (_id: string, enabled: boolean) => {
    sourceEnabled.push(enabled);
    return { data: enabled ? sourceData : undefined };
  },
}));

mock.module("../components/stage-sidebar", () => ({
  StageSidebar: () => <nav>stages</nav>,
}));

mock.module("../components/collapsible-file", () => ({
  CollapsibleFile: ({ file, defaultOpen = true }: { file: { name: string }; defaultOpen?: boolean }) => (
    <section data-name={file.name} data-open={String(defaultOpen)} />
  ),
}));

mock.module("../hooks/use-dot-language-ready", () => ({
  useDotLanguageReady: () => true,
}));

const { default: RunSource } = await import("./run-source");

let renderer: TestRenderer.ReactTestRenderer | undefined;
let teardown: () => void;

beforeEach(() => {
  teardown = setupReactTestEnv();
  filesData = undefined;
  filesError = undefined;
  sourceData = undefined;
  sourceEnabled.length = 0;
});

afterEach(() => {
  if (renderer) act(() => renderer!.unmount());
  renderer = undefined;
  teardown();
});

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/runs/run-1/source"]}>
        <Routes>
          <Route path="/runs/:id/source" element={<RunSource />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  return renderer!;
}

function sections(r: TestRenderer.ReactTestRenderer) {
  return r.root.findAllByType("section").map((s) => [s.props["data-name"], s.props["data-open"]]);
}

describe("RunSource", () => {
  test("renders every workflow file, the root open and imports collapsed", () => {
    filesData = {
      files: [
        { path: "workflow.fabro", contents: "digraph { a -> b }" },
        { path: "implement/workflow.fabro", contents: "digraph { c }" },
        { path: "test/workflow.fabro", contents: "digraph { d }" },
      ],
    };
    expect(sections(render())).toEqual([
      ["workflow.fabro", "true"],
      ["implement/workflow.fabro", "false"],
      ["test/workflow.fabro", "false"],
    ]);
    expect(sourceEnabled.every((enabled) => !enabled)).toBe(true);
  });

  test("falls back to the single graph source when the file listing fails", () => {
    filesError = new Error("404");
    sourceData = "digraph { a }";
    expect(sections(render())).toEqual([["workflow.fabro", "true"]]);
    expect(sourceEnabled.at(-1)).toBe(true);
  });

  test("says so when neither the files nor the source exist", () => {
    filesData = { files: [] };
    sourceData = null;
    const r = render();
    expect(sections(r)).toEqual([]);
    expect(JSON.stringify(r.toJSON())).toContain("No graph source available");
  });
});
