import { afterEach, beforeEach, expect, spyOn, test } from "bun:test";
import { AxiosHeaders } from "axios";
import type { RunStreamItem } from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { SWRConfig, useSWRConfig } from "swr";

import { runInternalsApi } from "./api-client";
import { fetchRunStream, useRunStream } from "./queries";
import { queryKeys } from "./query-keys";
import { observeRunStreamItem, resetRunStream } from "./run-stream";
import type { MutateFn } from "./sse";
import { makePetriItem, makePlatformItem, setupReactTestEnv } from "./test-utils";

const RUN = "run-1";
const progress = (seq: number) => makePetriItem(seq, { event: "step.progress.recorded" });

let remote: RunStreamItem[];
let teardown: () => void;
let listRunEvents: ReturnType<typeof spyOn<typeof runInternalsApi, "listRunEvents">>;
const requests = () => listRunEvents.mock.calls.map(([id, limit, after]) => [id, limit, after]);

beforeEach(() => {
  teardown = setupReactTestEnv();
  resetRunStream(RUN);
  remote = [progress(1), progress(2)];
  listRunEvents = spyOn(runInternalsApi, "listRunEvents").mockImplementation(
    async (_id, limit = 1000, after = 0) => {
      const rest = remote.filter((item) => item.stream_seq > after);
      return {
        // A response is parsed afresh each time, as over the wire.
        data: structuredClone({
          data: rest.slice(0, limit),
          meta: { has_more: rest.length > limit },
          event_contract_version: 1,
        }),
        status: 200,
        statusText: "OK",
        headers: new AxiosHeaders(),
        config: { headers: new AxiosHeaders() },
      } as Awaited<ReturnType<typeof runInternalsApi.listRunEvents>>;
    },
  );
});

afterEach(() => {
  listRunEvents.mockRestore();
  teardown();
});

test("fetchRunStream resumes after the last item it read", async () => {
  await fetchRunStream(RUN);
  remote = [...remote, progress(3)];
  expect((await fetchRunStream(RUN)).map((item) => item.stream_seq)).toEqual([1, 2, 3]);
  expect(requests()).toEqual([
    [RUN, 1000, 0],
    [RUN, 1000, 2],
  ]);
});

test("useRunStream serves the full stream to every consumer, rerendering only when it changes", async () => {
  const seen: (RunStreamItem[] | undefined)[] = [];
  const seenByOther: (RunStreamItem[] | undefined)[] = [];
  let mutate!: MutateFn;
  function Consumer({ into }: { into: (RunStreamItem[] | undefined)[] }) {
    mutate = useSWRConfig().mutate as MutateFn;
    into.push(useRunStream(RUN).data);
    return null;
  }
  let renderer!: TestRenderer.ReactTestRenderer;
  await act(async () => {
    renderer = TestRenderer.create(
      <SWRConfig value={{ provider: () => new Map(), dedupingInterval: 0 }}>
        <Consumer into={seen} />
        <Consumer into={seenByOther} />
      </SWRConfig>,
    );
  });
  const revalidate = () => act(async () => void (await mutate(queryKeys.runs.stream(RUN))));
  const loaded = seen.at(-1)!;
  expect(loaded.map((item) => item.stream_seq)).toEqual([1, 2]);

  const renders = seen.length;
  await revalidate();
  expect(seen).toHaveLength(renders);

  remote = [...remote, progress(3)];
  await revalidate();
  const grown = seen.at(-1)!;
  expect(grown.map((item) => item.stream_seq)).toEqual([1, 2, 3]);
  expect(grown[0]).toBe(loaded[0]);
  expect(seenByOther.at(-1)).toBe(grown);

  const rewound = makePlatformItem(4, { kind: "run.rewound" });
  remote = [progress(1), rewound];
  observeRunStreamItem(RUN, rewound);
  await revalidate();
  expect(seen.at(-1)!.map((item) => item.stream_seq)).toEqual([1, 4]);
  expect(requests().map(([, , after]) => after)).toEqual([0, 2, 2, 0]);
  act(() => renderer.unmount());
});
