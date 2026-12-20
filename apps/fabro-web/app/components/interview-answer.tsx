import { useCallback, useState, type RefObject } from "react";
import { CheckIcon } from "@heroicons/react/20/solid";
import { QuestionType } from "@qltysh/fabro-api-client";
import type {
  ApiQuestion,
  InterviewOption,
  SubmitAnswerRequest,
} from "@qltysh/fabro-api-client";

import { useElementEvent, useTimeout } from "../hooks/effects";
import { ApiError } from "../lib/api-client";
import { classNames } from "../lib/class-names";
import { useSubmitInterviewAnswer } from "../lib/mutations";
import {
  answerChoices,
  CONFIRM_DISARM_MS,
  resolveAnswerShortcut,
  shouldStackOptions,
  type AnswerChoice,
} from "./interview-answer-model";
import { displayLabel } from "./interview-label";
import {
  DockComposer,
  DOCK_CHOICE_BUTTON,
  DOCK_CHOICE_BUTTON_SELECTED,
  DOCK_HEADER_BUTTON,
} from "./run-dock";
import { Spinner } from "./state";
import {
  DANGER_BUTTON_CLASS,
  PRIMARY_BUTTON_CLASS,
} from "./ui";

/**
 * The interactive half of answering a question, shared by the docked panel
 * and the gate stage's inline Q&A so both submit through the same mutation,
 * report the same errors and follow the same confirmation and shortcut rules.
 */

export type SubmitAnswer = (answer: SubmitAnswerRequest) => Promise<boolean>;

export interface InterviewAnswerState {
  /** Resolves `true` once the server accepted the answer. */
  submit: SubmitAnswer;
  submitting: boolean;
  error: string | null;
}

/**
 * Submits answers to one question. A failure keeps its message until the next
 * attempt, so the caller can show it beside the controls that caused it.
 */
export function useInterviewAnswer(
  runId: string,
  questionId: string,
  onFailure?: () => void,
): InterviewAnswerState {
  const submitMutation = useSubmitInterviewAnswer(runId);
  const [error, setError] = useState<string | null>(null);

  const submit = useCallback<SubmitAnswer>(
    async (answer) => {
      setError(null);
      try {
        await submitMutation.trigger({ questionId, answer });
        return true;
      } catch (caught) {
        setError(interviewSubmitErrorMessage(caught));
        onFailure?.();
        return false;
      }
    },
    [onFailure, questionId, submitMutation],
  );

  return { submit, submitting: submitMutation.isMutating, error };
}

export function interviewSubmitErrorMessage(error: unknown): string {
  if (error instanceof ApiError) {
    return error.requestId
      ? `${error.message} Request ID: ${error.requestId}`
      : error.message;
  }
  return error instanceof Error ? error.message : "Couldn't submit your answer.";
}

export interface AnswerController {
  choices: AnswerChoice[];
  /** The destructive answer waiting for its confirmation. */
  armed: AnswerChoice | null;
  submitting: boolean;
  /** Picks an answer. A destructive one arms instead of submitting. */
  choose: (choiceId: string) => void;
  confirm: () => void;
  disarm: () => void;
}

/**
 * Owns picking an answer for one question: the two-step confirmation of a
 * destructive answer and the single-key shortcuts.
 *
 * Shortcuts listen on `scopeRef`, the dock or gate panel, so they only fire
 * while focus is inside it. The element must stay mounted for the lifetime of
 * the controller (switching the dock between compact and expanded must not
 * replace it). An armed answer disarms on Escape, on Cancel, or after
 * CONFIRM_DISARM_MS.
 */
export function useAnswerController({
  question,
  submitting,
  onSubmit,
  scopeRef,
}: {
  question: ApiQuestion;
  submitting: boolean;
  onSubmit: SubmitAnswer;
  scopeRef: RefObject<HTMLElement | null>;
}): AnswerController {
  const choices = answerChoices(question);
  const [armedId, setArmedId] = useState<string | null>(null);
  const armed = choices.find((choice) => choice.id === armedId) ?? null;

  const disarm = useCallback(() => setArmedId(null), []);
  useTimeout(disarm, CONFIRM_DISARM_MS, armed !== null);

  function choose(choiceId: string) {
    if (submitting) return;
    const choice = choices.find((candidate) => candidate.id === choiceId);
    if (!choice) return;
    if (choice.tone === "danger") {
      setArmedId(choice.id);
      return;
    }
    setArmedId(null);
    void onSubmit(choice.answer);
  }

  function confirm() {
    if (submitting || !armed) return;
    setArmedId(null);
    void onSubmit(armed.answer);
  }

  useElementEvent(
    scopeRef,
    "keydown",
    (event) => {
      if (submitting) return;
      const intent = resolveAnswerShortcut(event, choices, armed?.id ?? null);
      if (intent.kind === "none") return;
      event.preventDefault();
      if (intent.kind === "choose") choose(intent.choiceId);
      else if (intent.kind === "confirm") confirm();
      else disarm();
    },
    undefined,
    choices.length > 0,
  );

  return { choices, armed, submitting, choose, confirm, disarm };
}

/**
 * A subtle hint for a single-key shortcut. Hidden where there is no hover,
 * which is where there is usually no keyboard either.
 */
export function Keycap({ children }: { children: string }) {
  return (
    <kbd
      aria-hidden="true"
      className="hidden min-w-4 items-center justify-center rounded border border-current/25 px-1 font-mono text-[0.625rem]/4 font-medium opacity-70 [@media(hover:hover)]:inline-flex"
    >
      {children}
    </kbd>
  );
}

function choiceButtonClass(choice: AnswerChoice, stacked: boolean): string {
  const base =
    choice.tone === "primary"
      ? PRIMARY_BUTTON_CLASS
      : choice.tone === "danger"
        ? DANGER_BUTTON_CLASS
        : DOCK_CHOICE_BUTTON;
  return stacked ? `${base} justify-start text-left` : base;
}

/**
 * The single-pick answers as buttons, with the inline confirmation a
 * destructive answer needs before it is sent.
 */
export function ChoiceButtons({
  controller,
  stacked = false,
  className,
}: {
  controller: AnswerController;
  stacked?: boolean;
  className?: string;
}) {
  const { choices, armed, submitting } = controller;
  if (choices.length === 0) return null;

  return (
    <div
      className={classNames(
        stacked
          ? "flex flex-col items-stretch gap-2"
          : "flex flex-wrap items-center gap-2",
        className,
      )}
    >
      {choices.map((choice) => (
        <button
          key={choice.id}
          type="button"
          disabled={submitting}
          aria-keyshortcuts={choice.shortcut ?? undefined}
          aria-pressed={choice.tone === "danger" ? armed?.id === choice.id : undefined}
          aria-label={choice.ariaLabel}
          onClick={() => controller.choose(choice.id)}
          className={choiceButtonClass(choice, stacked)}
        >
          {choice.tone === "primary" &&
            (submitting ? (
              <Spinner className="size-4" />
            ) : (
              <CheckIcon className="size-4" aria-hidden="true" />
            ))}
          {choice.option ? (
            <OptionLabel option={choice.option} />
          ) : (
            <span>{choice.label}</span>
          )}
          {choice.shortcut && <Keycap>{choice.shortcut}</Keycap>}
        </button>
      ))}
      {armed && <ConfirmDestructive controller={controller} choice={armed} />}
    </div>
  );
}

function ConfirmDestructive({
  controller,
  choice,
}: {
  controller: AnswerController;
  choice: AnswerChoice;
}) {
  const verb = choice.label.toLowerCase();
  return (
    <div
      role="group"
      aria-label={`Confirm ${verb}`}
      className="flex flex-wrap items-center gap-2"
    >
      {/* Focus moves here when armed, so Enter confirms from the keyboard and
          the armed button itself can't be double-clicked into a submit. */}
      <button
        type="button"
        autoFocus
        disabled={controller.submitting}
        aria-keyshortcuts="Enter"
        onClick={controller.confirm}
        className={DANGER_BUTTON_CLASS}
      >
        Confirm {verb}{" "}
        <span className="hidden [@media(hover:hover)]:inline">(Enter)</span>
      </button>
      <button
        type="button"
        aria-keyshortcuts="Escape"
        onClick={controller.disarm}
        className={DOCK_HEADER_BUTTON}
      >
        Cancel
        <Keycap>Esc</Keycap>
      </button>
    </div>
  );
}

export function OptionLabel({ option }: { option: InterviewOption }) {
  return (
    <span className="text-left">
      <span className="block">{displayLabel(option.label)}</span>
      {option.description && (
        <span className="mt-0.5 block text-xs/5 font-normal opacity-80">
          {option.description}
        </span>
      )}
      {option.preview && (
        <span
          data-testid="interview-option-preview"
          className="mt-1 block whitespace-pre-wrap rounded bg-overlay-strong px-2 py-1 font-mono text-[11px]/4 font-normal text-fg-3"
        >
          {option.preview}
        </span>
      )}
    </span>
  );
}

/**
 * Every way to answer a question: the picks, a multi-select, or a reply.
 */
export function QuestionBody({
  question,
  controller,
  submitting,
  onSubmit,
  composerAutoFocus = false,
}: {
  question: ApiQuestion;
  controller: AnswerController;
  submitting: boolean;
  onSubmit: SubmitAnswer;
  composerAutoFocus?: boolean;
}) {
  switch (question.question_type) {
    case QuestionType.YES_NO:
    case QuestionType.CONFIRMATION:
      return <ChoiceButtons controller={controller} />;
    case QuestionType.MULTI_SELECT:
      return (
        <MultiSelectBody
          options={question.options}
          submitting={submitting}
          onSubmit={onSubmit}
        />
      );
    case QuestionType.MULTIPLE_CHOICE:
      return (
        <div className="space-y-2.5">
          <ChoiceButtons
            controller={controller}
            stacked={shouldStackOptions(question.options)}
          />
          {question.allow_freeform && (
            <FreeformAnswer
              submitting={submitting}
              onSubmit={onSubmit}
              autoFocus={composerAutoFocus}
              placeholder={
                question.options.length > 0
                  ? "Or write feedback or a custom response…"
                  : "Write your response…"
              }
            />
          )}
        </div>
      );
    case QuestionType.FREEFORM:
      return (
        <FreeformAnswer
          submitting={submitting}
          onSubmit={onSubmit}
          autoFocus={composerAutoFocus}
          placeholder="Write your response…"
        />
      );
    default:
      return null;
  }
}

function MultiSelectBody({
  options,
  submitting,
  onSubmit,
}: {
  options: InterviewOption[];
  submitting: boolean;
  onSubmit: SubmitAnswer;
}) {
  const [selected, setSelected] = useState<Set<string>>(new Set());

  function toggle(key: string) {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  const selectedKeys: string[] = [];
  for (const option of options) {
    if (selected.has(option.key)) selectedKeys.push(option.key);
  }

  const stacked = shouldStackOptions(options);

  return (
    <div className="space-y-2.5">
      <div
        className={
          stacked
            ? "flex flex-col items-stretch gap-2"
            : "flex flex-wrap items-center gap-2"
        }
      >
        {options.map((option) => {
          const isSelected = selected.has(option.key);
          const base = isSelected ? DOCK_CHOICE_BUTTON_SELECTED : DOCK_CHOICE_BUTTON;
          return (
            <button
              key={option.key}
              type="button"
              disabled={submitting}
              aria-pressed={isSelected}
              onClick={() => toggle(option.key)}
              className={stacked ? `${base} justify-start` : base}
            >
              {isSelected && <CheckIcon className="size-3.5" aria-hidden="true" />}
              <OptionLabel option={option} />
            </button>
          );
        })}
      </div>
      <div className="flex items-center justify-between gap-3">
        <p className="text-xs text-fg-muted tabular-nums">
          {selectedKeys.length} selected
        </p>
        <button
          type="button"
          disabled={submitting || selectedKeys.length === 0}
          onClick={() => void onSubmit({ kind: "multi_selected", option_keys: selectedKeys })}
          className={PRIMARY_BUTTON_CLASS}
        >
          {submitting ? (
            <Spinner className="size-4" />
          ) : (
            <CheckIcon className="size-4" aria-hidden="true" />
          )}
          Submit selection
        </button>
      </div>
    </div>
  );
}

function FreeformAnswer({
  submitting,
  onSubmit,
  placeholder,
  autoFocus,
}: {
  submitting: boolean;
  onSubmit: SubmitAnswer;
  placeholder: string;
  autoFocus: boolean;
}) {
  return (
    <DockComposer
      onSubmit={(text) => onSubmit({ kind: "text", text })}
      placeholder={placeholder}
      submitLabel="Send"
      submitting={submitting}
      ariaLabel="Interview answer"
      autoFocus={autoFocus}
    />
  );
}
