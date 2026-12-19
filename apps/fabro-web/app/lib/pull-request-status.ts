import type { PullRequestDetails } from "@qltysh/fabro-api-client";

/**
 * Where a pull request stands, as one of a few things a person can act on.
 *
 * - `merged`: done.
 * - `auto_merge`: GitHub will merge it once its checks and reviews allow.
 * - `ready`: open and mergeable; someone has to merge it.
 * - `draft`: open as a draft; someone has to mark it ready.
 * - `blocked`: open, but GitHub says it cannot merge (conflicts).
 * - `closed`: closed without merging.
 */
export type PullRequestState =
  | "merged"
  | "auto_merge"
  | "ready"
  | "draft"
  | "blocked"
  | "closed";

export interface PullRequestStatus {
  state:  PullRequestState;
  label:  string;
  /** What a person should do, when anything. */
  hint:   string | null;
  /** Text colour for an icon or number. */
  text:   string;
  /** Background and text colour for a badge. */
  badge:  string;
}

const STATUSES: Record<PullRequestState, Omit<PullRequestStatus, "state">> = {
  merged: {
    label: "Merged",
    hint:  null,
    text:  "text-mint",
    badge: "bg-mint/15 text-mint",
  },
  auto_merge: {
    label: "Auto-merge on",
    hint:  "GitHub merges it once its checks and reviews pass.",
    text:  "text-teal-300",
    badge: "bg-teal-500/15 text-teal-300",
  },
  ready: {
    label: "Ready to merge",
    hint:  "Nobody is set to merge it. Merge it here or on GitHub.",
    text:  "text-amber",
    badge: "bg-amber/15 text-amber",
  },
  draft: {
    label: "Draft",
    hint:  "A draft is not merged. Mark it ready for review first.",
    text:  "text-amber",
    badge: "bg-amber/15 text-amber",
  },
  blocked: {
    label: "Cannot merge",
    hint:  "GitHub reports conflicts with the base branch.",
    text:  "text-coral",
    badge: "bg-coral/15 text-coral",
  },
  closed: {
    label: "Closed",
    hint:  null,
    text:  "text-fg-3",
    badge: "bg-overlay-strong text-fg-3",
  },
};

export function pullRequestState(details: PullRequestDetails): PullRequestState {
  if (details.merged) return "merged";
  if (details.state === "closed") return "closed";
  if (details.draft) return "draft";
  if (details.mergeable === false) return "blocked";
  if (details.auto_merge) return "auto_merge";
  return "ready";
}

export function pullRequestStatus(details: PullRequestDetails): PullRequestStatus {
  const state = pullRequestState(details);
  return { state, ...STATUSES[state] };
}

/** Whether the pull request is still open, so merging or closing applies. */
export function pullRequestIsOpen(state: PullRequestState): boolean {
  return state !== "merged" && state !== "closed";
}
