import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";

import { setupReactTestEnv } from "../../lib/test-utils";

let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

// The thread and its runtime have their own tests; here only the drawer's
// shell matters.
mock.module("@assistant-ui/react", () => ({
  AssistantRuntimeProvider: ({ children }: any) => createElement("div", null, children),
  useLocalRuntime: () => ({}),
}));
mock.module("@assistant-ui/react-ui", () => ({
  Thread: () => createElement("output", { "aria-label": "Thread" }),
  makeMarkdownText: () => () => null,
}));
mock.module("../../lib/ask-fabro-runtime", () => ({ createAskFabroAdapter: () => ({}) }));
mock.module("./sidebar-composer", () => ({ default: () => null }));
mock.module("./sidebar-welcome", () => ({ default: () => null }));
mock.module("./tool-call-summary", () => ({ default: () => null }));

const { default: AskFabroSidebar, SIDEBAR_WIDTH } = await import("./ask-fabro-sidebar");
mock.restore();

function render(isOpen: boolean) {
  act(() => {
    renderer = TestRenderer.create(
      <AskFabroSidebar
        isOpen={isOpen}
        onClose={() => {}}
        runId="run-1"
        width={SIDEBAR_WIDTH}
        onWidthChange={() => {}}
        onResizeActiveChange={() => {}}
      />,
    );
  });
  return renderer.root.findByType("aside");
}

describe("AskFabroSidebar", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("a closed drawer is hidden and inert, so its controls take no focus", () => {
    const aside = render(false);
    expect(aside.props["aria-hidden"]).toBe(true);
    expect(aside.props.inert).toBe(true);
    expect(aside.props.style.width).toBe(0);
  });

  test("an open drawer is reachable", () => {
    const aside = render(true);
    expect(aside.props["aria-hidden"]).toBe(false);
    expect(aside.props.inert).toBe(false);
    expect(aside.props.style.width).toBe(SIDEBAR_WIDTH);
  });
});
