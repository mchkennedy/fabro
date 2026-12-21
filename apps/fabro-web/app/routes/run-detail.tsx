import {
  useCallback,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import {
  useLocation,
  useMatches,
  useNavigate,
} from "react-router";
import { AgentSessionActivity } from "@qltysh/fabro-api-client";

import { type SteerBarHandle } from "../components/steer-bar";
import { RetryRunDialog } from "../components/retry-run-dialog";
import { ErrorState } from "../components/state";
import { useToast } from "../components/toast";
import {
  ConfirmDialog,
} from "../components/ui";
import { mutateRunListCaches } from "../lib/board-cache";
import { ApiError } from "../lib/api-client";
import { useDemoMode } from "../lib/demo-mode";
import { useTickingNow } from "../lib/time";
import { useSWRConfig } from "swr";
import {
  useArchiveRun,
  useApproveRun,
  useCancelRun,
  useDenyRun,
  useInterruptRun,
  usePreviewRun,
  useUnarchiveRun,
  type LifecycleMutationResult,
} from "../lib/mutations";
import { useRunEvents } from "../lib/run-events";
import { useRunToasts } from "../hooks/use-run-toasts";
import {
  useProviders,
  useRun,
  useRunQuestions,
  useRunStages,
  useRunState,
  useRunStream,
} from "../lib/queries";
import { stageIdFromPathname } from "../lib/stage-routes";
import { providerNamesById } from "../lib/model-offerings";
import {
  canApprove,
  deleteErrorMessage,
  deleteRun,
  isCancellationPending,
  type LifecycleAction,
} from "../lib/run-actions";
import {
  type ActionGroups,
  focusSteerAfterMenuClose,
} from "./run-detail/actions";
import {
  interviewDockSuppressed,
  resolveDockIdentity,
  RunDetailAskFabroShell,
  RunDetailDockedControls,
} from "./run-detail/docked-controls";
import { buildRunFailureView } from "./run-detail/failure";
import { RunFailureBanner } from "./run-detail/failure-banner";
import { RunDetailHeader, runClockIsLive } from "./run-detail/header";
import {
  createLifecycleToastState,
  lifecycleActionVisibility,
  updateLifecycleToastState,
} from "./run-detail/lifecycle-toasts";
import { buildRunDetailRun } from "./run-detail/model";
import {
  buildRunDetailTabs,
  childRouteLayoutFlags,
  RunDetailTabsAndOutlet,
  runHasSandbox,
} from "./run-detail/tabs-shell";

export const handle = { hideHeader: true };

const RUN_TIMING_REFRESH_INTERVAL_MS = 30_000;
const LIVE_CLOCK_INTERVAL_MS = 1_000;

type LifecycleTrigger = () => Promise<LifecycleMutationResult | undefined>;

export interface DockMeasurement {
  identity: string;
  height: number;
}

export function resolveDockClearance(
  dockIdentity: string | null,
  measurement: DockMeasurement | null,
  hasPendingQuestions: boolean,
): string {
  if (dockIdentity === null) return "0px";
  if (measurement?.identity === dockIdentity) {
    return `${measurement.height}px`;
  }
  return hasPendingQuestions ? "18rem" : "5rem";
}

export function meta({ data }: any) {
  const run = data?.run;
  return [{ title: run ? `${run.title} — Fabro` : "Run — Fabro" }];
}

export default function RunDetail({ params }: { params: { id: string } }) {
  const demoMode = useDemoMode();
  const runQuery = useRun(params.id, RUN_TIMING_REFRESH_INTERVAL_MS);
  const runStateQuery = useRunState(params.id);
  const summary = runQuery.data;
  const run = summary ? buildRunDetailRun(summary) : null;
  const statusKind = runQuery.data?.lifecycle.status.kind;
  const isBlocked = statusKind === "blocked";
  // Only a running run takes a steer or an interrupt.
  const isRunning = statusKind === "running";
  const questionsQuery = useRunQuestions(params.id, isBlocked);
  const pendingQuestions = questionsQuery.data ?? [];
  const { pathname } = useLocation();
  // A human gate open in the route answers its own questions in place; the
  // stage list (shared with the stages route) says whether the open stage is
  // one. Only read while the run is blocked on a stage route.
  const openStageId = stageIdFromPathname(pathname) ?? null;
  const stagesQuery = useRunStages(isBlocked && openStageId ? params.id : undefined);
  const openStage = openStageId
    ? stagesQuery.data?.data.find((stage) => stage.id === openStageId)
    : undefined;
  const dockSuppressed = interviewDockSuppressed(
    isBlocked ? pendingQuestions : [],
    openStage
      ? { id: openStage.id, nodeId: openStage.node_id, handler: openStage.handler }
      : null,
  );
  const askFabro = summary?.ask_fabro ?? null;
  const matches = useMatches();
  const basePath = `/runs/${params.id}`;
  const previewMutation = usePreviewRun(params.id);
  const cancelMutation = useCancelRun(params.id);
  const approveMutation = useApproveRun(params.id);
  const denyMutation = useDenyRun(params.id);
  const archiveMutation = useArchiveRun(params.id);
  const unarchiveMutation = useUnarchiveRun(params.id);
  const interruptMutation = useInterruptRun(params.id);
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const [retryDialogOpen, setRetryDialogOpen] = useState(false);
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);
  const [deletePending, setDeletePending] = useState(false);
  const [dockMeasurement, setDockMeasurement] =
    useState<DockMeasurement | null>(null);
  const { push, dismiss } = useToast();
  const lifecycleToastStateRef = useRef(createLifecycleToastState());
  const filesCount = runQuery.data?.diff?.files_changed ?? null;
  const childrenCount = runQuery.data?.children_count ?? null;
  const hasSandbox = runHasSandbox(runStateQuery.data);
  // The coding agent's fold says a round was interrupted and the prompt
  // waits for a steer; the stage's state says the stage is still running,
  // which rules out a stage that ended mid-interrupt and a run recorded
  // before the fold saw its prompts end. A stage `awaiting_input` waits for an
  // answer, not a steer: the interview dock has it, and the run is blocked.
  const waitingForSteer =
    isRunning &&
    Object.values(runStateQuery.data?.stages ?? {}).some(
      (stage) =>
        stage.state === "running" &&
        stage.agent?.activity === AgentSessionActivity.WAITING_FOR_STEER,
    );
  const tabs = buildRunDetailTabs({
    hasSandbox,
    filesCount,
    childrenCount,
  });
  const steerBarRef = useRef<SteerBarHandle | null>(null);
  // One clock for the header: every second while the run's duration is live,
  // else only as often as the "last event" age needs.
  const now = useTickingNow(
    summary != null && summary.timestamps.completed_at == null,
    summary != null && runClockIsLive(summary)
      ? LIVE_CLOCK_INTERVAL_MS
      : RUN_TIMING_REFRESH_INTERVAL_MS,
  );
  const { fullHeight, hideSteerBar } = childRouteLayoutFlags(matches);

  useRunEvents(params.id);
  useRunToasts(params.id);
  // Provider names only matter to a failed run's banner.
  const providersQuery = useProviders({ enabled: statusKind === "failed" || statusKind === "dead" });
  const providerNames = useMemo(
    () => providerNamesById(providersQuery.data?.data ?? []),
    [providersQuery.data],
  );
  // The stream only matters to a failed run's banner: it carries the human
  // answer and route behind a rejection.
  const streamQuery = useRunStream(statusKind === "failed" ? params.id : undefined);
  const failure = buildRunFailureView(runStateQuery.data, {
    providerNames,
    lifecycleError: runQuery.data?.lifecycle.error?.message,
    stream: streamQuery.data,
  });

  const handleLifecycleMutationResult = useCallback(
    (
      intent: LifecycleAction,
      result: LifecycleMutationResult | undefined,
    ) => {
      updateLifecycleToastState(
        intent,
        result,
        lifecycleToastStateRef,
        { push, dismiss },
      );
    },
    [dismiss, push],
  );
  const triggerLifecycleAction = useCallback(
    async (intent: LifecycleAction, trigger: LifecycleTrigger) => {
      const result = await trigger();
      handleLifecycleMutationResult(intent, result);
    },
    [handleLifecycleMutationResult],
  );
  const handleDockHeightChange = useCallback(
    (identity: string, height: number | null) => {
      setDockMeasurement((current) => {
        if (height !== null) return { identity, height };
        return current?.identity === identity ? null : current;
      });
    },
    [],
  );

  if (runQuery.isLoading && !run) {
    return <div className="py-12" />;
  }

  if (!run || !summary) {
    return (
      <div className="py-12">
        <ErrorState
          title="Run not found"
          description="The run you're looking for doesn't exist or was deleted."
        />
      </div>
    );
  }

  const visibility = lifecycleActionVisibility(run.lifecycleStatus);
  const previewPending = previewMutation.isMutating;
  const cancelPending = isCancellationPending(summary, cancelMutation.isMutating);
  const approvalActionVisible = canApprove(summary);
  const approvePending = approveMutation.isMutating;
  const denyPending = denyMutation.isMutating;
  const archivePending = archiveMutation.isMutating;
  const unarchivePending = unarchiveMutation.isMutating;
  const handlePreview = async () => {
    const previewWindow = window.open("about:blank", "_blank");
    try {
      const result = await previewMutation.trigger({
        port:            3000,
        expires_in_secs: 3600,
      });
      if (result?.intent === "preview") {
        if (previewWindow) {
          previewWindow.location.href = result.url;
        } else {
          window.open(result.url, "_blank");
        }
      } else {
        previewWindow?.close();
      }
    } catch (error) {
      previewWindow?.close();
      // A stopped sandbox is not started for a preview; the server says so.
      push({
        message: error instanceof ApiError ? error.message : "Could not open the preview.",
        tone: "error",
      });
    }
  };
  const handleConfirmDelete = async () => {
    setDeletePending(true);
    try {
      await deleteRun(params.id);
      mutateRunListCaches(mutate);
      push({ message: "Run deleted." });
      navigate("/runs");
    } catch (error) {
      push({ message: deleteErrorMessage(error), tone: "error" });
    } finally {
      setDeletePending(false);
      setDeleteDialogOpen(false);
    }
  };
  const hasPendingQuestions = isBlocked && pendingQuestions.length > 0;
  const automationId = summary.automation?.id ?? null;
  const automationAction = automationId
    ? {
      key:      "view-automation",
      label:    "View automation",
      onSelect: () => navigate(`/automations/${encodeURIComponent(automationId)}`),
    }
    : {
      key:      "create-automation",
      label:    "Create automation from run",
      onSelect: () => navigate(`/automations/new?from_run=${encodeURIComponent(params.id)}`),
    };
  const actionGroups: ActionGroups = {
    operations: [
      ...(hasSandbox
        ? [{
          key:          "preview",
          label:        "Preview",
          pendingLabel: "Opening…",
          pending:      previewPending,
          onSelect:     () => void handlePreview(),
        }]
        : []),
      automationAction,
      {
        key:          "interrupt",
        label:        "Send interrupt",
        pendingLabel: "Interrupting…",
        pending:      interruptMutation.isMutating,
        disabled:     !isRunning || waitingForSteer,
        onSelect:     () => void interruptMutation.trigger(),
      },
      {
        key:      "steer",
        label:    "Send steering…",
        disabled: !isRunning || hasPendingQuestions,
        onSelect: () => {
          focusSteerAfterMenuClose(() => steerBarRef.current?.focus());
        },
      },
    ],
    lifecycle: [
      ...(visibility.showRetry
        ? [{
          key:      "retry",
          label:    "Retry",
          onSelect: () => setRetryDialogOpen(true),
        }]
        : []),
      ...(visibility.showArchive
        ? [{
          key:          "archive",
          label:        "Archive",
          pendingLabel: "Archiving…",
          pending:      archivePending,
          onSelect:     () => void triggerLifecycleAction("archive", archiveMutation.trigger),
        }]
        : []),
      ...(visibility.showUnarchive
        ? [{
          key:          "unarchive",
          label:        "Unarchive",
          pendingLabel: "Restoring…",
          pending:      unarchivePending,
          onSelect:     () => void triggerLifecycleAction("unarchive", unarchiveMutation.trigger),
        }]
        : []),
    ],
    destructive: [
      ...(approvalActionVisible
        ? [{
          key:          "deny",
          label:        "Deny",
          pendingLabel: "Denying…",
          pending:      denyPending,
          onSelect:     () => void triggerLifecycleAction("deny", denyMutation.trigger),
        }]
        : []),
      ...(visibility.showPrimaryCancel
        ? [{
          key:          "cancel",
          label:        "Cancel",
          pendingLabel: "Cancelling…",
          pending:      cancelPending,
          onSelect:     () => void triggerLifecycleAction("cancel", cancelMutation.trigger),
        }]
        : []),
      ...(visibility.showDelete
        ? [{
          key:          "delete",
          label:        "Delete",
          pendingLabel: "Deleting…",
          pending:      deletePending,
          onSelect:     () => setDeleteDialogOpen(true),
        }]
        : []),
    ],
  };
  // Reserve exactly the dock's rendered height. The constants are only the
  // first frame, before the dock has been measured; a fixed reservation lets
  // a tall question panel cover the content it is asking about.
  const dockIdentity = resolveDockIdentity({
    runId: params.id,
    hasPendingQuestions,
    dockSuppressed,
    hideSteerBar: hideSteerBar || !isRunning,
  });
  const dockClearance = resolveDockClearance(
    dockIdentity,
    dockMeasurement,
    hasPendingQuestions,
  );
  const rootStyle = {
    "--fabro-interview-dock-clearance": dockClearance,
  } as CSSProperties;

  return (
    <RunDetailAskFabroShell runId={params.id} askFabro={askFabro}>
      {({ askTrigger, sidebarWidth, isResizing }) => (
        <div
          className={fullHeight ? "flex h-full min-h-0 flex-col" : undefined}
          style={rootStyle}
        >
          <RunDetailHeader
            runId={params.id}
            run={run}
            summary={summary}
            fullHeight={fullHeight}
            now={now}
            actions={{
              approval: {
                visible: approvalActionVisible,
                pending: approvePending,
                onApprove: () => void triggerLifecycleAction("approve", approveMutation.trigger),
              },
              menu: {
                runId: params.id,
                groups: actionGroups,
                pending: approvePending,
              },
              askTrigger,
            }}
          />

          {failure ? <RunFailureBanner failure={failure} /> : null}

          {retryDialogOpen && (
            <RetryRunDialog
              key={params.id}
              runId={params.id}
              onClose={() => setRetryDialogOpen(false)}
            />
          )}
          <ConfirmDialog
            open={deleteDialogOpen}
            title="Delete this run?"
            description={
              <>
                This permanently removes <span className="font-mono text-fg-2">{run.title}</span> and its
                durable state. This action cannot be undone.
              </>
            }
            confirmLabel="Delete run"
            pendingLabel="Deleting…"
            pending={deletePending}
            onConfirm={() => void handleConfirmDelete()}
            onCancel={() => setDeleteDialogOpen(false)}
          />

          <RunDetailTabsAndOutlet
            tabs={tabs}
            basePath={basePath}
            pathname={pathname}
            fullHeight={fullHeight}
            hideSteerBar={hideSteerBar}
            hasPendingQuestions={hasPendingQuestions}
          />

          <RunDetailDockedControls
            key={dockIdentity ?? "hidden"}
            runId={params.id}
            dockIdentity={dockIdentity}
            hasPendingQuestions={hasPendingQuestions}
            pendingQuestions={pendingQuestions}
            sidebarWidth={sidebarWidth}
            isResizing={isResizing}
            steerBarRef={steerBarRef}
            waitingForSteer={waitingForSteer}
            onHeightChange={handleDockHeightChange}
          />
        </div>
      )}
    </RunDetailAskFabroShell>
  );
}
