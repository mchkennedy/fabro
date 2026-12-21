import { useEffect } from "react";
import type { Run, RunStreamItem } from "@qltysh/fabro-api-client";
import { unstable_serialize, useSWRConfig, type Key } from "swr";

import {
  subscribeToCrossTabSse,
  type CrossTabSseCoordinator,
} from "./cross-tab-sse";
import {
  isStreamItemPayload,
  isTerminalLifecycleItem,
  petriEventName,
  petriParsed,
  petriStageLabel,
  platformRecordKind,
} from "./petri-stream";
import { queryKeys } from "./query-keys";
import { isTerminalRunStatus } from "./run-actions";
import { isRewindItem, observeRunStreamItem } from "./run-stream";
import { getObject, getString } from "./unknown";
import {
  createBrowserEventSource,
  subscribeToSharedEventSource,
  type EventInvalidation,
  type EventPayload,
  type EventSourceLike,
  type InvalidationTiming,
  type MutateFn,
  type SharedEventSubscription,
} from "./sse";

/**
 * A frame of a run's attach stream as parsed JSON: a `RunStreamItem`, its
 * fields optional until `isStreamItemPayload` has checked the shape.
 */
export interface RunEventPayload extends EventPayload {
  run_id?: string;
  stream_seq?: number;
  kind?: string;
  id?: string;
  recorded_at?: number;
  item?: unknown;
}

interface RunEventOptions extends Partial<InvalidationTiming> {
  coordinator?: CrossTabSseCoordinator;
  /** Whether the run is already known to be over, as the caller last read it. */
  isTerminal?: () => boolean;
  /** Called with every well-formed stream item of the run, before invalidation. */
  onItem?: (item: RunStreamItem) => void;
}

const subscriptions = new Map<string, SharedEventSubscription>();

/**
 * The SWR keys a run stream item invalidates. Petri's events are
 * named `<subject>.<verb>`; a platform record by its `kind`. The stage
 * keys use the subject's `node@visit` label, which is the stage id the
 * projection keys stages by.
 *
 * A progress chunk (an agent's text, a tool update, a usage report) arrives
 * many times a second. It refreshes the stream, which is read incrementally,
 * at the usual pace; the views that are refetched whole are `coalescedKeys`.
 */
export function queryKeysForStreamItem(
  runId: string,
  item: RunStreamItem,
): { keys: Key[]; coalescedKeys?: Key[]; immediate: boolean } {
  const stageId = petriStageLabel(item);
  const stageKeys: Key[] = stageId
    ? [queryKeys.runs.stageEvents(runId, stageId), queryKeys.runs.stageContextWindow(runId, stageId)]
    : [];
  const stream = queryKeys.runs.stream(runId);

  // A rewind replaces the history every view was read from.
  if (isRewindItem(item)) return { keys: resyncKeysForRun(runId), immediate: false };

  if (item.kind === "platform") {
    const kind = platformRecordKind(item);
    if (isTerminalLifecycleItem(item)) {
      return { keys: terminalKeys(runId, stream), immediate: true };
    }
    switch (kind) {
      case "checkpoint":
        return {
          keys: [
            ...queryKeys.runs.filesAllScopes(runId),
            queryKeys.runs.commits(runId),
            queryKeys.runs.state(runId),
            stream,
          ],
          immediate: false,
        };
      case "interview.answered":
        return {
          keys: [queryKeys.runs.questions(runId, 25, 0), queryKeys.runs.detail(runId), stream],
          immediate: false,
        };
      default:
        return { keys: [queryKeys.runs.detail(runId), queryKeys.runs.state(runId), stream], immediate: false };
    }
  }

  const name = petriEventName(item);
  switch (name) {
    case "run.finished":
      return { keys: terminalKeys(runId, stream), immediate: false };
    case "run.started":
    case "run.paused":
    case "run.unpaused":
    case "invocation.finished":
    case "invocation.cancel.requested":
    case "run.stalled":
      return { keys: [queryKeys.runs.detail(runId), queryKeys.runs.state(runId), stream], immediate: false };
    case "visit.started":
    case "visit.completed":
    case "retry.scheduled":
    case "wait.state.changed":
    case "admission.decided":
      return {
        keys: [
          queryKeys.runs.stages(runId),
          queryKeys.runs.state(runId),
          queryKeys.runs.detail(runId),
          stream,
          queryKeys.runs.graph(runId, "LR"),
          queryKeys.runs.graph(runId, "TB"),
          ...stageKeys,
        ],
        immediate: false,
      };
    case "step.progress.recorded": {
      const parsed = getString(petriParsed(item), "kind");
      if (parsed === "question" || parsed === "question_expired") {
        return {
          keys: [
            queryKeys.runs.questions(runId, 25, 0),
            queryKeys.runs.detail(runId),
            queryKeys.runs.state(runId),
            stream,
            ...stageKeys,
          ],
          immediate: false,
        };
      }
      return {
        keys: stageId ? [stream, queryKeys.runs.stageEvents(runId, stageId)] : [stream],
        coalescedKeys: [
          queryKeys.runs.state(runId),
          queryKeys.runs.usage(runId),
          ...(stageId ? [queryKeys.runs.stageContextWindow(runId, stageId)] : []),
        ],
        immediate: false,
      };
    }
    case "control.requested":
      return {
        keys: [
          queryKeys.runs.questions(runId, 25, 0),
          queryKeys.runs.detail(runId),
          queryKeys.runs.state(runId),
          stream,
          ...stageKeys,
        ],
        immediate: false,
      };
    case "step.finished":
      return {
        keys: [
          queryKeys.runs.state(runId),
          queryKeys.runs.usage(runId),
          queryKeys.runs.stages(runId),
          queryKeys.runs.detail(runId),
          stream,
          ...stageKeys,
        ],
        immediate: false,
      };
    case "fork.started":
    case "branch.completed":
    case "fork.completed":
    case "node.expanded":
      return {
        keys: [
          queryKeys.runs.stages(runId),
          queryKeys.runs.state(runId),
          stream,
          queryKeys.runs.graph(runId, "LR"),
          queryKeys.runs.graph(runId, "TB"),
        ],
        immediate: false,
      };
    case "routing.resolved":
    case "route.applied":
      return { keys: [stream, ...stageKeys], immediate: false };
    default:
      return { keys: [stream], immediate: false };
  }
}

function terminalKeys(runId: string, stream: Key): Key[] {
  return [
    queryKeys.runs.detail(runId),
    queryKeys.runs.state(runId),
    ...queryKeys.runs.filesAllScopes(runId),
    queryKeys.runs.commits(runId),
    queryKeys.runs.usage(runId),
    queryKeys.runs.stages(runId),
    stream,
    queryKeys.runs.graph(runId, "LR"),
    queryKeys.runs.graph(runId, "TB"),
  ];
}

/**
 * Whether a run is over, as its live items tell it. One per run, shared by
 * every subscription to it: the coordinator resolves an item through the
 * latest subscriber only, and the fallback source through all of them.
 */
interface RunLiveness {
  refcount: number;
  /** What the last lifecycle item said; undefined defers to `readers`. */
  terminal: boolean | undefined;
  /** Whether every view was refreshed since the run ended. */
  settled: boolean;
  readers: Set<() => boolean>;
}

const liveness = new Map<string, RunLiveness>();

function retainLiveness(runId: string, isTerminal?: () => boolean): () => void {
  const run = liveness.get(runId) ?? {
    refcount: 0,
    terminal: undefined,
    settled: false,
    readers: new Set(),
  };
  liveness.set(runId, run);
  run.refcount += 1;
  if (isTerminal) run.readers.add(isTerminal);

  let active = true;
  return () => {
    if (!active) return;
    active = false;
    run.refcount -= 1;
    if (isTerminal) run.readers.delete(isTerminal);
    if (run.refcount <= 0) liveness.delete(runId);
  };
}

function isRunTerminal(run: RunLiveness | undefined): run is RunLiveness {
  if (!run) return false;
  return run.terminal ?? [...run.readers].some((isTerminal) => isTerminal());
}

/**
 * Whether the item ends the run (true) or puts it back to work (false);
 * undefined for an item that does neither. A resume's `start_requested`
 * carries no status, and a cancel or pause request changes none.
 */
function terminalAfter(item: RunStreamItem): boolean | undefined {
  if (isRewindItem(item)) return false;
  if (platformRecordKind(item) !== "run.lifecycle") return undefined;
  if (isTerminalLifecycleItem(item)) return true;
  const record = getObject(item.item, "record");
  const status = getString(getObject(record, "status"), "kind");
  if (status) return isTerminalRunStatus(status);
  return getString(record, "transition") === "start_requested" ? false : undefined;
}

export function subscribeToRunEvents(
  runId: string,
  mutate: MutateFn,
  eventSourceFactory: (url: string) => EventSourceLike = createBrowserEventSource,
  {
    debounceMs = 300,
    // Keep live queries updating even when progress never pauses.
    maxWaitMs = 1_000,
    coalesceMs,
    coordinator,
    isTerminal,
    onItem,
  }: RunEventOptions = {},
): () => void {
  const releaseLiveness = retainLiveness(runId, isTerminal);
  const unsubscribe = subscribeToCrossTabSse<RunEventPayload>({
    coordinator,
    subscriptionKey: `run:${runId}`,
    mutate,
    debounceMs,
    maxWaitMs,
    coalesceMs,
    resyncKeys: () => resyncInvalidation(runId),
    resolveInvalidation: (payload) => {
      if (payload.run_id !== runId) return { keys: [] };
      return runInvalidation(runId, payload, onItem);
    },
    fallbackSubscribe: () =>
      subscribeToSharedEventSource<RunEventPayload>({
        subscriptions,
        subscriptionKey: runId,
        url: queryKeys.runs.attachUrl(runId),
        mutate,
        eventSourceFactory,
        debounceMs,
        maxWaitMs,
        coalesceMs,
        resolveInvalidation: (payload) => {
          const result = runInvalidation(runId, payload, onItem);
          return { ...result, close: result.immediate };
        },
      }),
  });
  return () => {
    unsubscribe();
    releaseLiveness();
  };
}

/**
 * What a frame of the run's stream invalidates. A frame that is not a stream
 * item (a malformed frame) invalidates nothing.
 *
 * Once a run is over, the engine's stragglers invalidate nothing either: the
 * terminal lifecycle item refreshed every view. Platform records still do,
 * because they are how an ended run changes (its archive state, title and
 * pull request), and so does the engine's own finish, which a caller that
 * polls the status can learn of before the item arrives.
 */
function runInvalidation(
  runId: string,
  payload: RunEventPayload,
  onItem: RunEventOptions["onItem"],
): EventInvalidation {
  if (!isStreamItemPayload(payload)) return { keys: [], immediate: false };
  onItem?.(payload);
  observeRunStreamItem(runId, payload);

  const run = liveness.get(runId);
  const terminal = terminalAfter(payload);
  if (run && terminal !== undefined) {
    run.terminal = terminal;
    run.settled = terminal;
  }

  const name = petriEventName(payload);
  if (
    name !== undefined &&
    name !== "run.finished" &&
    !isRewindItem(payload) &&
    isRunTerminal(run)
  ) {
    return { keys: [], immediate: false };
  }
  return queryKeysForStreamItem(runId, payload);
}

/**
 * The keys to refresh when items may have been missed. A run that is over and
 * was refreshed since can only have gained platform records, so its stages,
 * files, usage and graphs are left alone.
 */
function resyncInvalidation(runId: string): Key[] {
  const run = liveness.get(runId);
  if (!isRunTerminal(run)) return resyncKeysForRun(runId);
  // A missed item may have put the run back to work: from here on, trust the
  // status this resync refetches over the last item seen.
  if (run.readers.size > 0) run.terminal = undefined;
  if (run.settled) {
    return [queryKeys.runs.detail(runId), queryKeys.runs.state(runId), queryKeys.runs.stream(runId)];
  }
  run.settled = true;
  return resyncKeysForRun(runId);
}

function resyncKeysForRun(runId: string) {
  return [
    queryKeys.runs.detail(runId),
    queryKeys.runs.state(runId),
    ...queryKeys.runs.filesAllScopes(runId),
    queryKeys.runs.commits(runId),
    queryKeys.runs.usage(runId),
    queryKeys.runs.stages(runId),
    queryKeys.runs.stream(runId),
    queryKeys.runs.graph(runId, "LR"),
    queryKeys.runs.graph(runId, "TB"),
    queryKeys.runs.questions(runId, 25, 0),
  ];
}

/**
 * Synchronizes React/SWR with a run-scoped SSE stream. Changing `runId`
 * resubscribes, and the active subscription is closed on unmount.
 */
export function useRunEvents(runId: string | undefined) {
  const { cache, mutate } = useSWRConfig();

  useEffect(() => {
    if (!runId) return;
    const detailKey = unstable_serialize(queryKeys.runs.detail(runId));
    return subscribeToRunEvents(runId, mutate as MutateFn, undefined, {
      isTerminal: () => {
        const run = cache.get(detailKey)?.data as Run | null | undefined;
        return isTerminalRunStatus(run?.lifecycle.status.kind);
      },
    });
  }, [cache, mutate, runId]);
}
