import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { createMemoryRouter, RouterProvider } from "react-router";
import { StageState, type RunStreamItem } from "@qltysh/fabro-api-client";

import { loadPetriFixture } from "../lib/petri-fixtures";
import { petriEventName, petriStageLabel } from "../lib/petri-stream";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

const fixture = loadPetriFixture("gate");
const GATE = "gate@1";
const answeredAt = fixture.stream.findIndex((item) => petriEventName(item) === "control.requested");
const waiting = fixture.stream.slice(0, answeredAt);

let stream: RunStreamItem[];
let status: StageState;
mock.module("../lib/queries", () => ({
  useRun: () => ({ data: undefined }),
  useRunStages: () => ({
    data: {
      data: [{
        id: GATE, name: "gate", node_id: "gate", visit: 1, handler: "human", status,
        usage: fixture.projection.stages[GATE].usage,
      }],
    },
    isLoading: false,
  }),
  useRunState: () => ({ data: fixture.projection }),
  useRunStream: () => ({ data: stream }),
  useRunStageContextWindow: () => ({ data: undefined }),
  useRunQuestions: () => ({ data: undefined }),
  useRunFiles: () => ({ data: undefined }),
  useRunStageLog: () => ({ data: undefined }),
}));
const { default: RunStages } = await import("./run-stages");

let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;
beforeEach(() => {
  teardown = setupReactTestEnv();
  stream = waiting;
  status = StageState.AWAITING_INPUT;
});
afterEach(() => {
  act(() => renderer.unmount());
  teardown();
});

function render() {
  const router = createMemoryRouter(
    [{ path: "/runs/:id/stages/:stageId", element: <RunStages /> }],
    { initialEntries: [`/runs/run-1/stages/${encodeURIComponent(GATE)}`] },
  );
  act(() => {
    renderer = TestRenderer.create(<RouterProvider router={router} />);
  });
}
const button = (label: string) =>
  renderer.root.findAllByType("button").find((node) => textContent(node) === label);
const click = (label: string) => act(() => button(label)!.props.onClick());
const RETURN = "Answer in Q&A";

test("the Debug tab of a waiting gate offers the way back to its answer controls", () => {
  render();
  expect(button("Q&A")!.props["aria-pressed"]).toBe(true);
  expect(button(RETURN)).toBeUndefined();

  click("Debug");
  expect(button("Debug")!.props["aria-pressed"]).toBe(true);
  expect(textContent(renderer.root.findByProps({ role: "status" }))).toContain("Awaiting input");

  click(RETURN);
  expect(button("Q&A")!.props["aria-pressed"]).toBe(true);
  expect(button(RETURN)).toBeUndefined();
});

test("the banner shows before the stream has the question", () => {
  stream = waiting.filter((item) => petriStageLabel(item) !== GATE);
  render();
  click("Debug");
  expect(button(RETURN)).toBeDefined();
});

test("an answered gate shows no banner, even before its status catches up", () => {
  stream = fixture.stream;
  render();
  click("Debug");
  expect(button(RETURN)).toBeUndefined();
});

test("a gate that ended without an answer shows no banner", () => {
  status = StageState.CANCELLED;
  render();
  click("Debug");
  expect(button(RETURN)).toBeUndefined();
});
