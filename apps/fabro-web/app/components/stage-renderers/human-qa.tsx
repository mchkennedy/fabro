import { useRef, type ReactNode } from "react";
import { useParams } from "react-router";
import {
  ChatBubbleLeftEllipsisIcon,
  CheckCircleIcon,
  ClockIcon,
  ExclamationTriangleIcon,
  NoSymbolIcon,
} from "@heroicons/react/20/solid";
import { StageState, type ApiQuestion } from "@qltysh/fabro-api-client";

import type { Stage } from "../stage-sidebar";
import {
  QuestionBody,
  useAnswerController,
  useInterviewAnswer,
} from "../interview-answer";
import {
  questionBelongsToStage,
  questionKindLabel,
} from "../interview-answer-model";
import { displayLabel } from "../interview-label";
import {
  ReviewTargetQuestion,
  safeReviewTarget,
} from "../review-target-question";
import { ReviewedFileChips } from "../reviewed-files";
import { ErrorMessage, Tooltip } from "../ui";
import { formatAbsoluteTs, formatDurationMs } from "../../lib/format";
import { useRunQuestions } from "../../lib/queries";
import { ACTIVE_STAGE_STATES } from "../../lib/stage-sidebar";
import { Markdown } from "./primitives";
import { StageMetaBar } from "./meta-bar";
import type {
  HumanInterviewPair,
  HumanQuestion,
  HumanResolution,
  InterviewOption,
} from "./helpers";

function answerLookup(options: InterviewOption[], answer: string): InterviewOption | null {
  const trimmed = answer.trim();
  return options.find((o) => o.key === trimmed || o.label === trimmed) ?? null;
}

function ResolutionBlock({
  resolution,
  options,
}: {
  resolution: HumanResolution;
  options: InterviewOption[];
}) {
  if (resolution.kind === "answered") {
    const matched = answerLookup(options, resolution.answer);
    return (
      <div className="rounded-lg bg-teal-500/5 p-4 outline-1 -outline-offset-1 outline-teal-500/20">
        <div className="mb-2 flex items-center gap-2 text-xs">
          <CheckCircleIcon className="size-3.5 text-teal-500" aria-hidden="true" />
          <span className="font-medium uppercase tracking-wider text-teal-500">
            Answered
          </span>
          {resolution.actor && (
            <span className="text-fg-muted">
              by <span className="font-mono text-fg-3">{resolution.actor}</span>
            </span>
          )}
          <span className="ml-auto inline-flex items-center gap-1 font-mono tabular-nums text-fg-muted">
            <ClockIcon className="size-3" aria-hidden="true" />
            {formatDurationMs(resolution.durationMs)}
          </span>
        </div>
        {matched ? (
          <div className="flex items-baseline gap-3">
            <span className="font-mono text-xs text-fg-muted">{matched.key}</span>
            <span className="text-sm text-fg-2">{displayLabel(matched.label)}</span>
          </div>
        ) : (
          <div className="text-sm text-fg-2">
            <Markdown content={resolution.answer || "(empty)"} />
          </div>
        )}
      </div>
    );
  }

  if (resolution.kind === "timeout") {
    return (
      <div className="rounded-lg bg-amber/5 p-4 outline-1 -outline-offset-1 outline-amber/20">
        <div className="flex items-center gap-2 text-xs">
          <ExclamationTriangleIcon className="size-3.5 text-amber" aria-hidden="true" />
          <span className="font-medium uppercase tracking-wider text-amber">Timed out</span>
          <span className="ml-auto inline-flex items-center gap-1 font-mono tabular-nums text-fg-muted">
            <ClockIcon className="size-3" aria-hidden="true" />
            {formatDurationMs(resolution.durationMs)}
          </span>
        </div>
      </div>
    );
  }

  return (
    <div className="rounded-lg bg-coral/5 p-4 outline-1 -outline-offset-1 outline-coral/20">
      <div className="flex items-center gap-2 text-xs">
        <NoSymbolIcon className="size-3.5 text-coral" aria-hidden="true" />
        <span className="font-medium uppercase tracking-wider text-coral">Interrupted</span>
        {resolution.actor && (
          <span className="text-fg-muted">
            by <span className="font-mono text-fg-3">{resolution.actor}</span>
          </span>
        )}
        <span className="ml-auto inline-flex items-center gap-1 font-mono tabular-nums text-fg-muted">
          <ClockIcon className="size-3" aria-hidden="true" />
          {formatDurationMs(resolution.durationMs)}
        </span>
      </div>
      {resolution.reason && (
        <p className="mt-2 text-sm text-fg-3">Reason: {resolution.reason}</p>
      )}
    </div>
  );
}

/**
 * A question still waiting. The amber bubble is static: the dock's dot is the
 * one animated awaiting-input indicator on the page.
 */
function PendingBlock({
  stageActive,
  children,
}: {
  stageActive: boolean;
  children?: ReactNode;
}) {
  if (!stageActive) {
    return (
      <div className="rounded-lg bg-overlay-strong p-4 outline-1 -outline-offset-1 outline-line-strong">
        <div className="flex items-center gap-2 text-xs">
          <ClockIcon className="size-3.5 text-fg-muted" aria-hidden="true" />
          <span className="font-medium uppercase tracking-wider text-fg-muted">
            Unanswered
          </span>
        </div>
      </div>
    );
  }
  return (
    <div className="space-y-3 rounded-lg bg-amber/5 p-4 outline-1 -outline-offset-1 outline-amber/25">
      <div className="flex items-center gap-2 text-xs">
        <span className="inline-flex size-5 items-center justify-center rounded-full bg-amber/15">
          <ChatBubbleLeftEllipsisIcon className="size-3 text-amber" aria-hidden="true" />
        </span>
        <span className="font-medium uppercase tracking-wider text-amber">
          Awaiting input
        </span>
      </div>
      {children}
    </div>
  );
}

/**
 * Answers a pending question in place, through the same submit, error and
 * shortcut rules as the dock. Its panel is the shortcut scope: keys only
 * answer while focus is inside it.
 */
function InlineAnswer({ runId, question }: { runId: string; question: ApiQuestion }) {
  const scopeRef = useRef<HTMLDivElement | null>(null);
  const answer = useInterviewAnswer(runId, question.id);
  const controller = useAnswerController({
    question,
    submitting: answer.submitting,
    onSubmit: answer.submit,
    scopeRef,
  });
  return (
    <div
      ref={scopeRef}
      tabIndex={-1}
      data-answer-scope=""
      className="space-y-3 outline-none"
    >
      <ReviewedFileChips key={question.id} runId={runId} questionText={question.text} />
      <QuestionBody
        question={question}
        controller={controller}
        submitting={answer.submitting}
        onSubmit={answer.submit}
      />
      {answer.error && <ErrorMessage message={answer.error} />}
    </div>
  );
}

function QuestionBlock({
  pair,
  stageActive,
  runId,
  liveQuestion,
}: {
  pair: HumanInterviewPair;
  stageActive: boolean;
  runId: string | undefined;
  /** The same question as the server lists it while it waits for an answer. */
  liveQuestion: ApiQuestion | undefined;
}) {
  const { question, resolution } = pair;
  const reviewTarget = safeReviewTarget(question.reviewTarget);
  const interactive = !resolution && liveQuestion !== undefined && runId !== undefined;
  return (
    <article className="space-y-3">
      <header className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <span className="inline-flex items-center gap-1.5 rounded-full bg-overlay-strong px-2 py-0.5 text-[10px] font-medium uppercase tracking-wider text-fg-2">
          <ChatBubbleLeftEllipsisIcon className="size-3" aria-hidden="true" />
          {questionKindLabel(question)}
        </span>
        {question.allowFreeform && question.options.length > 0 && (
          <span className="text-xs text-fg-muted">Freeform allowed</span>
        )}
        {question.timeoutSeconds && (
          <span className="text-xs text-fg-muted">
            timeout {Math.round(question.timeoutSeconds)}s
          </span>
        )}
        {question.ts && (
          <Tooltip label={formatAbsoluteTs(question.ts)}>
            <span className="ml-auto font-mono text-[11px] tabular-nums text-fg-muted">
              {new Date(question.ts).toLocaleTimeString()}
            </span>
          </Tooltip>
        )}
      </header>

      <div className="rounded-lg bg-panel p-4 outline-1 -outline-offset-1 outline-line">
        {reviewTarget ? (
          <ReviewTargetQuestion
            target={reviewTarget}
            className="text-sm/6 text-fg-2"
          />
        ) : (
          <Markdown content={question.question} />
        )}
        {question.contextDisplay && (
          <div className="mt-3 border-t border-line pt-3 text-xs text-fg-muted">
            <Markdown content={question.contextDisplay} />
          </div>
        )}
        {question.options.length > 0 && !interactive && (
          <ul className="mt-3 space-y-1.5">
            {question.options.map((option) => (
              <li
                key={option.key}
                className="flex items-baseline gap-3 rounded-md bg-overlay px-3 py-1.5"
              >
                <span className="inline-flex size-5 shrink-0 items-center justify-center rounded bg-overlay-strong font-mono text-[11px] text-fg-2">
                  {option.key}
                </span>
                <span className="min-w-0 text-sm text-fg-3">
                  <span>{displayLabel(option.label)}</span>
                  {option.description && (
                    <span className="mt-0.5 block text-xs/5 text-fg-muted">
                      {option.description}
                    </span>
                  )}
                  {option.preview && (
                    <span className="mt-1 block whitespace-pre-wrap rounded bg-overlay-strong px-2 py-1 font-mono text-[11px]/4 text-fg-3">
                      {option.preview}
                    </span>
                  )}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>

      {resolution ? (
        <ResolutionBlock resolution={resolution} options={question.options} />
      ) : (
        <PendingBlock stageActive={stageActive || interactive}>
          {interactive && <InlineAnswer runId={runId} question={liveQuestion} />}
        </PendingBlock>
      )}
    </article>
  );
}

/** A pending question the server lists before the stream has shown it. */
function pairFromApiQuestion(question: ApiQuestion): HumanInterviewPair {
  const asked: HumanQuestion = {
    ts: "",
    questionId: question.id,
    question: question.text,
    questionType: question.question_type,
    options: question.options,
    allowFreeform: question.allow_freeform,
    timeoutSeconds: question.timeout_seconds ?? null,
    contextDisplay: question.context_display ?? null,
    reviewTarget: question.review_target ?? null,
  };
  return { question: asked, resolution: null };
}

export function HumanQA({
  stage,
  pairs,
  runId: runIdProp,
}: {
  stage: Stage;
  /** The stage's questions and their answers (`parsePetriInterviewPairs`). */
  pairs: HumanInterviewPair[];
  /** Defaults to the run in the route. */
  runId?: string;
}) {
  const params = useParams();
  const runId = runIdProp ?? params.id;
  const awaiting = stage.status === StageState.AWAITING_INPUT;
  const stageActive = ACTIVE_STAGE_STATES.has(stage.status) || awaiting;
  const unresolved = pairs.filter((p) => p.resolution == null).length;
  // The same query (and cache entry) the dock reads, so an answer given here
  // clears the dock and an answer given there clears this.
  const questionsQuery = useRunQuestions(runId, unresolved > 0 || awaiting);
  const askedHere = new Set(pairs.map((pair) => pair.question.questionId));
  const live = (questionsQuery.data ?? []).filter(
    (question) => askedHere.has(question.id) || questionBelongsToStage(question, stage),
  );
  const liveById = new Map(live.map((question) => [question.id, question]));
  const shown = [
    ...pairs,
    ...live.filter((question) => !askedHere.has(question.id)).map(pairFromApiQuestion),
  ];
  const pendingCount = shown.filter((p) => p.resolution == null).length;

  return (
    <div className="space-y-6 pl-3 pr-4 sm:pr-6 lg:pr-8">
      <StageMetaBar stage={stage}>
        <span className="inline-flex items-center gap-1 text-xs text-fg-muted">
          <span className="font-mono tabular-nums">{shown.length}</span>
          {shown.length === 1 ? "question" : "questions"}
          {pendingCount > 0 && (
            <span className="ml-2 inline-flex items-center rounded-full bg-amber/15 px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wider text-amber">
              {pendingCount} pending
            </span>
          )}
        </span>
      </StageMetaBar>

      {shown.length === 0 ? (
        <p className="text-sm text-fg-muted">
          {stageActive ? "Waiting for the first question…" : "No questions were asked."}
        </p>
      ) : (
        <ol className="space-y-6">
          {shown.map((pair) => (
            <li key={pair.question.questionId}>
              <QuestionBlock
                pair={pair}
                stageActive={stageActive}
                runId={runId}
                liveQuestion={liveById.get(pair.question.questionId)}
              />
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}
