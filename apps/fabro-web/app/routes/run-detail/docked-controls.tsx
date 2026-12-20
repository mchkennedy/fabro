import {
  useCallback,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";
import { SparklesIcon } from "@heroicons/react/20/solid";

import { useResizeObserver } from "../../hooks/effects";

import { questionBelongsToStage } from "../../components/interview-answer-model";
import AskFabroSidebar, {
  SIDEBAR_WIDTH,
} from "../../components/chats/ask-fabro-sidebar";
import { InterviewDock } from "../../components/interview-dock";
import { SteerBar, type SteerBarHandle } from "../../components/steer-bar";
import {
  SECONDARY_BUTTON_CLASS,
  Tooltip,
} from "../../components/ui";
import { classNames } from "../../lib/class-names";
import {
  AskFabroUnavailableReasonEnum,
  type ApiQuestion,
  type AskFabro,
} from "@qltysh/fabro-api-client";

const ASK_FABRO_UNAVAILABLE_TOOLTIPS: Record<
  AskFabroUnavailableReasonEnum,
  string
> = {
  [AskFabroUnavailableReasonEnum.NO_SANDBOX]:        "Run sandbox isn't ready",
  [AskFabroUnavailableReasonEnum.SANDBOX_NOT_READY]: "Run sandbox isn't ready",
  [AskFabroUnavailableReasonEnum.LLM_UNCONFIGURED]:  "No LLM configured",
};

interface AskFabroShellRenderProps {
  askTrigger: ReactNode;
  sidebarWidth: number;
  isResizing: boolean;
}

export function RunDetailAskFabroShell({
  runId,
  askFabro,
  children,
}: {
  runId: string;
  askFabro: AskFabro | null;
  children: (props: AskFabroShellRenderProps) => ReactNode;
}) {
  const askAvailable = askFabro?.available ?? false;
  const askDefaultModel = askFabro?.default_model ?? null;
  const askBackend = askFabro?.backend ?? null;
  const [askOpen, setAskOpen] = useState(false);
  const [askWidth, setAskWidth] = useState(SIDEBAR_WIDTH);
  const [resizeActive, setResizeActive] = useState(false);
  const sidebarWidth = askAvailable && askOpen ? askWidth : 0;
  const isResizing = askAvailable && resizeActive;
  const shellLayoutStyle = `:root {
  --fabro-ask-sidebar-width: ${sidebarWidth}px;
  --fabro-ask-sidebar-transition: ${
    isResizing ? "none" : "padding 300ms cubic-bezier(0.16, 1, 0.3, 1)"
  };
}`;

  return (
    <>
      <style>{shellLayoutStyle}</style>
      {children({
        askTrigger: (
          <AskFabroTriggerButton
            askFabro={askFabro}
            askOpen={askOpen}
            onToggle={() => setAskOpen((open) => !open)}
          />
        ),
        sidebarWidth,
        isResizing,
      })}

      {askAvailable && (
        <div className="fixed top-16 right-0 bottom-0 z-40">
          <AskFabroSidebar
            isOpen={askOpen}
            onClose={() => setAskOpen(false)}
            runId={runId}
            defaultModel={askDefaultModel}
            backend={askBackend}
            width={askWidth}
            onWidthChange={setAskWidth}
            onResizeActiveChange={setResizeActive}
          />
        </div>
      )}
    </>
  );
}

function AskFabroTriggerButton({
  askFabro,
  askOpen,
  onToggle,
}: {
  askFabro: AskFabro | null;
  askOpen: boolean;
  onToggle: () => void;
}) {
  const available = askFabro?.available ?? false;
  const disabled = !available;
  const unavailableReason = askFabro?.unavailable_reason ?? null;
  const button = (
    <button
      type="button"
      onClick={onToggle}
      disabled={disabled}
      aria-expanded={askOpen}
      className={classNames(
        SECONDARY_BUTTON_CLASS,
        "disabled:cursor-not-allowed disabled:opacity-60",
      )}
    >
      <SparklesIcon className="size-4 text-teal-300" aria-hidden="true" />
      Ask Fabro
    </button>
  );
  if (!available && unavailableReason) {
    const tooltip = ASK_FABRO_UNAVAILABLE_TOOLTIPS[unavailableReason] ?? "Ask Fabro is unavailable";
    return <Tooltip label={tooltip}>{button}</Tooltip>;
  }
  return button;
}

/** The stage open in the route, as the run's stage list describes it. */
export interface OpenStage {
  id: string;
  nodeId?: string | null;
  handler: string;
}

/**
 * Whether the dock steps aside for the open gate stage: only when that stage
 * is a human gate — whose Q&A answers its questions in place — and every
 * pending question is its own. A question waiting anywhere else keeps the
 * dock up, so the operator can still cycle to it.
 */
export function interviewDockSuppressed(
  pendingQuestions: readonly Pick<ApiQuestion, "stage">[],
  openStage: OpenStage | null,
): boolean {
  if (!openStage || openStage.handler !== "human") return false;
  if (pendingQuestions.length === 0) return false;
  return pendingQuestions.every((question) =>
    questionBelongsToStage(question, openStage),
  );
}

/**
 * Which dock the run page shows, as the identity its height is measured
 * under: the interview while questions wait (unless the open gate answers
 * them all in place), else the steering bar where the route has one. `null`
 * shows no dock and reserves no room for one.
 */
export function resolveDockIdentity({
  runId,
  hasPendingQuestions,
  dockSuppressed,
  hideSteerBar,
}: {
  runId: string;
  hasPendingQuestions: boolean;
  dockSuppressed: boolean;
  hideSteerBar: boolean;
}): string | null {
  if (hasPendingQuestions) return dockSuppressed ? null : `${runId}:interview`;
  return hideSteerBar ? null : `${runId}:steer`;
}

export function RunDetailDockedControls({
  runId,
  dockIdentity,
  hasPendingQuestions,
  pendingQuestions,
  sidebarWidth,
  isResizing,
  steerBarRef,
  waitingForSteer,
  onHeightChange,
}: {
  runId: string;
  dockIdentity: string | null;
  hasPendingQuestions: boolean;
  pendingQuestions: ApiQuestion[];
  sidebarWidth: number;
  isResizing: boolean;
  steerBarRef: RefObject<SteerBarHandle | null>;
  waitingForSteer: boolean;
  /**
   * Reports the dock's rendered height so the page can reserve exactly that
   * much room beneath the scrolling content.
   */
  onHeightChange: (identity: string, height: number | null) => void;
}) {
  const dockRef = useRef<HTMLDivElement | null>(null);
  const reportedHeightRef = useRef<number | null>(null);
  const visible = dockIdentity !== null;
  const reportHeight = useCallback(
    (height: number | null) => {
      if (dockIdentity === null || reportedHeightRef.current === height) return;
      reportedHeightRef.current = height;
      onHeightChange(dockIdentity, height);
    },
    [dockIdentity, onHeightChange],
  );
  const setDockRef = useCallback(
    (node: HTMLDivElement | null) => {
      dockRef.current = node;
      if (node === null) reportHeight(null);
    },
    [reportHeight],
  );

  useResizeObserver(
    dockRef,
    (entries) => {
      const entry = entries[0];
      if (!entry) return;
      const borderBoxSize = Array.isArray(entry.borderBoxSize)
        ? entry.borderBoxSize[0]
        : (entry.borderBoxSize as unknown as ResizeObserverSize);
      reportHeight(
        borderBoxSize?.blockSize ?? dockRef.current?.offsetHeight ?? null,
      );
    },
    visible,
  );

  if (!visible) return null;

  return (
    <div
      ref={setDockRef}
      className={classNames(
        "fixed bottom-0 left-0 z-30 border-t border-line bg-page",
        !isResizing &&
          "transition-[right] duration-300 ease-[cubic-bezier(0.16,1,0.3,1)]",
      )}
      style={{ right: sidebarWidth }}
    >
      {hasPendingQuestions ? (
        <InterviewDock runId={runId} questions={pendingQuestions} />
      ) : (
        <SteerBar
          ref={steerBarRef}
          runId={runId}
          waitingForSteer={waitingForSteer}
        />
      )}
    </div>
  );
}
