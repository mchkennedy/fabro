import { useEffect } from "react";
import { useSWRConfig, type Key } from "swr";

import { subscribeToCrossTabSse, type CrossTabSseCoordinator } from "./cross-tab-sse";
import { isStreamItemPayload } from "./petri-stream";
import { queryKeys } from "./query-keys";
import { releaseCacheMatcher } from "./releases";
import { queryKeysForStreamItem } from "./run-events";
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

interface ReleaseEventOptions extends Partial<InvalidationTiming> {
  coordinator?: CrossTabSseCoordinator;
}

const subscriptions = new Map<string, SharedEventSubscription>();

/**
 * A release has no events of its own: its status is worked out from its run.
 * So whatever changes the run's summary (its status, its stage, its question)
 * refreshes the project's releases and the run's pending questions.
 */
export function subscribeToReleaseEvents(
  projectId: string,
  runIds: readonly string[],
  mutate: MutateFn,
  eventSourceFactory: (url: string) => EventSourceLike = createBrowserEventSource,
  { coordinator, debounceMs = 500, maxWaitMs = 2_000 }: ReleaseEventOptions = {},
): () => void {
  const watched = new Set(runIds);
  const releases = releaseCacheMatcher(projectId);
  const questions = (runId: string) => queryKeys.runs.questions(runId, 25, 0);
  const subscriptionKey = `releases:${projectId}:${runIds.join(",")}`;

  function resolveInvalidation(payload: EventPayload): EventInvalidation {
    if (!isStreamItemPayload(payload) || !watched.has(payload.run_id)) return { keys: [] };
    const { keys } = queryKeysForStreamItem(payload.run_id, payload);
    if (!keys.some(isRunDetailKey)) return { keys: [] };
    return { keys: [releases, questions(payload.run_id)] };
  }

  return subscribeToCrossTabSse<EventPayload>({
    coordinator,
    subscriptionKey,
    mutate,
    debounceMs,
    maxWaitMs,
    resyncKeys: () => [releases, ...runIds.map(questions)],
    resolveInvalidation,
    fallbackSubscribe: () =>
      subscribeToSharedEventSource<EventPayload>({
        subscriptions,
        subscriptionKey,
        url: queryKeys.system.attachUrl(),
        mutate,
        eventSourceFactory,
        debounceMs,
        maxWaitMs,
        resolveInvalidation,
      }),
  });
}

function isRunDetailKey(key: Key): boolean {
  return Array.isArray(key) && key[0] === "runs" && key[1] === "detail";
}

/**
 * Synchronizes React/SWR with the shared run event stream, for the runs that
 * cut a project's releases. A change of project or runs resubscribes, the
 * subscription is closed on unmount, and no run means no subscription.
 */
export function useReleaseEvents(projectId: string, runIds: readonly string[]) {
  const { mutate } = useSWRConfig();
  const joined = runIds.join(",");

  useEffect(() => {
    if (!joined) return;
    return subscribeToReleaseEvents(projectId, joined.split(","), mutate as MutateFn);
  }, [joined, mutate, projectId]);
}
