import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { act } from "react-test-renderer";
import {
  type ApiQuestion,
  QuestionType,
  ReviewTargetKind,
} from "@qltysh/fabro-api-client";

import {
  contextPreview,
  InterviewDock,
  prefersCompactDock,
  shouldStackOptions,
} from "./interview-dock";
import {
  AnswerTestProviders,
  buttonsByText,
  fileDiff,
  installApiStub,
  pressKey,
  renderAnswerTree as render,
  settle,
  treeText,
  type ApiStub,
  type Scopes,
} from "./interview-answer-test-utils";
import { displayLabel } from "./interview-label";
import { DOCK_CHOICE_BUTTON } from "./run-dock";
import { DANGER_BUTTON_CLASS, PRIMARY_BUTTON_CLASS } from "./ui";
import { setupReactTestEnv } from "../lib/test-utils";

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

function makeQuestion(overrides: Partial<ApiQuestion> = {}): ApiQuestion {
  return {
    id: "q-1",
    text: "Approve the deployment plan?",
    stage: "approve_plan",
    question_type: QuestionType.YES_NO,
    options: [],
    allow_freeform: false,
    timeout_seconds: null,
    context_display: null,
    ...overrides,
  };
}

/** The spec gate of the deliver workflow: approve, reject, or type feedback. */
function specGate(overrides: Partial<ApiQuestion> = {}): ApiQuestion {
  return makeQuestion({
    id: "spec.gate#2",
    text: "Review the spec at docs/specs/. Approve it, reject it, or type what to change.",
    stage: "spec.gate@1",
    question_type: QuestionType.MULTIPLE_CHOICE,
    options: [
      { key: "A", label: "[A] Approve" },
      { key: "X", label: "[X] Reject" },
    ],
    allow_freeform: true,
    ...overrides,
  });
}

function expandButton(tree: ReturnType<typeof render>) {
  return tree.root.findByProps({ "aria-label": "Expand Interview question" });
}

describe("InterviewDock", () => {
  test("renders question text and stage in the header", () => {
    const tree = render(
      <InterviewDock runId="run-1" questions={[makeQuestion()]} />,
    );
    const text = treeText(tree);
    expect(text).toContain("Approve the deployment plan?");
    expect(text).toContain("approve_plan");
    expect(text).toContain("Awaiting input");
  });

  test("renders the review target as the link in the question", () => {
    const url =
      "https://quarry.lithos.computer/tmp/0123456789abcdef0123456789abcdef";
    const tree = render(
      <InterviewDock
        runId="run-1"
        questions={[
          makeQuestion({
            text: "Review the Quarry review exercise document, then choose the next action.",
            review_target: {
              label: "Quarry review exercise",
              url,
              kind: ReviewTargetKind.DOCUMENT,
            },
          }),
        ]}
      />,
    );

    expect(treeText(tree)).toContain("Review the");
    const links = tree.root.findAllByType("a");
    expect(links).toHaveLength(1);
    expect(links[0].props.href).toBe(url);
    expect(links[0].props.target).toBe("_blank");
    expect(links[0].props.rel).toBe("noopener noreferrer");
    expect(links[0].props.referrerPolicy).toBe("no-referrer");
  });

  test("does not link an unsafe review target received from the API", () => {
    const fallback = "Review the document, then choose the next action.";
    const tree = render(
      <InterviewDock
        runId="run-1"
        questions={[
          makeQuestion({
            text: fallback,
            review_target: {
              label: "Unsafe target",
              url: "javascript:alert(1)",
              kind: ReviewTargetKind.DOCUMENT,
            },
          }),
        ]}
      />,
    );

    expect(treeText(tree)).toContain(fallback);
    expect(tree.root.findAllByType("a")).toHaveLength(0);
  });

  test("yes/no question shows two buttons", () => {
    const tree = render(
      <InterviewDock runId="run-1" questions={[makeQuestion()]} />,
    );
    const buttons = buttonsByText(tree);
    expect(buttons.Yes).toBeDefined();
    expect(buttons.No).toBeDefined();
  });

  test("yes/no question submits typed yes and no answers", async () => {
    const tree = render(
      <InterviewDock runId="run-1" questions={[makeQuestion()]} />,
    );
    const buttons = buttonsByText(tree);

    await act(async () => {
      buttons.Yes.props.onClick();
      await Promise.resolve();
    });
    await settle();
    await act(async () => {
      buttonsByText(tree).No.props.onClick();
      await Promise.resolve();
    });
    await settle();

    expect(api.answers).toEqual([{ kind: "yes" }, { kind: "no" }]);
  });

  test("multiple choice question renders option buttons with stripped accelerator prefixes", () => {
    const question = makeQuestion({
      question_type: QuestionType.MULTIPLE_CHOICE,
      options: [
        { key: "A", label: "[A] Approve" },
        { key: "R", label: "[R] Revise" },
      ],
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    const buttons = buttonsByText(tree);
    expect(buttons.Approve).toBeDefined();
    expect(buttons.Revise).toBeDefined();
    expect(treeText(tree)).not.toContain("[A]");
  });

  test("multiple choice renders option descriptions and previews as display text", () => {
    const question = makeQuestion({
      question_type: QuestionType.MULTIPLE_CHOICE,
      options: [
        {
          key: "A",
          label: "[A] Approve",
          description: "Deploy the current patch",
          preview: "<b>not rendered specially</b>",
        },
        { key: "R", label: "[R] Revise" },
      ],
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    const text = treeText(tree);
    expect(text).toContain("Approve");
    expect(text).toContain("Deploy the current patch");
    // The preview is shown as the text it is, never parsed as markup.
    expect(text).toContain("<b>not rendered specially</b>");
    const previews = tree.root.findAll(
      (node) => node.props["data-testid"] === "interview-option-preview",
    );
    expect(previews).toHaveLength(1);
    expect(shouldStackOptions(question.options ?? [])).toBe(true);
  });

  test("freeform question renders a textarea and disables send when empty", () => {
    const question = makeQuestion({
      question_type: QuestionType.FREEFORM,
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    const textareas = tree.root.findAllByType("textarea");
    expect(textareas).toHaveLength(1);
    const sendButton = tree.root.findByProps({ type: "submit" });
    expect(sendButton.props.disabled).toBe(true);
  });

  test("multi-select shows submit button disabled until at least one option is selected", () => {
    const question = makeQuestion({
      question_type: QuestionType.MULTI_SELECT,
      options: [
        { key: "a", label: "[A] Apples" },
        { key: "b", label: "[B] Bananas" },
      ],
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    const buttons = buttonsByText(tree);
    const submit = buttons["Submit selection"];
    expect(submit).toBeDefined();
    expect(submit.props.disabled).toBe(true);

    act(() => {
      buttons.Apples.props.onClick();
    });
    const submitAfter = buttonsByText(tree)["Submit selection"];
    expect(submitAfter.props.disabled).toBe(false);
  });

  test("a compact choice with allow_freeform offers Feedback…, which opens the composer", () => {
    const question = makeQuestion({
      question_type: QuestionType.MULTIPLE_CHOICE,
      allow_freeform: true,
      options: [{ key: "A", label: "[A] Approve" }],
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    expect(buttonsByText(tree).Approve).toBeDefined();
    expect(tree.root.findAllByType("textarea")).toHaveLength(0);

    act(() => {
      buttonsByText(tree)["Feedback…"]!.props.onClick();
    });

    const textareas = tree.root.findAllByType("textarea");
    expect(textareas).toHaveLength(1);
    expect(textareas[0]!.props.autoFocus).toBe(true);
    expect(buttonsByText(tree).Approve).toBeDefined();
  });

  test("shows '+N more pending' pill when multiple questions are queued", () => {
    const tree = render(
      <InterviewDock
        runId="run-1"
        questions={[
          makeQuestion({ id: "q-1", stage: "stage-a" }),
          makeQuestion({ id: "q-2", stage: "stage-b" }),
          makeQuestion({ id: "q-3", stage: "stage-c" }),
        ]}
      />,
    );
    const text = treeText(tree);
    expect(text).toContain("2");
    expect(text).toContain("more pending");
  });

  test("renders nothing when questions list is empty", () => {
    const tree = render(<InterviewDock runId="run-1" questions={[]} />);
    expect(tree.toJSON()).toBeNull();
  });

  test("expanding a compact question shows the preceding stage's context", () => {
    const question = makeQuestion({
      context_display: "Plan:\n1. Deploy\n2. Verify",
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    expect(treeText(tree)).not.toContain("Context from preceding stage");

    act(() => expandButton(tree).props.onClick());

    const text = treeText(tree);
    expect(text).toContain("Context from preceding stage");
    expect(text).toContain("1. Deploy");
  });

  test("context starts closed so it costs one line, not a standing panel", () => {
    const question = makeQuestion({
      question_type: QuestionType.FREEFORM,
      context_display: "Plan:\n1. Deploy\n2. Verify",
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    const details = tree.root.findAllByType("details");
    expect(details).toHaveLength(1);
    expect(details[0]!.props.open).toBeFalsy();
  });

  test("omits the question type subtitle that the answer buttons already state", () => {
    const question = makeQuestion({
      question_type: QuestionType.MULTIPLE_CHOICE,
      options: [{ key: "A", label: "[A] Approve" }],
    });
    const tree = render(
      <InterviewDock runId="run-1" questions={[question]} />,
    );
    expect(treeText(tree)).not.toContain("Pick one");
  });

  test("collapsing hides the answer controls but keeps the header", () => {
    const tree = render(
      <InterviewDock
        runId="run-1"
        questions={[makeQuestion({ question_type: QuestionType.FREEFORM })]}
      />,
    );
    const toggle = tree.root.findByProps({ "aria-label": "Collapse Interview question" });

    act(() => {
      toggle.props.onClick();
    });

    const expanded = tree.root.findByProps({
      "aria-label": "Expand Interview question",
    });
    expect(expanded.props["aria-expanded"]).toBe(false);
    expect(treeText(tree)).toContain("Awaiting input");
  });

  test("a queued question never arrives collapsed, even after the panel was collapsed", () => {
    const questions = [
      makeQuestion({ id: "q-1", stage: "stage-a", question_type: QuestionType.FREEFORM }),
      makeQuestion({ id: "q-2", stage: "stage-b", question_type: QuestionType.FREEFORM }),
    ];
    const tree = render(<InterviewDock runId="run-1" questions={questions} />);

    act(() => {
      tree.root
        .findByProps({ "aria-label": "Collapse Interview question" })
        .props.onClick();
    });
    act(() => {
      buttonsByText(tree)["1 more pending"]!.props.onClick();
    });

    const toggle = tree.root.findByProps({
      "aria-label": "Collapse Interview question",
    });
    expect(toggle.props["aria-expanded"]).toBe(true);
  });
});

describe("compact dock", () => {
  test("a short approve/reject gate opens as one row, with no composer showing", () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    expect(expandButton(tree).props["aria-expanded"]).toBe(false);
    expect(tree.root.findAllByType("textarea")).toHaveLength(0);
    expect(buttonsByText(tree).Approve).toBeDefined();
    expect(buttonsByText(tree).Reject).toBeDefined();
  });

  test("Expand opens the full panel", () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    act(() => expandButton(tree).props.onClick());
    expect(
      tree.root.findByProps({ "aria-label": "Collapse Interview question" }).props["aria-expanded"],
    ).toBe(true);
    expect(tree.root.findAllByType("textarea")).toHaveLength(1);
  });

  test("a failed answer opens the full panel with the error", async () => {
    api.failAnswersWith = 409;
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);

    await act(async () => {
      buttonsByText(tree).Approve!.props.onClick();
      await Promise.resolve();
    });
    await settle();

    expect(
      tree.root.findByProps({ "aria-label": "Collapse Interview question" }).props["aria-expanded"],
    ).toBe(true);
    expect(tree.root.findAllByProps({ role: "alert" }).length).toBeGreaterThan(0);
  });

  test("opens expanded for anything composed or read through", () => {
    for (const question of [
      makeQuestion({ question_type: QuestionType.FREEFORM }),
      makeQuestion({
        question_type: QuestionType.MULTI_SELECT,
        options: [{ key: "a", label: "Apples" }],
      }),
    ]) {
      const tree = render(<InterviewDock runId="run-1" questions={[question]} />);
      expect(
        tree.root.findByProps({ "aria-label": "Collapse Interview question" }).props["aria-expanded"],
      ).toBe(true);
    }
  });
});

describe("prefersCompactDock", () => {
  const choice = (options: ApiQuestion["options"], allow_freeform = false) =>
    makeQuestion({ question_type: QuestionType.MULTIPLE_CHOICE, options, allow_freeform });

  test("is compact for yes/no, confirmation and up to three short options", () => {
    expect(prefersCompactDock(makeQuestion())).toBe(true);
    expect(prefersCompactDock(makeQuestion({ question_type: QuestionType.CONFIRMATION }))).toBe(true);
    expect(
      prefersCompactDock(
        choice([
          { key: "A", label: "[A] Approve" },
          { key: "R", label: "[R] Revise" },
          { key: "X", label: "[X] Reject" },
        ], true),
      ),
    ).toBe(true);
  });

  test("expands for four options, long labels, descriptions, freeform and multi-select", () => {
    expect(
      prefersCompactDock(
        choice([
          { key: "a", label: "One" },
          { key: "b", label: "Two" },
          { key: "c", label: "Three" },
          { key: "d", label: "Four" },
        ]),
      ),
    ).toBe(false);
    expect(prefersCompactDock(choice([{ key: "a", label: "Ship it to the staging cluster now" }]))).toBe(false);
    expect(prefersCompactDock(choice([{ key: "a", label: "Ship", description: "Deploys now" }]))).toBe(false);
    expect(prefersCompactDock(choice([]))).toBe(false);
    expect(prefersCompactDock(makeQuestion({ question_type: QuestionType.FREEFORM }))).toBe(false);
    expect(
      prefersCompactDock(
        makeQuestion({ question_type: QuestionType.MULTI_SELECT, options: [{ key: "a", label: "A" }] }),
      ),
    ).toBe(false);
  });
});

describe("answer buttons", () => {
  test("style explicit approve and reject, and leave other answers neutral", () => {
    const tree = render(
      <InterviewDock
        runId="run-1"
        questions={[
          specGate({
            options: [
              { key: "A", label: "[A] Approve" },
              { key: "R", label: "[R] Revise" },
              { key: "X", label: "[X] Reject" },
            ],
          }),
        ]}
      />,
    );
    const buttons = buttonsByText(tree);
    expect(buttons.Approve!.props.className).toBe(PRIMARY_BUTTON_CLASS);
    expect(buttons.Reject!.props.className).toBe(DANGER_BUTTON_CLASS);
    expect(buttons.Revise!.props.className).toBe(DOCK_CHOICE_BUTTON);
  });

  test("show keycap hints only where there is hover", () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    const approve = buttonsByText(tree).Approve!;
    const keycap = approve.findByType("kbd");
    expect(keycap.children).toEqual(["A"]);
    expect(keycap.props.className).toContain("hidden");
    expect(keycap.props.className).toContain("[@media(hover:hover)]:inline-flex");
    expect(approve.props["aria-keyshortcuts"]).toBe("A");
  });
});

describe("rejecting takes two steps", () => {
  test("clicking Reject arms a confirmation instead of sending", async () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);

    act(() => buttonsByText(tree).Reject!.props.onClick());
    await settle();

    expect(api.answers).toEqual([]);
    const confirm = buttonsByText(tree)["Confirm reject (Enter)"];
    expect(confirm).toBeDefined();
    expect(confirm!.props.autoFocus).toBe(true);

    await act(async () => {
      confirm!.props.onClick();
      await Promise.resolve();
    });
    await settle();
    expect(api.answers).toEqual([{ kind: "selected", option_key: "X" }]);
  });

  test("clicking Reject again does not confirm", async () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    act(() => buttonsByText(tree).Reject!.props.onClick());
    act(() => buttonsByText(tree).Reject!.props.onClick());
    await settle();
    expect(api.answers).toEqual([]);
  });

  test("Cancel disarms", () => {
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    act(() => buttonsByText(tree).Reject!.props.onClick());
    act(() => buttonsByText(tree).Cancel!.props.onClick());
    expect(buttonsByText(tree)["Confirm reject (Enter)"]).toBeUndefined();
  });

  test("an armed reject disarms on its own after five seconds", () => {
    const timers: { callback: () => void; ms: number }[] = [];
    const originalSetTimeout = globalThis.setTimeout;
    globalThis.setTimeout = ((callback: () => void, ms?: number) => {
      timers.push({ callback, ms: ms ?? 0 });
      return originalSetTimeout(() => undefined, 0);
    }) as typeof setTimeout;
    try {
      const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
      act(() => buttonsByText(tree).Reject!.props.onClick());
      const disarm = timers.find((timer) => timer.ms === 5_000);
      expect(disarm).toBeDefined();
      act(() => disarm!.callback());
      expect(buttonsByText(tree)["Confirm reject (Enter)"]).toBeUndefined();
    } finally {
      globalThis.setTimeout = originalSetTimeout;
    }
  });
});

describe("single-key shortcuts", () => {
  function mount(question = specGate()) {
    const scopes: Scopes = { targets: [] };
    const tree = render(<InterviewDock runId="run-1" questions={[question]} />, scopes);
    const scope = scopes.targets.at(-1)!;
    expect(scope).toBeDefined();
    return { tree, scope };
  }

  test("A approves straight away", async () => {
    const { scope } = mount();
    const event = pressKey(scope, { key: "a" });
    await settle();
    expect(event.defaultPrevented).toBe(true);
    expect(api.answers).toEqual([{ kind: "selected", option_key: "A" }]);
  });

  test("X arms, a second X does not confirm, Enter does", async () => {
    const { tree, scope } = mount();

    pressKey(scope, { key: "x" });
    expect(buttonsByText(tree)["Confirm reject (Enter)"]).toBeDefined();
    pressKey(scope, { key: "X" });
    await settle();
    expect(api.answers).toEqual([]);

    pressKey(scope, { key: "Enter" });
    await settle();
    expect(api.answers).toEqual([{ kind: "selected", option_key: "X" }]);
  });

  test("Escape disarms, after which Enter does nothing", async () => {
    const { tree, scope } = mount();
    pressKey(scope, { key: "x" });
    pressKey(scope, { key: "Escape" });
    expect(buttonsByText(tree)["Confirm reject (Enter)"]).toBeUndefined();
    pressKey(scope, { key: "Enter" });
    await settle();
    expect(api.answers).toEqual([]);
  });

  test("ignore modifier chords and held keys", async () => {
    const { scope } = mount();
    for (const init of [
      { key: "a", metaKey: true },
      { key: "a", ctrlKey: true },
      { key: "a", altKey: true },
      { key: "a", repeat: true },
    ]) {
      const event = pressKey(scope, init);
      expect(event.defaultPrevented).toBe(false);
    }
    await settle();
    expect(api.answers).toEqual([]);
  });

  test("yes/no answers with Y and N", async () => {
    const { scope } = mount(makeQuestion());
    pressKey(scope, { key: "n" });
    await settle();
    expect(api.answers).toEqual([{ kind: "no" }]);
  });
});

describe("reviewed files", () => {
  test("offers the changed spec the gate asks about, and previews it in place", async () => {
    api.files = [
      fileDiff("docs/specs/login.md", "# Login spec\n\nUsers sign in."),
      fileDiff("src/login.ts", "export {}"),
    ];
    const tree = render(<InterviewDock runId="run-1" questions={[specGate()]} />);
    await settle();

    const chip = buttonsByText(tree)["Review docs/specs/login.md"];
    expect(chip).toBeDefined();
    expect(treeText(tree)).not.toContain("src/login.ts");

    act(() => chip!.props.onClick());
    tree.root.findByProps({ "aria-label": "Preview of docs/specs/login.md" });
    expect(JSON.stringify(tree.toJSON())).toContain("Login spec");
    // The answer controls stay where they were.
    expect(buttonsByText(tree).Approve).toBeDefined();
    const link = tree.root.findAllByType("a").find((a) => instanceHref(a).includes("/files"));
    expect(instanceHref(link!)).toBe("/runs/run-1/files#file=docs%2Fspecs%2Flogin.md");
  });

  test("looks again when the next round of a revise loop asks", async () => {
    api.files = [fileDiff("docs/specs/login.md", "v1")];
    const tree = render(<InterviewDock runId="run-1" questions={[specGate({ id: "spec.gate#2" })]} />);
    await settle();
    const before = api.fileRequests;
    expect(before).toBeGreaterThan(0);

    act(() => {
      tree.update(
        <AnswerTestProviders>
          <InterviewDock runId="run-1" questions={[specGate({ id: "spec.gate#5" })]} />
        </AnswerTestProviders>,
      );
    });
    await settle();
    expect(api.fileRequests).toBeGreaterThan(before);
  });
});

function instanceHref(node: { props: Record<string, unknown> }): string {
  return String(node.props.href ?? "");
}

describe("contextPreview", () => {
  test("uses the first non-empty line", () => {
    expect(contextPreview("\n\nPlan is ready\nSecond line")).toBe("Plan is ready");
  });

  test("truncates a long first line", () => {
    const preview = contextPreview("x".repeat(200));
    expect(preview).toHaveLength(61);
    expect(preview.endsWith("…")).toBe(true);
  });

  test("returns an empty string for blank context", () => {
    expect(contextPreview("   \n  ")).toBe("");
  });
});

describe("shouldStackOptions", () => {
  test("keeps short labels as a wrapping row", () => {
    expect(
      shouldStackOptions([
        { key: "a", label: "Approve" },
        { key: "b", label: "Revise" },
      ]),
    ).toBe(false);
  });

  test("stacks once a label is too long to sit in a pill", () => {
    expect(
      shouldStackOptions([
        { key: "a", label: "Approve" },
        { key: "b", label: "Review complete; sync the current Markdown document" },
      ]),
    ).toBe(true);
  });

  test("stacks when any option carries a description", () => {
    expect(
      shouldStackOptions([
        { key: "a", label: "Approve", description: "Deploy the current patch" },
      ]),
    ).toBe(true);
  });
});

describe("displayLabel", () => {
  test("strips bracketed accelerator", () => {
    expect(displayLabel("[A] Approve")).toBe("Approve");
  });

  test("strips parenthesis accelerator", () => {
    expect(displayLabel("Y) Yes, deploy")).toBe("Yes, deploy");
  });

  test("strips dash accelerator", () => {
    expect(displayLabel("Y - Yes, deploy")).toBe("Yes, deploy");
  });

  test("returns original label when no accelerator pattern matches", () => {
    expect(displayLabel("Plain label")).toBe("Plain label");
  });

  test("falls back to original label when stripping yields empty string", () => {
    expect(displayLabel("[A]")).toBe("[A]");
  });
});
