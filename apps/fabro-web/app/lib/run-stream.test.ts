import { beforeEach, describe, expect, test } from "bun:test";
import type { RunStreamItem } from "@qltysh/fabro-api-client";

import {
  mergeRunStream,
  observeRunStreamItem,
  readRunStream,
  resetRunStream,
  type RunStreamPage,
} from "./run-stream";
import { makePetriItem, makePlatformItem } from "./test-utils";

const RUN = "run-1";
const seqs = (items: readonly RunStreamItem[]) => items.map((item) => item.stream_seq);
const progress = (seq: number) => makePetriItem(seq, { event: "step.progress.recorded" });
const range = (from: number, to: number) =>
  Array.from({ length: to - from + 1 }, (_, index) => progress(from + index));

/** A run's stream as the server pages it, and the cursors it was asked for. */
function fakeServer(initial: RunStreamItem[], pageSize = 1000) {
  const server = {
    items: initial,
    cursors: [] as number[],
    load: async (after: number): Promise<RunStreamPage> => {
      server.cursors.push(after);
      const rest = server.items.filter((item) => item.stream_seq > after);
      return { data: rest.slice(0, pageSize), meta: { has_more: rest.length > pageSize } };
    },
  };
  return server;
}

beforeEach(() => resetRunStream(RUN));

describe("mergeRunStream", () => {
  test("appends in order and drops repeats, keeping the items already held", () => {
    const current = range(1, 3);
    const merged = mergeRunStream(current, [progress(5), progress(3), progress(4), progress(5)]);
    expect(seqs(merged)).toEqual([1, 2, 3, 4, 5]);
    expect(merged[2]).toBe(current[2]);
  });

  test("returns the same array when nothing is new", () => {
    const current = range(1, 3);
    expect(mergeRunStream(current, range(2, 3))).toBe(current);
    expect(mergeRunStream(current, [])).toBe(current);
  });
});

describe("readRunStream", () => {
  test("pages the first read, then asks only for what follows the last item", async () => {
    const server = fakeServer(range(1, 5), 2);
    const first = await readRunStream(RUN, server.load);
    expect(seqs(first)).toEqual([1, 2, 3, 4, 5]);
    expect(server.cursors).toEqual([0, 2, 4]);

    server.cursors.length = 0;
    server.items = range(1, 8);
    const second = await readRunStream(RUN, server.load);
    expect(seqs(second)).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
    expect(server.cursors).toEqual([5, 7]);
    expect(second[0]).toBe(first[0]);
  });

  test("a read that finds nothing new returns the same array", async () => {
    const server = fakeServer(range(1, 2));
    const first = await readRunStream(RUN, server.load);
    expect(await readRunStream(RUN, server.load)).toBe(first);
    expect(server.cursors).toEqual([0, 2]);
  });

  test("keeps a cursor per run", async () => {
    const other = fakeServer(range(1, 9));
    await readRunStream(RUN, fakeServer(range(1, 2)).load);
    await readRunStream("run-other", other.load);
    expect(other.cursors).toEqual([0]);
    resetRunStream("run-other");
  });

  test("overlapping reads agree and repeat nothing", async () => {
    const server = fakeServer(range(1, 5), 2);
    const [a, b] = await Promise.all([
      readRunStream(RUN, server.load),
      readRunStream(RUN, server.load),
    ]);
    expect(seqs(a)).toEqual([1, 2, 3, 4, 5]);
    expect(seqs(b)).toEqual([1, 2, 3, 4, 5]);
  });

  test("a failed read keeps the pages before it", async () => {
    const server = fakeServer(range(1, 4), 2);
    let calls = 0;
    await expect(
      readRunStream(RUN, (after) => {
        calls += 1;
        return calls === 2 ? Promise.reject(new Error("offline")) : server.load(after);
      }),
    ).rejects.toThrow("offline");
    expect(seqs(await readRunStream(RUN, server.load))).toEqual([1, 2, 3, 4]);
    expect(server.cursors).toEqual([0, 2]);
  });

  test.each(["rewind", "run.rewound"])("a live %s item refetches from 0", async (kind) => {
    const server = fakeServer(range(1, 5));
    await readRunStream(RUN, server.load);
    const rewound = makePlatformItem(6, { kind });
    observeRunStreamItem(RUN, rewound);

    server.cursors.length = 0;
    server.items = [...range(1, 2), rewound];
    expect(seqs(await readRunStream(RUN, server.load))).toEqual([1, 2, 6]);
    expect(server.cursors).toEqual([0]);

    // Its redelivery is not a second rewind.
    observeRunStreamItem(RUN, rewound);
    await readRunStream(RUN, server.load);
    expect(server.cursors).toEqual([0, 6]);
  });

  test("a rewind first seen in an incremental page refetches from 0", async () => {
    const server = fakeServer(range(1, 5));
    await readRunStream(RUN, server.load);
    server.cursors.length = 0;
    server.items = [...range(1, 2), makePlatformItem(6, { kind: "run.rewound" })];
    expect(seqs(await readRunStream(RUN, server.load))).toEqual([1, 2, 6]);
    expect(server.cursors).toEqual([5, 0]);
  });

  test("a sequence that starts over refetches from 0", async () => {
    const server = fakeServer(range(1, 5));
    await readRunStream(RUN, server.load);
    observeRunStreamItem(RUN, progress(5));
    await readRunStream(RUN, server.load);
    expect(server.cursors).toEqual([0, 5]);

    const restarted = makePlatformItem(2, { kind: "run.notice" });
    observeRunStreamItem(RUN, restarted);
    server.items = [progress(1), restarted];
    expect(await readRunStream(RUN, server.load)).toEqual([progress(1), restarted]);
    expect(server.cursors).toEqual([0, 5, 0]);
  });

  test("a reset while a page loads discards that page", async () => {
    const server = fakeServer(range(1, 5));
    await readRunStream(RUN, server.load);
    server.cursors.length = 0;
    const items = await readRunStream(RUN, async (after) => {
      if (after === 5) {
        const stale = { data: [progress(6)], meta: { has_more: false } };
        server.items = range(1, 2);
        resetRunStream(RUN);
        return stale;
      }
      return server.load(after);
    });
    expect(seqs(items)).toEqual([1, 2]);
    expect(server.cursors).toEqual([0]);
  });
});
