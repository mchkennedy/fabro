import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";

import { StageMetaBar } from "./meta-bar";
import { StagePopover } from "../stage-popover";
import { makeStage, setupReactTestEnv } from "../../lib/test-utils";

let teardown: () => void;
beforeEach(() => {
  teardown = setupReactTestEnv();
});
afterEach(() => teardown());

const awaiting = makeStage({
  id: "spec.gate@1",
  name: "spec.gate",
  handler: "human",
  status: "awaiting_input",
  startedAt: "2026-12-21T10:00:00Z",
});

function mount(element: React.ReactElement) {
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(<MemoryRouter>{element}</MemoryRouter>);
  });
  const json = JSON.stringify(renderer.toJSON());
  const pill = renderer.root.find(
    (node) =>
      typeof node.props.className === "string" &&
      node.props.className.includes("bg-amber/15") &&
      node.findAll((child) => child.children.includes("Awaiting input")).length > 0,
  );
  const hasIcon = pill.findAllByType("svg").length === 1;
  act(() => renderer.unmount());
  return { json, hasIcon };
}

describe("awaiting input status", () => {
  test("the meta bar shows a static amber bubble and 'Awaiting input'", () => {
    const { json, hasIcon } = mount(<StageMetaBar stage={awaiting} />);
    expect(hasIcon).toBe(true);
    expect(json).toContain("text-amber");
    expect(json).not.toContain("animate-spin");
  });

  test("the stage popover shows the same static pill", () => {
    const { json, hasIcon } = mount(<StagePopover runId="run-1" stage={awaiting} duration="12s" />);
    expect(hasIcon).toBe(true);
    expect(json).not.toContain("animate-spin");
    expect(json).not.toContain("Running");
  });
});
