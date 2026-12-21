import type { Key, MutatorCallback } from "swr";

export type KeyMatcher = (key: Key) => boolean;
export type KeyOrMatcher = Key | KeyMatcher;
export type MutateFn = (key: KeyOrMatcher) => ReturnType<MutatorCallback>;

/** A parsed SSE frame: a run stream item, read through `isStreamItemPayload`. */
export interface EventPayload {
  [key: string]: unknown;
}

export interface EventSourceLike {
  onmessage: ((event: { data: string }) => void) | null;
  close(): void;
}

export interface EventInvalidation {
  keys: KeyOrMatcher[];
  /**
   * Keys that are costly to refetch and change with every progress chunk.
   * They flush at most once per coalesce window, not with `keys`.
   */
  coalescedKeys?: KeyOrMatcher[];
  close?: boolean;
  immediate?: boolean;
}

type EventResolver = (payload: EventPayload) => EventInvalidation;

export interface SharedEventSubscription {
  source: EventSourceLike;
  refcount: number;
  mutators: Map<MutateFn, number>;
  resolvers: Map<symbol, EventResolver>;
  queue: InvalidationQueue;
}

/** How often `coalescedKeys` flush while events keep arriving. */
export const DEFAULT_COALESCE_MS = 2_000;

export interface InvalidationTiming {
  debounceMs: number;
  /** Flush pending keys within this interval, even while events keep arriving. */
  maxWaitMs?: number;
  /** The window `coalescedKeys` collect in, from the first one queued. */
  coalesceMs?: number;
}

/**
 * Collects the keys a subscription's events invalidate and delivers each one
 * once per flush. `keys` flush after a quiet `debounceMs` (at most `maxWaitMs`
 * after the first); `coalescedKeys` wait out their own, longer window.
 */
export class InvalidationQueue {
  private readonly pending = new Map<string, KeyOrMatcher>();
  private readonly coalesced = new Map<string, KeyOrMatcher>();
  private debounceTimer: ReturnType<typeof setTimeout> | null = null;
  private maxWaitTimer: ReturnType<typeof setTimeout> | null = null;
  private coalesceTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly deliver: (keys: KeyOrMatcher[]) => void) {}

  add(
    { keys, coalescedKeys = [], immediate = false }: EventInvalidation,
    { debounceMs, maxWaitMs, coalesceMs = DEFAULT_COALESCE_MS }: InvalidationTiming,
  ) {
    for (const key of keys) {
      const id = sseKeyDedupeId(key);
      this.pending.set(id, key);
      // The sooner flush covers it.
      this.coalesced.delete(id);
    }
    for (const key of coalescedKeys) {
      const id = sseKeyDedupeId(key);
      if (!this.pending.has(id)) this.coalesced.set(id, key);
    }

    if (immediate) {
      this.flush();
      return;
    }
    if (this.coalesced.size > 0) {
      this.coalesceTimer ??= setTimeout(() => this.flushCoalesced(), coalesceMs);
    }
    if (keys.length === 0) return;
    if (debounceMs <= 0) {
      this.flushPending();
      return;
    }
    if (maxWaitMs !== undefined) {
      this.maxWaitTimer ??= setTimeout(() => this.flushPending(), maxWaitMs);
    }
    if (this.debounceTimer !== null) clearTimeout(this.debounceTimer);
    this.debounceTimer = setTimeout(() => this.flushPending(), debounceMs);
  }

  /** Deliver everything now, coalesced keys included. */
  flush() {
    this.flushPending();
    this.flushCoalesced();
  }

  /** Drop everything undelivered. */
  clear() {
    this.takePending();
    this.takeCoalesced();
  }

  private flushPending() {
    const keys = this.takePending();
    if (keys.length > 0) this.deliver(keys);
  }

  private flushCoalesced() {
    const keys = this.takeCoalesced();
    if (keys.length > 0) this.deliver(keys);
  }

  private takePending(): KeyOrMatcher[] {
    if (this.debounceTimer !== null) clearTimeout(this.debounceTimer);
    if (this.maxWaitTimer !== null) clearTimeout(this.maxWaitTimer);
    this.debounceTimer = null;
    this.maxWaitTimer = null;
    const keys = [...this.pending.values()];
    this.pending.clear();
    return keys;
  }

  private takeCoalesced(): KeyOrMatcher[] {
    if (this.coalesceTimer !== null) clearTimeout(this.coalesceTimer);
    this.coalesceTimer = null;
    const keys = [...this.coalesced.values()];
    this.coalesced.clear();
    return keys;
  }
}

/** Deliver keys to every mutator subscribed, each once however often it subscribed. */
export function deliverTo(mutators: ReadonlyMap<MutateFn, number>) {
  return (keys: KeyOrMatcher[]) => {
    for (const mutator of mutators.keys()) {
      for (const key of keys) {
        void mutator(key);
      }
    }
  };
}

export function sseKeyDedupeId(key: KeyOrMatcher): string {
  return typeof key === "function" ? `fn:${key.toString()}` : stringifyKeyValue(key);
}

export function createBrowserEventSource(url: string): EventSourceLike {
  return new EventSource(url);
}

export function subscribeToSharedEventSource<TPayload extends EventPayload>({
  subscriptions,
  subscriptionKey,
  url,
  mutate,
  resolveInvalidation,
  eventSourceFactory = createBrowserEventSource,
  debounceMs = 300,
  maxWaitMs,
  coalesceMs,
}: {
  subscriptions: Map<string, SharedEventSubscription>;
  subscriptionKey: string;
  url: string;
  mutate: MutateFn;
  resolveInvalidation: (payload: TPayload) => EventInvalidation;
  eventSourceFactory?: (url: string) => EventSourceLike;
} & Partial<InvalidationTiming>): () => void {
  let subscription = subscriptions.get(subscriptionKey);
  if (!subscription) {
    const source = eventSourceFactory(url);
    const mutators = new Map<MutateFn, number>();
    subscription = {
      source,
      refcount: 0,
      mutators,
      resolvers: new Map(),
      queue: new InvalidationQueue(deliverTo(mutators)),
    };
    subscriptions.set(subscriptionKey, subscription);

    source.onmessage = (message) => {
      const current = subscriptions.get(subscriptionKey);
      if (!current) return;

      let payload: TPayload;
      try {
        payload = JSON.parse(message.data) as TPayload;
      } catch {
        return;
      }

      const keys: KeyOrMatcher[] = [];
      const coalescedKeys: KeyOrMatcher[] = [];
      let close = false;
      let immediate = false;
      for (const resolver of current.resolvers.values()) {
        const invalidation = resolver(payload);
        keys.push(...invalidation.keys);
        coalescedKeys.push(...(invalidation.coalescedKeys ?? []));
        close ||= Boolean(invalidation.close);
        immediate ||= Boolean(invalidation.immediate);
      }

      current.queue.add(
        { keys, coalescedKeys, immediate },
        { debounceMs, maxWaitMs, coalesceMs },
      );

      if (close) {
        closeSharedEventSource(subscriptions, subscriptionKey, { flushPending: true });
      }
    };
  }

  const resolverId = Symbol(subscriptionKey);
  subscription.resolvers.set(
    resolverId,
    resolveInvalidation as EventResolver,
  );
  subscription.refcount += 1;
  subscription.mutators.set(mutate, (subscription.mutators.get(mutate) ?? 0) + 1);

  return () => {
    const current = subscriptions.get(subscriptionKey);
    if (!current) return;

    current.resolvers.delete(resolverId);

    const mutateCount = current.mutators.get(mutate) ?? 0;
    if (mutateCount <= 1) {
      current.mutators.delete(mutate);
    } else {
      current.mutators.set(mutate, mutateCount - 1);
    }

    current.refcount -= 1;
    if (current.refcount <= 0) {
      closeSharedEventSource(subscriptions, subscriptionKey);
    }
  };
}

function closeSharedEventSource(
  subscriptions: Map<string, SharedEventSubscription>,
  subscriptionKey: string,
  { flushPending = false }: { flushPending?: boolean } = {},
) {
  const subscription = subscriptions.get(subscriptionKey);
  if (!subscription) return;

  if (flushPending) subscription.queue.flush();
  subscription.queue.clear();
  subscription.source.close();
  subscriptions.delete(subscriptionKey);
}

function stringifyKeyValue(value: unknown): string {
  if (Array.isArray(value)) {
    return `[${value.map((item) => stringifyKeyValue(item)).join(",")}]`;
  }
  if (value && typeof value === "object") {
    const record = value as Record<string, unknown>;
    return `{${Object.keys(record)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${stringifyKeyValue(record[key])}`)
      .join(",")}}`;
  }
  return JSON.stringify(value) ?? String(value);
}
