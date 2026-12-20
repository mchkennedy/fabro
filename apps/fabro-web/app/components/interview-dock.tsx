import { useCallback, useRef, useState, type ReactNode } from "react";
import {
  ArrowRightIcon,
  ChatBubbleBottomCenterTextIcon,
  ChevronRightIcon,
  ChevronUpIcon,
} from "@heroicons/react/20/solid";
import type { ApiQuestion, ReviewTarget } from "@qltysh/fabro-api-client";

import {
  ChoiceButtons,
  QuestionBody,
  useAnswerController,
  useInterviewAnswer,
  type AnswerController,
} from "./interview-answer";
import { prefersCompactDock } from "./interview-answer-model";
import {
  ReviewTargetQuestion,
  safeReviewTarget,
} from "./review-target-question";
import { ReviewedFileChips } from "./reviewed-files";
import {
  RunDockShell,
  StatusDot,
  DOCK_HEADER_BUTTON,
} from "./run-dock";
import { ErrorMessage } from "./ui";

export {
  prefersCompactDock,
  shouldStackOptions,
} from "./interview-answer-model";

/** Shared by the plain question text and the review target rendering. */
const QUESTION_TEXT = "max-w-[78ch] text-base/6 font-medium text-pretty text-fg";

const DOCK_LABEL = "Interview question";

export interface InterviewDockProps {
  runId: string;
  questions: ApiQuestion[];
}

export function InterviewDock({ runId, questions }: InterviewDockProps) {
  const [activeIndex, setActiveIndex] = useState(0);

  const safeIndex = activeIndex < questions.length ? activeIndex : 0;
  const question = questions[safeIndex];

  if (!question) return null;

  const moreCount = questions.length - 1;

  return (
    // Keyed by question id, so a new question always arrives in its own
    // layout — never collapsed — with an empty composer. A collapsed panel
    // can never silently block a run.
    <InterviewQuestionDock
      key={question.id}
      runId={runId}
      question={question}
      moreCount={moreCount}
      onCycle={() =>
        setActiveIndex((index) => (index + 1) % questions.length)
      }
    />
  );
}

/**
 * One question in the dock. A single pick among a few short answers opens as
 * a compact one-row bar; everything else, and any question whose answer
 * failed to send, opens expanded with the context and the composer.
 */
function InterviewQuestionDock({
  runId,
  question,
  moreCount,
  onCycle,
}: {
  runId: string;
  question: ApiQuestion;
  moreCount: number;
  onCycle: () => void;
}) {
  // The shortcut scope: it stays mounted across compact and expanded, so the
  // keydown listener is never left on a replaced element.
  const scopeRef = useRef<HTMLDivElement | null>(null);
  const [expanded, setExpanded] = useState(() => !prefersCompactDock(question));
  const [collapsed, setCollapsed] = useState(false);
  const [composerAutoFocus, setComposerAutoFocus] = useState(false);
  const expandAfterFailure = useCallback(() => setExpanded(true), []);
  const answer = useInterviewAnswer(runId, question.id, expandAfterFailure);
  const controller = useAnswerController({
    question,
    submitting: answer.submitting,
    onSubmit: answer.submit,
    scopeRef,
  });
  const reviewTarget = safeReviewTarget(question.review_target);

  const moreButton =
    moreCount > 0 ? (
      <button type="button" onClick={onCycle} className={DOCK_HEADER_BUTTON}>
        <span className="tabular-nums">{moreCount}</span> more pending
        <ArrowRightIcon className="size-3" aria-hidden="true" />
      </button>
    ) : null;

  return (
    <div ref={scopeRef} tabIndex={-1} data-answer-scope="" className="outline-none">
      {expanded ? (
        <RunDockShell
          label={DOCK_LABEL}
          tone="waiting"
          status="Awaiting input"
          stage={question.stage}
          peek={question.text}
          collapsed={collapsed}
          onCollapsedChange={setCollapsed}
          headerActions={moreButton}
          body={
            <>
              {reviewTarget ? (
                <ReviewTargetQuestion
                  target={reviewTarget}
                  className={QUESTION_TEXT}
                />
              ) : (
                <p className={QUESTION_TEXT}>{question.text}</p>
              )}
              {question.context_display && (
                <ContextPanel text={question.context_display} />
              )}
              <ReviewedFileChips
                key={question.id}
                runId={runId}
                questionText={question.text}
              />
            </>
          }
          actions={
            <>
              <QuestionBody
                question={question}
                controller={controller}
                submitting={answer.submitting}
                onSubmit={answer.submit}
                composerAutoFocus={composerAutoFocus}
              />
              {answer.error && <ErrorMessage message={answer.error} />}
            </>
          }
        />
      ) : (
        <CompactInterviewBar
          runId={runId}
          question={question}
          reviewTarget={reviewTarget}
          controller={controller}
          moreButton={moreButton}
          onExpand={() => setExpanded(true)}
          onFeedback={() => {
            setComposerAutoFocus(true);
            setExpanded(true);
          }}
        />
      )}
    </div>
  );
}

/**
 * The single-row dock: state, stage, the question on one line, and the
 * answers. It wraps rather than truncating the answers on a narrow screen.
 */
function CompactInterviewBar({
  runId,
  question,
  reviewTarget,
  controller,
  moreButton,
  onExpand,
  onFeedback,
}: {
  runId: string;
  question: ApiQuestion;
  reviewTarget: ReviewTarget | null;
  controller: AnswerController;
  moreButton: ReactNode;
  onExpand: () => void;
  onFeedback: () => void;
}) {
  const compactText = "min-w-0 flex-1 truncate text-sm font-medium text-fg";
  return (
    <section
      aria-label={DOCK_LABEL}
      className="flex flex-wrap items-center gap-x-3 gap-y-2 px-5 py-2.5 sm:px-6"
    >
      <div className="flex min-w-0 flex-[1_1_18rem] items-center gap-2.5">
        <StatusDot tone="waiting" />
        <span role="status" className="shrink-0 text-sm font-medium text-fg-2">
          Awaiting input
        </span>
        {question.stage && (
          <>
            <span className="shrink-0 text-fg-muted" aria-hidden="true">
              ·
            </span>
            <span className="max-w-48 shrink-0 truncate font-mono text-xs text-fg-3">
              {question.stage}
            </span>
          </>
        )}
        {reviewTarget ? (
          <ReviewTargetQuestion target={reviewTarget} className={compactText} />
        ) : (
          <p className={compactText} title={question.text}>
            {question.text}
          </p>
        )}
      </div>
      <ReviewedFileChips
        key={question.id}
        runId={runId}
        questionText={question.text}
      />
      <div className="ml-auto flex flex-wrap items-center gap-2">
        <ChoiceButtons controller={controller} />
        {question.allow_freeform && (
          <button type="button" onClick={onFeedback} className={DOCK_HEADER_BUTTON}>
            <ChatBubbleBottomCenterTextIcon className="size-3.5" aria-hidden="true" />
            Feedback…
          </button>
        )}
        {moreButton}
        <button
          type="button"
          onClick={onExpand}
          aria-expanded={false}
          aria-label={`Expand ${DOCK_LABEL}`}
          className="inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-fg-3 transition-colors hover:bg-overlay hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500"
        >
          <ChevronUpIcon className="size-4" aria-hidden="true" />
        </button>
      </div>
    </section>
  );
}

/**
 * Context arrives collapsed. It repeats material the operator has usually
 * already read in the stage stream above, so it earns a line rather than a
 * standing panel.
 */
function ContextPanel({ text }: { text: string }) {
  return (
    <details className="group rounded-lg bg-panel-alt outline-1 -outline-offset-1 outline-line">
      <summary className="flex cursor-pointer list-none items-center gap-1.5 rounded-lg px-3 py-1.5 font-mono text-[0.6875rem] tracking-wide text-fg-muted uppercase transition-colors hover:text-fg-3 focus-visible:outline-2 focus-visible:-outline-offset-1 focus-visible:outline-teal-500 [&::-webkit-details-marker]:hidden">
        <ChevronRightIcon
          className="size-3 shrink-0 transition-transform group-open:rotate-90"
          aria-hidden="true"
        />
        Context from preceding stage
        <span className="ml-auto truncate pl-3 font-sans text-xs tracking-normal normal-case group-open:hidden">
          {contextPreview(text)}
        </span>
      </summary>
      <div className="px-3 pb-2.5 text-sm/6 text-fg-2">
        <pre className="font-sans whitespace-pre-wrap">{text}</pre>
      </div>
    </details>
  );
}

/** First line of the context, for the collapsed summary. */
export function contextPreview(text: string): string {
  let lineStart = 0;
  while (lineStart < text.length) {
    const newline = text.indexOf("\n", lineStart);
    const lineEnd = newline === -1 ? text.length : newline;
    const line = text.slice(lineStart, lineEnd).trim();
    if (line) {
      return line.length > 60 ? `${line.slice(0, 60).trimEnd()}…` : line;
    }
    if (newline === -1) break;
    lineStart = newline + 1;
  }
  return "";
}
