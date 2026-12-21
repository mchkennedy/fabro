import type {
  PlannedItem,
  PlannedItemRunLink,
  PlannedItemState,
  PullRequestState,
  Release,
} from "@qltysh/fabro-api-client";

import { isReleaseOpen } from "./releases";
import { isTerminalRunStatus } from "./run-actions";

export const ITEM_STATE_LABELS: Record<PlannedItemState, string> = {
  planned: "Planned",
  shaping: "Shaping",
  building: "Building",
  in_review: "In review",
  merged: "Merged",
  released: "Released",
};

export const ITEM_STATE_CLASSES: Record<PlannedItemState, string> = {
  planned: "text-fg-3",
  shaping: "text-cyan-500",
  building: "text-teal-500",
  in_review: "text-amber",
  merged: "text-mint",
  released: "text-mint",
};

/** What each state means, for the title of its label. */
export const ITEM_STATE_HELP: Record<PlannedItemState, string> = {
  planned: "No run has worked on it yet.",
  shaping: "Its runs only shape it so far: a brief, an exploration, a spec or an architecture.",
  building: "A run is building it, or ended without a pull request.",
  in_review: "One of its pull requests is open.",
  merged: "Its pull requests are merged, and not released yet.",
  released: "It is in a published release.",
};

/** How a run came to belong to an item, when nobody started it from there. */
export const RUN_LINK_LABELS: Record<PlannedItemRunLink, string | null> = {
  started: null,
  attached: "attached by hand",
  matched: "matched by its slug",
};

export const PULL_REQUEST_STATE_LABELS: Record<PullRequestState, string> = {
  open: "open",
  merged: "merged",
  closed: "closed",
  unknown: "state unknown",
};

/** What Fabro calls the provider with this id. */
export function providerName(provider: string): string {
  return provider === "fabro" ? "Fabro" : provider;
}

/** The issue of the project's own repository an item links to. */
export function issueNumber(item: Pick<PlannedItem, "url">): number | null {
  const [, number] = /\/issues\/(\d+)$/.exec(item.url ?? "") ?? [];
  return number ? Number(number) : null;
}

/** `v1.5.0 Reliable webhooks` */
export function releaseLabel(release: Pick<Release, "tag" | "name">): string {
  return release.name ? `${release.tag} ${release.name}` : release.tag;
}

/** The runs of `items` that are going, whose progress their states follow. */
export function activeItemRunIds(items: readonly PlannedItem[]): string[] {
  const runs = items.flatMap((item) => item.runs);
  return [...new Set(runs.filter((run) => !isTerminalRunStatus(run.status.kind)).map((run) => run.id))];
}

export interface ItemGroup {
  /** Null for the items in no release. */
  release: Release | null;
  items: PlannedItem[];
}

/**
 * The items a person can still start work on, by release in the order of
 * `releases`, and the unscheduled ones last.
 */
export function groupOpenItems(
  items: readonly PlannedItem[],
  releases: readonly Release[],
): ItemGroup[] {
  const open = items.filter((item) => item.state !== "released");
  const groups: ItemGroup[] = releases.filter(isReleaseOpen).map((release) => ({
    release,
    items: open.filter((item) => item.release_id === release.id),
  }));
  groups.push({ release: null, items: open.filter((item) => item.release_id === null) });
  return groups.filter((group) => group.items.length > 0);
}

/** `3 planned items, 1 merged`: a released one was merged too. */
export function planProgress(items: readonly PlannedItem[], releaseId: string): string | null {
  const own = items.filter((item) => item.release_id === releaseId);
  if (own.length === 0) return null;
  const merged = own.filter((item) => item.state === "merged" || item.state === "released").length;
  return `${own.length} planned ${own.length === 1 ? "item" : "items"}, ${merged} merged`;
}
