import { describe, expect, jest, test } from "bun:test";
import { unstable_serialize, type Key } from "swr";

import { loadPetriFixture } from "./petri-fixtures";
import { streamItemName } from "./petri-stream";
import { queryKeysForStreamItem, subscribeToRunEvents } from "./run-events";
import { makePetriItem, makePlatformItem } from "./test-utils";
import {
  createCrossTabSseCoordinator,
  type BroadcastChannelLike,
} from "./cross-tab-sse";
import { queryKeys } from "./query-keys";
import type { EventSourceLike } from "./sse";

type MessageHandler = ((event: { data: string }) => void) | null;

class FakeEventSource {
  onmessage: MessageHandler = null;
  closed = false;

  emit(payload: unknown) {
    this.onmessage?.({ data: JSON.stringify(payload) });
  }

  emitRaw(data: string) {
    this.onmessage?.({ data });
  }

  close() {
    this.closed = true;
  }
}

class FakeBroadcastChannel implements BroadcastChannelLike {
  onmessage: ((event: { data: unknown }) => void) | null = null;

  postMessage() {}

  close() {}
}

describe("queryKeysForStreamItem", () => {
  const parallel = loadPetriFixture("parallel");
  const gate = loadPetriFixture("gate");
  const runId = "run-petri";
  const named = (name: string, stage?: string) =>
    parallel.stream.find((item) => {
      const body = (item.item as { record?: { body?: { event?: string } } }).record?.body;
      const derived = (item.item as { derived?: { event?: string } }).derived;
      const subject = (item.item as { subject?: { node?: { name?: string } } }).subject;
      return (
        (body?.event ?? derived?.event) === name &&
        (stage === undefined || subject?.node?.name === stage)
      );
    })!;

  test("a stage's visit invalidates the stage list, the state, the stream and its stage keys", () => {
    const { keys, immediate } = queryKeysForStreamItem(runId, named("visit.started", "merge"));
    expect(immediate).toBe(false);
    expect(keys).toEqual([
      queryKeys.runs.stages(runId),
      queryKeys.runs.state(runId),
      queryKeys.runs.detail(runId),
      queryKeys.runs.stream(runId),
      queryKeys.runs.graph(runId, "LR"),
      queryKeys.runs.graph(runId, "TB"),
      queryKeys.runs.stageEvents(runId, "merge@1"),
      queryKeys.runs.stageContextWindow(runId, "merge@1"),
    ]);
  });

  test("a platform notice refreshes the run summary; the terminal lifecycle record is immediate", () => {
    const notice = parallel.stream.find(
      (item) => item.kind === "platform" && (item.item as { record: { kind: string } }).record.kind === "run.notice",
    )!;
    expect(queryKeysForStreamItem(runId, notice)).toEqual({
      keys: [queryKeys.runs.detail(runId), queryKeys.runs.state(runId), queryKeys.runs.stream(runId)],
      immediate: false,
    });
    const terminal = parallel.stream[parallel.stream.length - 1];
    const result = queryKeysForStreamItem(runId, terminal);
    expect(result.immediate).toBe(true);
    expect(result.keys).toContainEqual(queryKeys.runs.usage(runId));
    expect(result.keys).toContainEqual(queryKeys.runs.stream(runId));
  });

  test("a question and its answer refresh the questions list", () => {
    const question = gate.stream.find(
      (item) => (item.item as { derived?: { parsed?: { kind?: string } } }).derived?.parsed?.kind === "question",
    )!;
    expect(queryKeysForStreamItem(runId, question).keys[0]).toEqual(
      queryKeys.runs.questions(runId, 25, 0),
    );
    const answer = gate.stream.find(
      (item) => (item.item as { record?: { body?: { event?: string } } }).record?.body?.event === "control.requested",
    )!;
    expect(queryKeysForStreamItem(runId, answer).keys).toContainEqual(
      queryKeys.runs.stageEvents(runId, "gate@1"),
    );
  });

  test("a progress chunk refreshes the stream and coalesces the views refetched whole", () => {
    const item = makePetriItem(1, { event: "step.progress.recorded" }, { stage: { name: "agent" } });
    expect(queryKeysForStreamItem(runId, item)).toEqual({
      keys: [queryKeys.runs.stream(runId), queryKeys.runs.stageEvents(runId, "agent@1")],
      coalescedKeys: [
        queryKeys.runs.state(runId),
        queryKeys.runs.usage(runId),
        queryKeys.runs.stageContextWindow(runId, "agent@1"),
      ],
      immediate: false,
    });
  });

  test("a question is not a progress chunk", () => {
    for (const kind of ["question", "question_expired"]) {
      const item = makePetriItem(1, { event: "step.progress.recorded" }, {
        stage: { name: "gate" }, derived: { parsed: { kind } },
      });
      const { keys, coalescedKeys } = queryKeysForStreamItem(runId, item);
      expect(keys).toContainEqual(queryKeys.runs.state(runId));
      expect(coalescedKeys).toBeUndefined();
    }
  });

  test.each(["rewind", "run.rewound"])("%s refreshes every view of the run", (kind) => {
    const { keys, immediate } = queryKeysForStreamItem(runId, makePlatformItem(1, { kind }));
    expect(immediate).toBe(false);
    for (const key of [
      queryKeys.runs.stream(runId),
      queryKeys.runs.state(runId),
      queryKeys.runs.stages(runId),
      queryKeys.runs.usage(runId),
      queryKeys.runs.graph(runId, "LR"),
    ]) {
      expect(keys).toContainEqual(key);
    }
  });

  test("a run stream item on the attach stream is invalidated by its own rules", async () => {
    const source = new FakeEventSource();
    const keys: Key[] = [];
    // The coordinated stream carries every run, so the item's `run_id` is
    // what keeps another run's item from invalidating this one.
    const coordinator = createCoordinator(() => source);
    const cleanup = subscribeToRunEvents(
      runId,
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => {
        throw new Error("source should be created by coordinator");
      },
      { debounceMs: 0, coordinator },
    );
    await waitFor(() => source.onmessage !== null);
    keys.length = 0;
    source.emit({ ...named("step.finished", "a"), run_id: runId });
    expect(keys).toEqual([
      queryKeys.runs.state(runId),
      queryKeys.runs.usage(runId),
      queryKeys.runs.stages(runId),
      queryKeys.runs.detail(runId),
      queryKeys.runs.stream(runId),
      queryKeys.runs.stageEvents(runId, "a@1"),
      queryKeys.runs.stageContextWindow(runId, "a@1"),
    ]);
    keys.length = 0;
    source.emit({ ...named("step.finished", "a"), run_id: "another-run" });
    expect(keys).toEqual([]);
    cleanup();
    coordinator.close();
  });
});

describe("subscribeToRunEvents", () => {
  test("coordinated mode uses the global attach stream and filters by run_id", async () => {
    const source = new FakeEventSource();
    const created: string[] = [];
    const keys: Key[] = [];
    const coordinator = createCoordinator((url) => {
      created.push(url);
      return source;
    });

    const cleanup = subscribeToRunEvents(
      "run-coordinated",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => {
        throw new Error("source should be created by coordinator");
      },
      { debounceMs: 0, coordinator },
    );

    await waitFor(() => created.length === 1);
    keys.length = 0;

    source.emit(makePlatformItem(1, { kind: "checkpoint" }, { run_id: "other-run" }));
    source.emit(makePlatformItem(1, { kind: "checkpoint" }, { run_id: "run-coordinated" }));

    expect(created).toEqual(["/api/v1/attach"]);
    expect(keys).toEqual([
      ...queryKeys.runs.filesAllScopes("run-coordinated"),
      queryKeys.runs.commits("run-coordinated"),
      queryKeys.runs.state("run-coordinated"),
      queryKeys.runs.stream("run-coordinated"),
    ]);

    cleanup();
    coordinator.close();
  });

  test("coordinated terminal events invalidate without closing the global stream", async () => {
    const source = new FakeEventSource();
    const keys: Key[] = [];
    const coordinator = createCoordinator(() => source);
    const cleanup = subscribeToRunEvents(
      "run-terminal",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => source,
      { debounceMs: 0, coordinator },
    );

    await waitFor(() => source.onmessage !== null);
    keys.length = 0;

    source.emit(
      makePlatformItem(
        1,
        { kind: "run.lifecycle", transition: "failed", status: { kind: "failed", reason: "error" } },
        { run_id: "run-terminal" },
      ),
    );
    expect(source.closed).toBe(false);
    expect(keys).toContainEqual(queryKeys.runs.files("run-terminal"));
    expect(keys).toContainEqual(queryKeys.runs.usage("run-terminal"));

    keys.length = 0;
    source.emit(makePlatformItem(2, { kind: "run.archived" }, { run_id: "run-terminal" }));
    expect(source.closed).toBe(false);
    expect(keys).toEqual([
      queryKeys.runs.detail("run-terminal"),
      queryKeys.runs.state("run-terminal"),
      queryKeys.runs.stream("run-terminal"),
    ]);

    cleanup();
    coordinator.close();
  });

  test("fallback refcounts run-scoped sources and keeps mutators active until final unsubscribe", () => {
    const source = new FakeEventSource();
    const created: string[] = [];
    const keys: Key[] = [];
    const coordinator = createFallbackCoordinator();
    const mutate = (key: Key) => {
      keys.push(key);
      return Promise.resolve();
    };

    const firstCleanup = subscribeToRunEvents("run-refcount", mutate, (url) => {
      created.push(url);
      return source;
    }, { debounceMs: 0, coordinator });
    const secondCleanup = subscribeToRunEvents("run-refcount", mutate, () => {
      throw new Error("source should be reused");
    }, { debounceMs: 0, coordinator });

    expect(created).toEqual(["/api/v1/runs/run-refcount/attach"]);

    firstCleanup();
    source.emit(makePlatformItem(1, { kind: "checkpoint" }, { run_id: "run-refcount" }));

    expect(source.closed).toBe(false);
    expect(keys).toEqual([
      ...queryKeys.runs.filesAllScopes("run-refcount"),
      queryKeys.runs.commits("run-refcount"),
      queryKeys.runs.state("run-refcount"),
      queryKeys.runs.stream("run-refcount"),
    ]);

    secondCleanup();
    expect(source.closed).toBe(true);
    coordinator.close();
  });

  test("fallback runs payload callbacks for later subscribers on a shared source", () => {
    const source = new FakeEventSource();
    const seen: string[] = [];
    const keys: Key[] = [];
    const coordinator = createFallbackCoordinator();
    const mutate = (key: Key) => {
      keys.push(key);
      return Promise.resolve();
    };
    const callbackMutate = () => Promise.resolve();

    const firstCleanup = subscribeToRunEvents("run-shared-payload", mutate, () => source, {
      debounceMs: 0,
      coordinator,
    });
    const secondCleanup = subscribeToRunEvents("run-shared-payload", callbackMutate, () => {
      throw new Error("source should be reused");
    }, {
      debounceMs: 0,
      coordinator,
      onItem: (item) => {
        seen.push(streamItemName(item));
      },
    });

    source.emit(
      makePlatformItem(1, { kind: "run.notice", code: "steer_refused" }, { run_id: "run-shared-payload" }),
    );

    expect(seen).toEqual(["run.notice"]);
    expect(keys).toEqual([
      queryKeys.runs.detail("run-shared-payload"),
      queryKeys.runs.state("run-shared-payload"),
      queryKeys.runs.stream("run-shared-payload"),
    ]);

    firstCleanup();
    secondCleanup();
    coordinator.close();
  });

  test("fallback terminal events close the source after invalidating keys", () => {
    const source = new FakeEventSource();
    const keys: Key[] = [];
    const coordinator = createFallbackCoordinator();
    const cleanup = subscribeToRunEvents(
      "run-terminal",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => source,
      { debounceMs: 0, coordinator },
    );

    // A frame that is not a stream item invalidates nothing and keeps the
    // source open.
    source.emit({ event: "run.failed" });
    expect(source.closed).toBe(false);
    expect(keys).toEqual([]);

    source.emit(
      makePlatformItem(
        1,
        { kind: "run.lifecycle", transition: "dead", status: { kind: "dead", reason: "lease_lost" } },
        { run_id: "run-terminal" },
      ),
    );

    expect(source.closed).toBe(true);
    expect(keys).toContainEqual(queryKeys.runs.files("run-terminal"));
    expect(keys).toContainEqual(queryKeys.runs.usage("run-terminal"));

    cleanup();
    coordinator.close();
  });

  test("a stage's step.finished on the run's own stream invalidates its stage keys", async () => {
    const source = new FakeEventSource();
    const keys: Key[] = [];
    const coordinator = createCoordinator(() => source);
    const cleanup = subscribeToRunEvents(
      "run-stage",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => source,
      { debounceMs: 0, coordinator },
    );

    await waitFor(() => source.onmessage !== null);
    source.emit(
      makePetriItem(
        1,
        { event: "step.finished", firing: 2 },
        { stage: { name: "verify", visit: 2 }, run_id: "run-stage" },
      ),
    );

    expect(keys).toContainEqual(queryKeys.runs.stageEvents("run-stage", "verify@2"));
    expect(keys).toContainEqual(queryKeys.runs.stageContextWindow("run-stage", "verify@2"));
    expect(keys).toContainEqual(queryKeys.runs.stages("run-stage"));
    expect(keys).toContainEqual(queryKeys.runs.stream("run-stage"));
    expect(keys).not.toContainEqual(queryKeys.runs.stageEvents("run-stage", "verify@1"));

    cleanup();
    coordinator.close();
  });

  test("fallback malformed events are ignored and StrictMode-style cleanup does not underflow", () => {
    const firstSource = new FakeEventSource();
    const secondSource = new FakeEventSource();
    const sources = [firstSource, secondSource];
    const keys: Key[] = [];
    const coordinator = createFallbackCoordinator();

    const firstCleanup = subscribeToRunEvents(
      "run-strict",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => sources.shift()!,
      { debounceMs: 0, coordinator },
    );
    firstSource.emitRaw("{broken");
    firstCleanup();

    const secondCleanup = subscribeToRunEvents(
      "run-strict",
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => sources.shift()!,
      { debounceMs: 0, coordinator },
    );
    secondCleanup();

    expect(keys).toEqual([]);
    expect(firstSource.closed).toBe(true);
    expect(secondSource.closed).toBe(true);
    coordinator.close();
  });
});

function createCoordinator(eventSourceFactory: (url: string) => EventSourceLike) {
  return createCrossTabSseCoordinator({
    tabId: "run-test",
    channelFactory: () => new FakeBroadcastChannel(),
    eventSourceFactory,
    addVisibilityChangeListener: () => () => {},
    addPagehideListener: () => () => {},
    timing: {
      heartbeatMs: 10,
      leaderStaleMs: 50,
      electionJitterMs: 0,
    },
  });
}

function createFallbackCoordinator() {
  return createCrossTabSseCoordinator({
    channelFactory: () => {
      throw new Error("BroadcastChannel unavailable");
    },
  });
}

async function waitFor(condition: () => boolean, timeoutMs = 200) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (condition()) return;
    await new Promise((resolve) => setTimeout(resolve, 2));
  }
  throw new Error("condition did not become true before timeout");
}

for (const mode of ["coordinated", "fallback"] as const) {
  describe(`${mode} live usage batching`, () => {
    function subscribe() {
      const source = new FakeEventSource();
      const coordinator = mode === "coordinated"
        ? createCoordinator(() => source)
        : createFallbackCoordinator();
      const keys: Key[] = [];
      const cleanup = subscribeToRunEvents("run-live", (key) => {
        keys.push(key);
        return Promise.resolve();
      }, () => source, { coordinator });
      jest.advanceTimersByTime(100);
      expect(source.onmessage).not.toBeNull();
      keys.length = 0;
      let seq = 0;
      const refreshes = (key: Key) => {
        const id = unstable_serialize(key);
        return keys.filter((candidate) => unstable_serialize(candidate) === id).length;
      };
      return {
        source, keys, cleanup, refreshes,
        close: () => { cleanup(); coordinator.close(); },
        usageRefreshes: () => refreshes(queryKeys.runs.usage("run-live")),
        stateRefreshes: () => refreshes(queryKeys.runs.state("run-live")),
        streamRefreshes: () => refreshes(queryKeys.runs.stream("run-live")),
        progress: () => source.emit(makePetriItem(++seq, { event: "step.progress.recorded" }, {
          run_id: "run-live", stage: { name: "agent" },
        })),
      };
    }

    test("refreshes the stream at the fast pace and the heavy views once per 2s of progress", () => {
      jest.useFakeTimers();
      const subscription = subscribe();
      try {
        subscription.progress();
        subscription.progress();
        jest.advanceTimersByTime(299);
        expect(subscription.streamRefreshes()).toBe(0);
        jest.advanceTimersByTime(1);
        expect(subscription.streamRefreshes()).toBe(1);
        expect(subscription.stateRefreshes()).toBe(0);
        jest.advanceTimersByTime(1_699);
        expect(subscription.stateRefreshes()).toBe(0);
        jest.advanceTimersByTime(1);
        expect(subscription.stateRefreshes()).toBe(1);
        expect(subscription.usageRefreshes()).toBe(1);
        expect(subscription.refreshes(queryKeys.runs.stageContextWindow("run-live", "agent@1"))).toBe(1);
        // No new event means no polling or leftover maximum-wait flush.
        jest.advanceTimersByTime(5_000);
        expect(subscription.streamRefreshes()).toBe(1);
        expect(subscription.stateRefreshes()).toBe(1);

        // Six seconds of a chunk every 100ms.
        subscription.keys.length = 0;
        for (let event = 0; event < 60; event += 1) {
          subscription.progress();
          jest.advanceTimersByTime(100);
        }
        expect(subscription.streamRefreshes()).toBe(6);
        expect(subscription.stateRefreshes()).toBe(3);
        expect(subscription.usageRefreshes()).toBe(3);
      } finally {
        subscription.close();
        jest.useRealTimers();
      }
    });

    test("a transition amid progress refreshes the state fast, and only once", () => {
      jest.useFakeTimers();
      const subscription = subscribe();
      try {
        subscription.progress();
        subscription.source.emit(makePetriItem(50, { event: "step.finished" }, {
          run_id: "run-live", stage: { name: "agent" },
        }));
        jest.advanceTimersByTime(300);
        expect(subscription.stateRefreshes()).toBe(1);
        jest.advanceTimersByTime(5_000);
        expect(subscription.stateRefreshes()).toBe(1);
        expect(subscription.usageRefreshes()).toBe(1);
      } finally {
        subscription.close();
        jest.useRealTimers();
      }
    });

    test("flushes terminal usage immediately without a later duplicate refresh", () => {
      jest.useFakeTimers();
      const subscription = subscribe();
      try {
        subscription.progress();
        subscription.source.emit(makePlatformItem(2, {
          kind: "run.lifecycle", transition: "succeeded", status: { kind: "succeeded" },
        }, { run_id: "run-live" }));
        expect(subscription.usageRefreshes()).toBe(1);
        const count = subscription.keys.length;
        jest.advanceTimersByTime(5_000);
        expect(subscription.keys).toHaveLength(count);
        expect(subscription.source.closed).toBe(mode === "fallback");
      } finally {
        subscription.close();
        jest.useRealTimers();
      }
    });

    test("unsubscribing discards every pending timer", () => {
      jest.useFakeTimers();
      const subscription = subscribe();
      try {
        subscription.progress();
        subscription.cleanup();
        jest.advanceTimersByTime(5_000);
        expect(subscription.keys).toEqual([]);
        expect(subscription.source.closed).toBe(true);
      } finally {
        subscription.close();
        jest.useRealTimers();
      }
    });
  });
}

describe("runs that are over", () => {
  const RUN = "run-over";
  const lifecycle = (seq: number, transition: string, status?: string) =>
    makePlatformItem(
      seq,
      { kind: "run.lifecycle", transition, ...(status ? { status: { kind: status } } : {}) },
      { run_id: RUN },
    );
  const straggler = (seq: number, event = "step.finished") =>
    makePetriItem(seq, { event }, { run_id: RUN, stage: { name: "agent" } });

  async function subscribe(isTerminal?: () => boolean) {
    const source = new FakeEventSource();
    const keys: Key[] = [];
    let show = () => {};
    const coordinator = createCrossTabSseCoordinator({
      tabId: "run-test",
      channelFactory: () => new FakeBroadcastChannel(),
      eventSourceFactory: () => source,
      addVisibilityChangeListener: (handler) => {
        show = handler;
        return () => {};
      },
      addPagehideListener: () => () => {},
      timing: { electionJitterMs: 0 },
    });
    const items: string[] = [];
    const cleanup = subscribeToRunEvents(
      RUN,
      (key) => {
        keys.push(key);
        return Promise.resolve();
      },
      () => source,
      {
        debounceMs: 0,
        coalesceMs: 0,
        coordinator,
        isTerminal,
        onItem: (item) => items.push(streamItemName(item)),
      },
    );
    await waitFor(() => source.onmessage !== null);
    keys.length = 0;
    return {
      items,
      source,
      /** The keys an item, or anything else, invalidates. */
      during: (act: () => void) => {
        keys.length = 0;
        act();
        return [...keys];
      },
      emit(item: unknown) {
        return this.during(() => source.emit(item));
      },
      /** Another look at the tab, which resyncs what may have been missed. */
      resync() {
        return this.during(() => show());
      },
      close: () => {
        cleanup();
        coordinator.close();
      },
    };
  }

  test("engine items after the terminal lifecycle record invalidate nothing and close nothing", async () => {
    const run = await subscribe();
    expect(run.emit(straggler(1)).length).toBeGreaterThan(0);
    expect(run.emit(lifecycle(2, "failed", "failed"))).toContainEqual(queryKeys.runs.usage(RUN));

    expect(run.emit(straggler(3))).toEqual([]);
    expect(run.emit(straggler(4, "step.progress.recorded"))).toEqual([]);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(run.during(() => {})).toEqual([]);
    expect(run.source.closed).toBe(false);
    // A listener still hears them.
    expect(run.items).toHaveLength(4);
    // A cancel request changes no status, so it does not reopen the run.
    run.emit(lifecycle(5, "cancel_requested"));
    expect(run.emit(straggler(6))).toEqual([]);
    run.close();
  });

  test.each([
    ["a resume", lifecycle(2, "start_requested")],
    ["a run back at work", lifecycle(2, "running", "running")],
    ["a rewind", makePlatformItem(2, { kind: "run.rewound" }, { run_id: RUN })],
  ])("%s re-enables them", async (_name, item) => {
    const run = await subscribe();
    run.emit(lifecycle(1, "succeeded", "succeeded"));
    expect(run.emit(straggler(3))).toEqual([]);
    expect(run.emit(item).length).toBeGreaterThan(0);
    expect(run.emit(straggler(4))).toContainEqual(queryKeys.runs.state(RUN));
    run.close();
  });

  test("a run read as terminal is suppressed too, but never its own finish", async () => {
    const run = await subscribe(() => true);
    expect(run.emit(straggler(1))).toEqual([]);
    expect(run.emit(makePetriItem(2, { event: "run.finished" }, { run_id: RUN }))).toContainEqual(
      queryKeys.runs.usage(RUN),
    );
    run.close();
  });

  test("a resync refreshes a settled run's record, not its stages, files or graphs", async () => {
    const run = await subscribe();
    expect(run.resync()).toContainEqual(queryKeys.runs.stages(RUN));
    run.emit(lifecycle(1, "succeeded", "succeeded"));
    expect(run.resync()).toEqual([
      queryKeys.runs.detail(RUN),
      queryKeys.runs.state(RUN),
      queryKeys.runs.stream(RUN),
    ]);
    run.close();
  });

  test("after a resync, the refetched status decides, so a missed resume is not lost", async () => {
    let terminal = true;
    const run = await subscribe(() => terminal);
    run.emit(lifecycle(1, "failed", "failed"));
    terminal = false;
    // Until the resync, the last item seen stands over the cached status.
    expect(run.emit(straggler(2))).toEqual([]);
    run.resync();
    expect(run.emit(straggler(3)).length).toBeGreaterThan(0);
    run.close();
  });
});
