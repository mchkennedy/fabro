import {
  afterEach,
  beforeEach,
  describe,
  expect,
  mock,
  test,
} from "bun:test";
import { createElement, createRef } from "react";
import TestRenderer, { act } from "react-test-renderer";

import { setupReactTestEnv } from "../../lib/test-utils";

mock.module("../../components/interview-dock", () => ({
  InterviewDock: () => createElement("div", null, "Interview"),
}));
mock.module("../../components/steer-bar", () => ({
  SteerBar: () => createElement("div", null, "Steer"),
}));

const {
  interviewDockSuppressed,
  resolveDockIdentity,
  RunDetailDockedControls,
} = await import("./docked-controls");
mock.restore();

const mountedRenderers: TestRenderer.ReactTestRenderer[] = [];
const observerCallbacks: ResizeObserverCallback[] = [];
const dockNode = { offsetHeight: 999 };
let originalResizeObserver: typeof ResizeObserver | undefined;
let teardownReactEnv: (() => void) | undefined;

function resizeEntry(blockSize: number): ResizeObserverEntry {
  return {
    borderBoxSize: [{ blockSize, inlineSize: 600 }],
  } as unknown as ResizeObserverEntry;
}

function renderDock({
  identity,
  hasPendingQuestions = false,
  onHeightChange,
}: {
  identity: string | null;
  hasPendingQuestions?: boolean;
  onHeightChange: (identity: string, height: number | null) => void;
}) {
  return (
    <RunDetailDockedControls
      key={identity ?? "hidden"}
      runId="run-1"
      dockIdentity={identity}
      hasPendingQuestions={hasPendingQuestions}
      pendingQuestions={[]}
      sidebarWidth={0}
      isResizing={false}
      steerBarRef={createRef()}
      waitingForSteer={false}
      onHeightChange={onHeightChange}
    />
  );
}

beforeEach(() => {
  teardownReactEnv = setupReactTestEnv();
  observerCallbacks.length = 0;
  originalResizeObserver = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class ResizeObserver {
    constructor(callback: ResizeObserverCallback) {
      observerCallbacks.push(callback);
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  } as typeof ResizeObserver;
});

afterEach(() => {
  for (const renderer of mountedRenderers.splice(0)) {
    act(() => renderer.unmount());
  }
  if (originalResizeObserver) {
    globalThis.ResizeObserver = originalResizeObserver;
  } else {
    delete (globalThis as { ResizeObserver?: typeof ResizeObserver })
      .ResizeObserver;
  }
  teardownReactEnv?.();
  teardownReactEnv = undefined;
});

describe("RunDetailDockedControls", () => {
  test("reports border-box height only when the height changes", () => {
    const onHeightChange = mock(
      (_identity: string, _height: number | null) => undefined,
    );
    let renderer!: TestRenderer.ReactTestRenderer;
    act(() => {
      renderer = TestRenderer.create(
        renderDock({ identity: "run-1:steer", onHeightChange }),
        {
          createNodeMock: () => dockNode,
        },
      );
    });
    mountedRenderers.push(renderer);
    const callback = observerCallbacks[0]!;

    act(() => callback([resizeEntry(108)], {} as ResizeObserver));
    act(() => callback([resizeEntry(108)], {} as ResizeObserver));
    act(() => callback([resizeEntry(120)], {} as ResizeObserver));

    expect(onHeightChange).toHaveBeenCalledTimes(2);
    expect(onHeightChange.mock.calls).toEqual([
      ["run-1:steer", 108],
      ["run-1:steer", 120],
    ]);
  });

  test("clears the old identity when the dock changes or hides", () => {
    const onHeightChange = mock(
      (_identity: string, _height: number | null) => undefined,
    );
    let renderer!: TestRenderer.ReactTestRenderer;
    act(() => {
      renderer = TestRenderer.create(
        renderDock({ identity: "run-1:steer", onHeightChange }),
        {
          createNodeMock: () => dockNode,
        },
      );
    });
    mountedRenderers.push(renderer);
    act(() =>
      observerCallbacks[0]!([resizeEntry(108)], {} as ResizeObserver),
    );

    act(() => {
      renderer.update(
        renderDock({
          identity: "run-1:interview",
          hasPendingQuestions: true,
          onHeightChange,
        }),
      );
    });
    act(() =>
      observerCallbacks[1]!([resizeEntry(220)], {} as ResizeObserver),
    );
    act(() => {
      renderer.update(renderDock({ identity: null, onHeightChange }));
    });

    expect(onHeightChange.mock.calls).toEqual([
      ["run-1:steer", 108],
      ["run-1:steer", null],
      ["run-1:interview", 220],
      ["run-1:interview", null],
    ]);
  });
});

describe("interviewDockSuppressed", () => {
  const gate = { id: "spec.gate@1", nodeId: "spec.gate", handler: "human" };

  test("steps aside when every pending question is the open gate's own", () => {
    expect(interviewDockSuppressed([{ stage: "spec.gate@1" }], gate)).toBe(true);
    expect(
      interviewDockSuppressed([{ stage: "spec.gate@1" }, { stage: "spec.gate" }], gate),
    ).toBe(true);
  });

  test("stays up while another stage's question waits, so it can be cycled to", () => {
    expect(
      interviewDockSuppressed([{ stage: "spec.gate@1" }, { stage: "review.gate@1" }], gate),
    ).toBe(false);
  });

  test("stays up away from a human gate, or with nothing pending", () => {
    expect(interviewDockSuppressed([{ stage: "spec.gate@1" }], null)).toBe(false);
    expect(
      interviewDockSuppressed([{ stage: "draft@1" }], { id: "draft@1", handler: "agent" }),
    ).toBe(false);
    expect(interviewDockSuppressed([], gate)).toBe(false);
  });
});

describe("resolveDockIdentity", () => {
  const base = { runId: "run-1", hideSteerBar: false };

  test("shows no dock, and so reserves no room, while the open gate answers in place", () => {
    expect(
      resolveDockIdentity({ ...base, hasPendingQuestions: true, dockSuppressed: true }),
    ).toBeNull();
  });

  test("shows the interview dock while questions wait elsewhere", () => {
    expect(
      resolveDockIdentity({ ...base, hasPendingQuestions: true, dockSuppressed: false }),
    ).toBe("run-1:interview");
  });

  test("falls back to the steering bar, where the route has one", () => {
    expect(
      resolveDockIdentity({ ...base, hasPendingQuestions: false, dockSuppressed: false }),
    ).toBe("run-1:steer");
    expect(
      resolveDockIdentity({
        runId: "run-1",
        hideSteerBar: true,
        hasPendingQuestions: false,
        dockSuppressed: false,
      }),
    ).toBeNull();
  });
});
