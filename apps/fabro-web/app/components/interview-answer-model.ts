/**
 * The rules behind answering an interview question, shared by the docked
 * question panel (`interview-dock.tsx`) and the gate stage's inline Q&A
 * (`stage-renderers/human-qa.tsx`): which answers a question offers, how each
 * is styled, which key picks it, and when the dock can sit as a single row.
 *
 * Kept free of React so the rules are tested on their own.
 */
import { QuestionType } from "@qltysh/fabro-api-client";
import type {
  ApiQuestion,
  InterviewOption,
  SubmitAnswerRequest,
} from "@qltysh/fabro-api-client";

import { displayLabel } from "./interview-label";

/**
 * Options stack into a list once a label is long enough that a row of pills
 * would wrap mid-sentence.
 */
const STACK_LABEL_LENGTH = 40;

/** The compact dock only holds labels short enough to sit in one row. */
export const COMPACT_LABEL_LENGTH = 24;

/** The compact dock holds at most this many answers. */
export const COMPACT_MAX_CHOICES = 3;

/** How long an armed destructive answer waits for its confirmation. */
export const CONFIRM_DISARM_MS = 5_000;

/**
 * How an answer is styled. Only explicit approvals and explicit rejections
 * get a tone; an unfamiliar label stays neutral rather than being guessed at.
 */
export type AnswerTone = "primary" | "danger" | "neutral";

const PRIMARY_WORDS = new Set(["approve", "approved", "accept", "accepted"]);
const DANGER_WORDS = new Set([
  "reject",
  "rejected",
  "deny",
  "denied",
  "decline",
  "declined",
  "stop",
  "abort",
]);

/** The tone of an option, from the first word of its label. */
export function labelTone(label: string): AnswerTone {
  const first = displayLabel(label).toLowerCase().match(/^[a-z]+/)?.[0] ?? "";
  if (PRIMARY_WORDS.has(first)) return "primary";
  if (DANGER_WORDS.has(first)) return "danger";
  return "neutral";
}

/**
 * The single key that picks an option: its key when that is one letter or
 * digit, else the accelerator its label leads with (`[A] Approve`).
 */
export function optionShortcut(option: InterviewOption): string | null {
  if (/^[A-Za-z0-9]$/.test(option.key)) return option.key.toUpperCase();
  const accelerator = /^\[([A-Za-z0-9])\]/.exec(option.label.trim());
  return accelerator ? accelerator[1]!.toUpperCase() : null;
}

/** One answer a question offers as a button. */
export interface AnswerChoice {
  /** Stable within the question. */
  id: string;
  label: string;
  /** Accessible name, when the visible label alone is too terse. */
  ariaLabel?: string;
  tone: AnswerTone;
  /** Upper-case key that picks it, when it has one. */
  shortcut: string | null;
  answer: SubmitAnswerRequest;
  option?: InterviewOption;
}

/**
 * The single-pick answers a question offers as buttons. Multi-select and
 * freeform questions offer none: their answer is composed, not picked.
 */
export function answerChoices(question: ApiQuestion): AnswerChoice[] {
  switch (question.question_type) {
    case QuestionType.YES_NO:
      return [
        { id: "no", label: "No", ariaLabel: "Answer no", tone: "neutral", shortcut: "N", answer: { kind: "no" } },
        { id: "yes", label: "Yes", ariaLabel: "Answer yes", tone: "primary", shortcut: "Y", answer: { kind: "yes" } },
      ];
    case QuestionType.CONFIRMATION:
      return [
        { id: "yes", label: "Confirm", tone: "primary", shortcut: null, answer: { kind: "yes" } },
      ];
    case QuestionType.MULTIPLE_CHOICE: {
      const taken = new Set<string>();
      return question.options.map((option) => {
        let shortcut = optionShortcut(option);
        if (shortcut && taken.has(shortcut)) shortcut = null;
        if (shortcut) taken.add(shortcut);
        return {
          id: `option:${option.key}`,
          label: displayLabel(option.label),
          tone: labelTone(option.label),
          shortcut,
          answer: { kind: "selected", option_key: option.key },
          option,
        };
      });
    }
    default:
      return [];
  }
}

/**
 * Long labels wrap badly as pills, so they become a stacked list instead.
 */
export function shouldStackOptions(options: InterviewOption[]): boolean {
  return options.some(
    (option) =>
      option.label.length > STACK_LABEL_LENGTH ||
      Boolean(option.description) ||
      Boolean(option.preview),
  );
}

/**
 * Whether the dock opens as a single row: only a single pick among at most
 * three short answers. Anything the operator has to compose or read through —
 * freeform, multi-select, stacked or long options — opens expanded.
 */
export function prefersCompactDock(question: ApiQuestion): boolean {
  switch (question.question_type) {
    case QuestionType.YES_NO:
    case QuestionType.CONFIRMATION:
      return true;
    case QuestionType.MULTIPLE_CHOICE: {
      const { options } = question;
      return (
        options.length > 0 &&
        options.length <= COMPACT_MAX_CHOICES &&
        !shouldStackOptions(options) &&
        options.every(
          (option) => displayLabel(option.label).length <= COMPACT_LABEL_LENGTH,
        )
      );
    }
    default:
      return false;
  }
}

/** A stage as the route and the stage list name it. */
export interface StageRef {
  /** `node@visit`, the stage route's id. */
  id: string;
  nodeId?: string | null;
}

/**
 * Whether a pending question was asked by this stage. The server names the
 * stage by its id (`spec.gate@1`), or by the bare node when the stage was not
 * yet known when the question was asked.
 */
export function questionBelongsToStage(
  question: Pick<ApiQuestion, "stage">,
  stage: StageRef,
): boolean {
  if (question.stage === stage.id) return true;
  if (question.stage.includes("@")) return false;
  const at = stage.id.lastIndexOf("@");
  const node = stage.nodeId ?? (at > 0 ? stage.id.slice(0, at) : stage.id);
  return question.stage === node;
}

/** The parts of a keydown the shortcut rules read. */
export interface ShortcutKeyEvent {
  key: string;
  repeat?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  isComposing?: boolean;
  defaultPrevented?: boolean;
  target?: EventTarget | null;
}

export type ShortcutIntent =
  | { kind: "none" }
  | { kind: "choose"; choiceId: string }
  | { kind: "confirm" }
  | { kind: "disarm" };

interface TargetLike {
  tagName?: unknown;
  isContentEditable?: unknown;
}

function tagNameOf(target: EventTarget | null | undefined): string {
  const tag = (target as TargetLike | null | undefined)?.tagName;
  return typeof tag === "string" ? tag.toUpperCase() : "";
}

/** Focus is somewhere the key is text, not a command. */
export function isTextEntryTarget(target: EventTarget | null | undefined): boolean {
  const tag = tagNameOf(target);
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  return (target as TargetLike | null | undefined)?.isContentEditable === true;
}

/** Focus is on a control that Enter already activates natively. */
function isActivatableTarget(target: EventTarget | null | undefined): boolean {
  const tag = tagNameOf(target);
  return tag === "BUTTON" || tag === "A" || tag === "SUMMARY";
}

/**
 * What a key press inside the answer panel does.
 *
 * A held key, a key with Cmd/Ctrl/Alt, and anything typed into a text field
 * do nothing. While a destructive answer is armed only Enter (confirm) and
 * Escape (disarm) count: pressing its letter again does not confirm, so a
 * double tap cannot reject by accident.
 */
export function resolveAnswerShortcut(
  event: ShortcutKeyEvent,
  choices: readonly AnswerChoice[],
  armedId: string | null,
): ShortcutIntent {
  const none: ShortcutIntent = { kind: "none" };
  if (event.defaultPrevented || event.repeat || event.isComposing) return none;
  if (event.metaKey || event.ctrlKey || event.altKey) return none;
  if (isTextEntryTarget(event.target)) return none;

  if (armedId !== null) {
    if (event.key === "Escape") return { kind: "disarm" };
    if (event.key === "Enter") {
      return isActivatableTarget(event.target) ? none : { kind: "confirm" };
    }
    return none;
  }

  if (event.key.length !== 1) return none;
  const key = event.key.toUpperCase();
  const choice = choices.find((candidate) => candidate.shortcut === key);
  return choice ? { kind: "choose", choiceId: choice.id } : none;
}

/**
 * The label a question's kind gets in the stage Q&A. A pick between options
 * reads as a decision (an approval when it offers approve/reject), with the
 * freeform reply noted beside it rather than replacing it.
 */
export function questionKindLabel(question: {
  questionType: string;
  options: InterviewOption[];
}): string {
  const type = question.questionType;
  if (type === "multi_select" || type === "MultiSelect") return "Multi-select";
  if (question.options.length > 0) {
    return question.options.some((option) => labelTone(option.label) !== "neutral")
      ? "Approval"
      : "Decision";
  }
  switch (type) {
    case "yes_no":
    case "YesNo":
      return "Yes / No";
    case "confirmation":
    case "Confirmation":
      return "Confirmation";
    case "multiple_choice":
    case "MultipleChoice":
      return "Decision";
    case "freeform":
    case "Freeform":
      return "Freeform";
    default:
      return type.replace(/_/g, " ");
  }
}
