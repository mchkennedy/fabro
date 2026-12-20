import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { act } from "react-test-renderer";
import { QuestionType, type ApiQuestion } from "@qltysh/fabro-api-client";

import { HumanQA } from "./human-qa";
import type { HumanInterviewPair } from "./helpers";
import {
  buttonsByText,
  fileDiff,
  installApiStub,
  pressKey,
  renderAnswerTree as render,
  settle,
  treeText,
  type ApiStub,
  type Scopes,
} from "../interview-answer-test-utils";
import { makeStage, setupReactTestEnv } from "../../lib/test-utils";

let api: ApiStub;
let teardownReactEnv: () => void;

beforeEach(() => {
  teardownReactEnv = setupReactTestEnv();
  api = installApiStub();
});

afterEach(() => {
  api.restore();
  teardownReactEnv();
});

const GATE_TEXT = "Review the spec at docs/specs/. Approve it, reject it, or type what to change.";

const gate = makeStage({
  id: "spec.gate@1",
  name: "spec.gate",
  nodeId: "spec.gate",
  handler: "human",
  status: "awaiting_input",
  startedAt: "2026-12-21T10:00:00Z",
});

/** The gate's question as the stream records it (2D's `freeform` kind included). */
function streamPair(overrides: Partial<HumanInterviewPair["question"]> = {}): HumanInterviewPair {
  return {
    question: {
      ts: "2026-12-21T10:00:01Z",
      questionId: "spec.gate#2",
      question: GATE_TEXT,
      questionType: "freeform",
      options: [
        { key: "A", label: "[A] Approve" },
        { key: "X", label: "[X] Reject" },
      ],
      allowFreeform: true,
      timeoutSeconds: null,
      contextDisplay: null,
      reviewTarget: null,
      ...overrides,
    },
    resolution: null,
  };
}

function liveQuestion(overrides: Partial<ApiQuestion> = {}): ApiQuestion {
  return {
    id: "spec.gate#2",
    text: GATE_TEXT,
    stage: "spec.gate@1",
    question_type: QuestionType.MULTIPLE_CHOICE,
    options: [
      { key: "A", label: "[A] Approve" },
      { key: "X", label: "[X] Reject" },
    ],
    allow_freeform: true,
    timeout_seconds: null,
    context_display: null,
    ...overrides,
  };
}

function classNamesIn(tree: ReturnType<typeof render>): string[] {
  return tree.root
    .findAll((node) => typeof node.props.className === "string")
    .map((node) => String(node.props.className));
}

describe("HumanQA", () => {
  test("a waiting question reads as static amber 'Awaiting input', never a spinner", async () => {
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[streamPair()]} />);
    await settle();

    const text = treeText(tree);
    expect(text).toContain("Awaiting input");
    expect(text).not.toContain("Awaiting answer");
    const classes = classNamesIn(tree);
    expect(classes.some((name) => name.includes("animate-spin"))).toBe(false);
    expect(classes.some((name) => name.includes("text-amber"))).toBe(true);
  });

  test("shows each option's key once, beside its label without the accelerator", () => {
    const answered: HumanInterviewPair = {
      ...streamPair(),
      resolution: { kind: "answered", ts: "2026-12-21T10:01:00Z", answer: "A", durationMs: 59_000, actor: "dev" },
    };
    const tree = render(
      <HumanQA runId="run-1" stage={{ ...gate, status: "succeeded" }} pairs={[answered]} />,
    );
    const text = treeText(tree);
    expect(text).not.toContain("[A]");
    expect(text).not.toContain("[X]");
    expect(text).toContain("Approve");
    expect(text).toContain("Reject");
  });

  test("names a choice-and-reply gate as an approval with freeform allowed, not FREEFORM", () => {
    const tree = render(
      <HumanQA runId="run-1" stage={{ ...gate, status: "succeeded" }} pairs={[streamPair()]} />,
    );
    const text = treeText(tree);
    expect(text).toContain("Approval");
    expect(text).toContain("Freeform allowed");
    expect(text).not.toMatch(/Freeform(?! allowed)/);
  });

  test("names a pick between neutral options a decision", () => {
    const tree = render(
      <HumanQA
        runId="run-1"
        stage={{ ...gate, status: "succeeded" }}
        pairs={[
          streamPair({
            allowFreeform: false,
            options: [
              { key: "1", label: "Option one" },
              { key: "2", label: "Option two" },
            ],
          }),
        ]}
      />,
    );
    expect(treeText(tree)).toContain("Decision");
    expect(treeText(tree)).not.toContain("Freeform allowed");
  });

  test("answers the pending question in place, through the same API as the dock", async () => {
    api.questions = [liveQuestion()];
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[streamPair()]} />);
    await settle();

    const approve = buttonsByText(tree).Approve;
    expect(approve).toBeDefined();
    expect(tree.root.findAllByType("textarea")).toHaveLength(1);

    await act(async () => {
      approve!.props.onClick();
      await Promise.resolve();
    });
    await settle();
    expect(api.answers).toEqual([{ kind: "selected", option_key: "A" }]);
  });

  test("rejecting in place takes the same two steps, and shortcuts work inside the panel", async () => {
    api.questions = [liveQuestion()];
    const scopes: Scopes = { targets: [] };
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[streamPair()]} />, scopes);
    await settle();
    const scope = scopes.targets.at(-1)!;
    expect(scope).toBeDefined();

    pressKey(scope, { key: "x" });
    pressKey(scope, { key: "x" });
    await settle();
    expect(api.answers).toEqual([]);
    expect(buttonsByText(tree)["Confirm reject (Enter)"]).toBeDefined();

    pressKey(scope, { key: "Enter" });
    await settle();
    expect(api.answers).toEqual([{ kind: "selected", option_key: "X" }]);
  });

  test("shows a pending question the stream hasn't caught up with yet", async () => {
    api.questions = [liveQuestion({ id: "spec.gate#9" })];
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[]} />);
    await settle();
    // The question renders as Markdown, so its text sits in the inner HTML.
    expect(JSON.stringify(tree.toJSON())).toContain(GATE_TEXT);
    expect(buttonsByText(tree).Approve).toBeDefined();
  });

  test("leaves another stage's pending question to the dock", async () => {
    api.questions = [liveQuestion({ id: "review.gate#4", stage: "review.gate@1", text: "Other gate" })];
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[streamPair()]} />);
    await settle();
    expect(JSON.stringify(tree.toJSON())).not.toContain("Other gate");
    expect(buttonsByText(tree).Approve).toBeUndefined();
  });

  test("offers the changed spec for review beside the controls", async () => {
    api.questions = [liveQuestion()];
    api.files = [fileDiff("docs/specs/login.md", "# Login spec")];
    const tree = render(<HumanQA runId="run-1" stage={gate} pairs={[streamPair()]} />);
    await settle();
    expect(buttonsByText(tree)["Review docs/specs/login.md"]).toBeDefined();
  });
});
