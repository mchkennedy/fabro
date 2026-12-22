import { describe, expect, test } from "bun:test";

import { createCrossTabSseCoordinator } from "./cross-tab-sse";
import { subscribeToReleaseEvents } from "./release-events";
import type { KeyOrMatcher } from "./sse";
import { makePetriItem, makePlatformItem } from "./test-utils";

type MessageHandler = ((event: { data: string }) => void) | null;

class FakeEventSource {
  onmessage: MessageHandler = null;
  closed = false;

  emit(payload: unknown) {
    this.onmessage?.({ data: JSON.stringify(payload) });
  }

  close() {
    this.closed = true;
  }
}

function subscribe(runIds: string[]) {
  const source = new FakeEventSource();
  const urls: string[] = [];
  const keys: KeyOrMatcher[] = [];
  const cleanup = subscribeToReleaseEvents(
    "web-app",
    runIds,
    (key) => {
      keys.push(key);
      return Promise.resolve();
    },
    (url) => {
      urls.push(url);
      return source;
    },
    {
      debounceMs: 0,
      // With no channel to other tabs, the coordinator reads the source itself.
      coordinator: createCrossTabSseCoordinator({
        channelFactory: () => {
          throw new Error("BroadcastChannel unavailable");
        },
      }),
    },
  );
  return { source, urls, keys, cleanup };
}

const refreshesReleases = (keys: KeyOrMatcher[]) =>
  keys.some((key) => typeof key === "function" && key(["projects", "release", "web-app", "rel-1"]));

describe("subscribeToReleaseEvents", () => {
  test("a run's status, stage and question refresh the release and the gate", () => {
    const { source, urls, keys, cleanup } = subscribe(["run-1"]);
    expect(urls).toEqual(["/api/v1/attach"]);
    for (const item of [
      makePlatformItem(1, { kind: "run.lifecycle", transition: "succeeded", status: { kind: "succeeded" } }),
      makePetriItem(2, { event: "visit.started" }, { stage: { name: "changelog" } }),
      makePetriItem(3, { event: "control.requested" }, { stage: { name: "gate" } }),
    ]) {
      keys.length = 0;
      source.emit(item);
      expect(refreshesReleases(keys)).toBe(true);
      expect(keys).toContainEqual(["runs", "questions", "run-1", 25, 0]);
    }
    cleanup();
    expect(source.closed).toBe(true);
  });

  test("other runs and a stage's own progress refresh nothing", () => {
    const { source, keys, cleanup } = subscribe(["run-2"]);
    source.emit(makePlatformItem(1, { kind: "run.lifecycle", transition: "running" }));
    source.emit(
      makePetriItem(2, { event: "step.progress.recorded" }, { stage: { name: "changelog" }, run_id: "run-2" }),
    );
    expect(keys).toEqual([]);
    cleanup();
  });
});
