import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";

import { ApiError } from "../lib/api-client";
import { setupReactTestEnv } from "../lib/test-utils";

let currentGraphData: string | null | undefined;
let currentGraphError: Error | undefined;
let currentGraphLoading = false;
let currentRunState: unknown;
const graphExpandCalls: Array<string | undefined> = [];

const graphMutateMock = mock(() => Promise.resolve(currentGraphData));

mock.module("../lib/queries", () => ({
  useAuthMe: () => ({ data: undefined }),
  useRun: () => ({ data: undefined }),
  useRunStages: () => ({ data: undefined }),
  useRunGraph: (_id: string, _direction?: string, expand?: string) => {
    graphExpandCalls.push(expand);
    return {
    data:      currentGraphData,
    error:     currentGraphError,
    isLoading: currentGraphLoading,
    mutate:    graphMutateMock,
    };
  },
  useRunGraphSource: () => ({ data: undefined }),
  useRunState: () => ({ data: currentRunState }),
}));

mock.module("../components/run-summary-panel", () => ({
  RunSummaryPanel: () => <div>summary</div>,
}));

mock.module("../components/stage-sidebar", () => ({
  StageSidebar: () => <nav>stages</nav>,
}));

const { default: RunOverview, anchorPanShift } = await import("./run-overview");

const mountedRenderers: TestRenderer.ReactTestRenderer[] = [];

function textFromNode(
  node: ReturnType<TestRenderer.ReactTestRenderer["toJSON"]>,
): string {
  if (!node) return "";
  if (typeof node === "string") return node;
  if (Array.isArray(node)) return node.map(textFromNode).join(" ");
  return (node.children ?? []).map(textFromNode).join(" ");
}

// Zooming writes to useRememberedGraphView's module-scoped store, so tests that
// change the viewport must each use a run id no other test zooms.
function renderAt(entry: string): TestRenderer.ReactTestRenderer {
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={[entry]}>
        <Routes>
          <Route path="/runs/:id" element={<RunOverview />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  mountedRenderers.push(renderer);
  return renderer;
}

function render(): TestRenderer.ReactTestRenderer {
  return renderAt("/runs/run-1");
}

// The inner graph node carries `transform: translate(...) scale(...)` reflecting view.zoom/pan.
function graphTransform(renderer: TestRenderer.ReactTestRenderer): string {
  const node = renderer.root.findAll(
    (n) => (n.props?.style as { transformOrigin?: string })?.transformOrigin === "center center",
  )[0];
  return (node.props.style as { transform: string }).transform;
}

function clickTitle(renderer: TestRenderer.ReactTestRenderer, title: string): void {
  act(() => {
    renderer.root.findAll((n) => n.props?.title === title)[0].props.onClick();
  });
}

let teardownReactTestEnv: () => void;

beforeEach(() => {
  teardownReactTestEnv = setupReactTestEnv();
});

afterEach(() => {
  for (const renderer of mountedRenderers.splice(0)) {
    act(() => renderer.unmount());
  }
  currentGraphData = undefined;
  currentGraphError = undefined;
  currentGraphLoading = false;
  currentRunState = undefined;
  graphExpandCalls.length = 0;
  graphMutateMock.mockClear();
  teardownReactTestEnv();
});

describe("RunOverview", () => {
  test("shows graph render errors instead of the empty graph state", () => {
    currentGraphError = new ApiError({
      status:    400,
      message:   "failed to parse DOT source",
      requestId: "req_123",
      body:      null,
    });

    const renderer = render();
    const text = textFromNode(renderer.toJSON());

    expect(text).toContain("Couldn't render workflow graph");
    expect(text).toContain("failed to parse DOT source");
    expect(text).not.toContain("No workflow graph");
  });

  test("restores graph zoom/pan when the route remounts for the same run", () => {
    currentGraphData = "<svg viewBox='0 0 100 100'></svg>";

    const first = renderAt("/runs/zoom-persist");
    const initial = graphTransform(first);
    clickTitle(first, "Zoom in");
    const zoomed = graphTransform(first);
    expect(zoomed).not.toBe(initial);

    // Switching tabs unmounts this route; returning remounts it for the same run.
    act(() => first.unmount());
    const second = renderAt("/runs/zoom-persist");
    expect(graphTransform(second)).toBe(zoomed);
  });

  test("does not carry one run's zoom over to a different run", () => {
    currentGraphData = "<svg viewBox='0 0 100 100'></svg>";

    const renderer = renderAt("/runs/run-a");
    const initial = graphTransform(renderer);
    clickTitle(renderer, "Zoom in");
    expect(graphTransform(renderer)).not.toBe(initial);

    act(() => renderer.unmount());
    const other = renderAt("/runs/run-b");
    expect(graphTransform(other)).toBe(initial);
  });
});

const GROUPED_STATE = {
  spec: {
    graph: {
      name: "deliver",
      nodes: Object.fromEntries(
        ["start", "spec.draft", "spec.gate", "implement.plan", "implement.checks.verify", "implement.checks.fixup", "exit"].map(
          (id) => [id, { label: id, kind: "agent" }],
        ),
      ),
    },
  },
};

function buttonByText(renderer: TestRenderer.ReactTestRenderer, label: string) {
  return renderer.root.findAll((n) => n.type === "button" && n.children.includes(label))[0];
}

describe("anchorPanShift", () => {
  const before = { left: 100, top: 200, width: 80, height: 40 };

  test("left-to-right holds the left edge and vertical center", () => {
    const after = { left: 60, top: 120, width: 400, height: 200 };
    expect(anchorPanShift(before, after, "LR")).toEqual({ x: 40, y: 220 - 220 });
    expect(anchorPanShift(before, { left: 130, top: 100, width: 400, height: 200 }, "LR")).toEqual({
      x: -30,
      y: 20,
    });
  });

  test("top-to-bottom holds the top edge and horizontal center", () => {
    const after = { left: 0, top: 150, width: 300, height: 500 };
    expect(anchorPanShift(before, after, "TB")).toEqual({ x: 140 - 150, y: 50 });
  });
});

describe("RunOverview subworkflow expansion", () => {
  test("hides Expand all for a flat workflow", () => {
    currentGraphData = "<svg viewBox='0 0 100 100'></svg>";
    const renderer = renderAt("/runs/flat-run");
    expect(buttonByText(renderer, "Expand all")).toBeUndefined();
    expect(graphExpandCalls.at(-1)).toBeUndefined();
  });

  test("Expand all requests every group, then Collapse all returns to the collapsed render", () => {
    currentGraphData = "<svg viewBox='0 0 100 100'></svg>";
    currentRunState = GROUPED_STATE;
    const renderer = renderAt("/runs/grouped-run");
    expect(graphExpandCalls.at(-1)).toBeUndefined();

    act(() => buttonByText(renderer, "Expand all").props.onClick());
    expect(graphExpandCalls.at(-1)).toBe("implement,implement.checks,spec");

    act(() => buttonByText(renderer, "Collapse all").props.onClick());
    expect(graphExpandCalls.at(-1)).toBeUndefined();
    expect(buttonByText(renderer, "Expand all")).toBeDefined();
  });

  test("persists the expanded groups per run in sessionStorage", () => {
    const store = new Map<string, string>();
    const sessionStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    };
    const globals = globalThis as { window?: unknown };
    const hadWindow = "window" in globals;
    const previousWindow = globals.window;
    globals.window = { sessionStorage };
    try {
      currentGraphData = "<svg viewBox='0 0 100 100'></svg>";
      currentRunState = GROUPED_STATE;
      const first = renderAt("/runs/persist-run");
      act(() => buttonByText(first, "Expand all").props.onClick());
      expect(JSON.parse(store.get("fabro:run-graph-expanded:persist-run")!)).toEqual([
        "implement",
        "implement.checks",
        "spec",
      ]);

      act(() => first.unmount());
      graphExpandCalls.length = 0;
      renderAt("/runs/persist-run");
      expect(graphExpandCalls[0]).toBe("implement,implement.checks,spec");

      graphExpandCalls.length = 0;
      renderAt("/runs/another-run");
      expect(graphExpandCalls[0]).toBeUndefined();
    } finally {
      if (hadWindow) globals.window = previousWindow;
      else delete globals.window;
    }
  });
});
