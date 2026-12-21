import type { RunStreamItem } from "@qltysh/fabro-api-client";

import { streamItemName } from "./petri-stream";

/**
 * The part of a run's stream this tab has already read, so a revalidation
 * asks the server only for what was appended since (`after=<last stream_seq>`).
 *
 * It lives outside React and SWR because two paths touch it: the fetcher
 * extends it, and the run's live events reset it. The items are the same
 * array SWR caches, never a second copy.
 */
interface RunStreamEntry {
  /** Every item up to the last one, in `stream_seq` order, without repeats. */
  items: RunStreamItem[];
  /** Whether a read has reached the end of the stream at least once. */
  complete: boolean;
}

export interface RunStreamPage {
  data: RunStreamItem[];
  meta: { has_more: boolean };
}

const MAX_CACHED_RUNS = 8;
const MAX_PAGES = 50;
const REWIND_ITEMS: ReadonlySet<string> = new Set(["rewind", "run.rewound"]);

/** Least recently read first. */
const entries = new Map<string, RunStreamEntry>();

/** Whether the item says the run's history was rewound. */
export function isRewindItem(item: RunStreamItem): boolean {
  return REWIND_ITEMS.has(streamItemName(item));
}

/** Forget what was read of the run's stream; the next read starts at 0. */
export function resetRunStream(runId: string): void {
  entries.delete(runId);
}

/**
 * Check a live item against what was read, and reset the run's stream when
 * they disagree: the item is a rewind not read yet, or it reuses a
 * `stream_seq` that was read as another item (the sequence started over).
 */
export function observeRunStreamItem(runId: string, item: RunStreamItem): void {
  const entry = entries.get(runId);
  if (!entry) return;
  const known = findBySeq(entry.items, item.stream_seq);
  if (known?.id === item.id) return;
  if (isRewindItem(item) || item.stream_seq <= lastSeq(entry.items)) {
    resetRunStream(runId);
  }
}

/**
 * The run's whole stream: what was already read, extended with the pages past
 * it. Returns the same array when nothing was appended, and a new one when
 * something was; the items keep their identity either way.
 */
export async function readRunStream(
  runId: string,
  loadPage: (after: number) => Promise<RunStreamPage>,
): Promise<RunStreamItem[]> {
  let entry = entryFor(runId);
  let incremental = entry.complete;

  for (let pages = 0; pages < MAX_PAGES; pages += 1) {
    const after = lastSeq(entry.items);
    const page = await loadPage(after);

    const restarted =
      incremental &&
      page.data.some((item) => item.stream_seq <= after || isRewindItem(item));
    if (restarted && entries.get(runId) === entry) resetRunStream(runId);
    if (entries.get(runId) !== entry) {
      // Reset while the page was loading: it belongs to the old history.
      entry = entryFor(runId);
      incremental = entry.complete;
      continue;
    }

    // A concurrent read may have extended the entry past `after` meanwhile;
    // the merge drops what both of them loaded.
    entry.items = mergeRunStream(entry.items, page.data);
    if (!page.meta.has_more || lastSeq(page.data) <= after) {
      entry.complete = true;
      return entry.items;
    }
  }

  console.warn(
    `Stopped run stream fetch for ${runId} after ${MAX_PAGES} pages and ${entry.items.length} items because the safety cap was reached.`,
  );
  return entry.items;
}

/**
 * `current` with the items of `incoming` it lacks, by `stream_seq`, in order.
 * Returns `current` itself when `incoming` adds nothing.
 */
export function mergeRunStream(
  current: RunStreamItem[],
  incoming: readonly RunStreamItem[],
): RunStreamItem[] {
  const seen = new Set<number>();
  const added = incoming.filter((item) => {
    if (seen.has(item.stream_seq) || findBySeq(current, item.stream_seq)) return false;
    seen.add(item.stream_seq);
    return true;
  });
  if (added.length === 0) return current;
  return [...current, ...added].sort((a, b) => a.stream_seq - b.stream_seq);
}

function entryFor(runId: string): RunStreamEntry {
  const entry = entries.get(runId) ?? { items: [], complete: false };
  entries.delete(runId);
  entries.set(runId, entry);
  if (entries.size > MAX_CACHED_RUNS) {
    const oldest = entries.keys().next().value;
    if (oldest !== undefined) entries.delete(oldest);
  }
  return entry;
}

function lastSeq(items: readonly RunStreamItem[]): number {
  return items[items.length - 1]?.stream_seq ?? 0;
}

/** Binary search: `items` is sorted by `stream_seq`. */
function findBySeq(
  items: readonly RunStreamItem[],
  seq: number,
): RunStreamItem | undefined {
  let low = 0;
  let high = items.length - 1;
  while (low <= high) {
    const mid = (low + high) >> 1;
    const item = items[mid];
    if (item.stream_seq === seq) return item;
    if (item.stream_seq < seq) low = mid + 1;
    else high = mid - 1;
  }
  return undefined;
}
