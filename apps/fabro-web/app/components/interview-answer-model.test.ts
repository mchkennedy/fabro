import { describe, expect, test } from "bun:test";
import { QuestionType, type ApiQuestion } from "@qltysh/fabro-api-client";

import {
  answerChoices,
  isTextEntryTarget,
  labelTone,
  optionShortcut,
  questionBelongsToStage,
  questionKindLabel,
  resolveAnswerShortcut,
  type ShortcutKeyEvent,
} from "./interview-answer-model";

const gate: ApiQuestion = {
  id: "spec.gate#2",
  text: "Review the spec.",
  stage: "spec.gate@1",
  question_type: QuestionType.MULTIPLE_CHOICE,
  options: [
    { key: "A", label: "[A] Approve" },
    { key: "X", label: "[X] Reject" },
  ],
  allow_freeform: true,
};

const choices = answerChoices(gate);
const target = (tagName: string, isContentEditable = false) =>
  ({ tagName, isContentEditable }) as unknown as EventTarget;
const key = (init: Partial<ShortcutKeyEvent> & { key: string }): ShortcutKeyEvent => init;

describe("labelTone", () => {
  test("styles only explicit approvals and rejections", () => {
    expect(labelTone("[A] Approve")).toBe("primary");
    expect(labelTone("Accept the suggestions")).toBe("primary");
    expect(labelTone("[X] Reject")).toBe("danger");
    expect(labelTone("Deny")).toBe("danger");
    expect(labelTone("Stop here")).toBe("danger");
  });

  test("leaves unfamiliar labels neutral", () => {
    expect(labelTone("Revise")).toBe("neutral");
    expect(labelTone("Ship it")).toBe("neutral");
    expect(labelTone("Stopwatch")).toBe("neutral");
    expect(labelTone("Rejection notes")).toBe("neutral");
  });
});

describe("optionShortcut", () => {
  test("uses a one-character key, else the label's accelerator", () => {
    expect(optionShortcut({ key: "a", label: "Approve" })).toBe("A");
    expect(optionShortcut({ key: "approve", label: "[A] Approve" })).toBe("A");
    expect(optionShortcut({ key: "approve", label: "Approve" })).toBeNull();
  });

  test("gives a repeated shortcut only to the first option", () => {
    const repeated = answerChoices({
      ...gate,
      options: [
        { key: "approve", label: "[A] Approve" },
        { key: "again", label: "[A] Again" },
      ],
    });
    expect(repeated.map((choice) => choice.shortcut)).toEqual(["A", null]);
  });
});

describe("resolveAnswerShortcut", () => {
  test("picks the option for its key, either case", () => {
    expect(resolveAnswerShortcut(key({ key: "a" }), choices, null)).toEqual({
      kind: "choose",
      choiceId: "option:A",
    });
    expect(resolveAnswerShortcut(key({ key: "X" }), choices, null)).toEqual({
      kind: "choose",
      choiceId: "option:X",
    });
  });

  test("ignores modifier chords, held keys and IME composition", () => {
    for (const event of [
      key({ key: "a", metaKey: true }),
      key({ key: "a", ctrlKey: true }),
      key({ key: "a", altKey: true }),
      key({ key: "a", repeat: true }),
      key({ key: "a", isComposing: true }),
      key({ key: "a", defaultPrevented: true }),
    ]) {
      expect(resolveAnswerShortcut(event, choices, null)).toEqual({ kind: "none" });
    }
  });

  test("ignores keys typed into text fields", () => {
    for (const field of [target("INPUT"), target("textarea"), target("SELECT"), target("DIV", true)]) {
      expect(isTextEntryTarget(field)).toBe(true);
      expect(resolveAnswerShortcut(key({ key: "a", target: field }), choices, null)).toEqual({
        kind: "none",
      });
      expect(resolveAnswerShortcut(key({ key: "Enter", target: field }), choices, "option:X")).toEqual({
        kind: "none",
      });
    }
    expect(isTextEntryTarget(target("BUTTON"))).toBe(false);
  });

  test("while armed, only Enter confirms and Escape disarms", () => {
    expect(resolveAnswerShortcut(key({ key: "Enter" }), choices, "option:X")).toEqual({ kind: "confirm" });
    expect(resolveAnswerShortcut(key({ key: "Escape" }), choices, "option:X")).toEqual({ kind: "disarm" });
    // A second X is not a confirmation, and another answer's key is ignored.
    expect(resolveAnswerShortcut(key({ key: "x" }), choices, "option:X")).toEqual({ kind: "none" });
    expect(resolveAnswerShortcut(key({ key: "a" }), choices, "option:X")).toEqual({ kind: "none" });
  });

  test("leaves Enter on a focused button to the button", () => {
    expect(
      resolveAnswerShortcut(key({ key: "Enter", target: target("BUTTON") }), choices, "option:X"),
    ).toEqual({ kind: "none" });
  });

  test("Enter and Escape do nothing when nothing is armed", () => {
    expect(resolveAnswerShortcut(key({ key: "Enter" }), choices, null)).toEqual({ kind: "none" });
    expect(resolveAnswerShortcut(key({ key: "Escape" }), choices, null)).toEqual({ kind: "none" });
  });
});

describe("questionBelongsToStage", () => {
  test("matches the stage id, or the bare node the server falls back to", () => {
    expect(questionBelongsToStage({ stage: "spec.gate@1" }, { id: "spec.gate@1" })).toBe(true);
    expect(questionBelongsToStage({ stage: "spec.gate" }, { id: "spec.gate@2" })).toBe(true);
    expect(questionBelongsToStage({ stage: "spec.gate@1" }, { id: "spec.gate@2" })).toBe(false);
    expect(questionBelongsToStage({ stage: "review.gate@1" }, { id: "spec.gate@1" })).toBe(false);
  });
});

describe("questionKindLabel", () => {
  test("reads options as a decision or approval, whatever kind the stream recorded", () => {
    expect(questionKindLabel({ questionType: "freeform", options: gate.options })).toBe("Approval");
    expect(
      questionKindLabel({ questionType: "freeform", options: [{ key: "1", label: "One" }] }),
    ).toBe("Decision");
    expect(questionKindLabel({ questionType: "freeform", options: [] })).toBe("Freeform");
    expect(questionKindLabel({ questionType: "yes_no", options: [] })).toBe("Yes / No");
  });
});
