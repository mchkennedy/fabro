import { StageState } from "@qltysh/fabro-api-client";
import type {
  PaginatedRunStageList,
  StageBackendFallback,
  StageHandler,
  StageModelUsage,
  Usage,
} from "@qltysh/fabro-api-client";

import { isVisibleStage } from "../data/runs";
import { formatDurationMs, formatDurationSecs } from "./format";
import { plural } from "./plural";

export interface Stage {
  id: string;
  name: string;
  handler: StageHandler;
  status: StageState;
  duration: string;
  /** 1-based stage execution ordinal — the numeric component of `id`. */
  visit: number;
  nodeId: string;
  /**
   * How many times workflow control entered this node. Differs from `visit`
   * when post-checkpoint work was replayed after resume; null
   * for stages recorded before execution identity was tracked.
   */
  graphVisit: number | null;
  /** StageId of the prior execution superseded by this resumed replay, if any. */
  resumedFromStageId: string | null;
  /** Exact StageId of the parent parallel execution, if this is a branch. */
  parallelGroupId: string | null;
  /** Zero-based outgoing-edge index within the parent parallel execution. */
  parallelBranchIndex: number | null;
  startedAt: string | null;
  /**
   * Wall time in milliseconds, when the stage reported one. Optional so
   * hand-built stages can omit it; group rollups use it to find where a
   * finished group ended.
   */
  wallTimeMs?: number | null;
  providerUsed: StageModelUsage | null;
  /**
   * The account an ACP stage's agent ran as: the acting user's login, for an
   * agent whose credentials are each user's own. Optional so hand-built
   * stages can omit it.
   */
  credentialLogin?: string | null;
  /**
   * Why an ACP stage ran on the API agent instead of its ACP agent, and on
   * which model. Optional so hand-built stages can omit it.
   */
  backendFallback?: StageBackendFallback | null;
  /**
   * Tokens and cost for this visit alone, the same figures the Usage tab
   * sums into its per-node rows. All-zero counts mean the stage called no
   * model.
   */
  usage: Usage;
}

/**
 * Stages that are in flight and holding workflow control: running, retrying,
 * or blocked on an answer. Elapsed clocks tick for every one of them.
 */
export const ACTIVE_STAGE_STATES: ReadonlySet<StageState> = new Set([
  StageState.RUNNING,
  StageState.RETRYING,
  StageState.AWAITING_INPUT,
]);
/**
 * The active states that animate (spinning icon, pulsing graph node).
 * `awaiting_input` is deliberately absent: it renders static amber everywhere
 * except the interview dock's status dot.
 */
export const SPINNING_STAGE_STATES: ReadonlySet<StageState> = new Set([
  StageState.RUNNING,
  StageState.RETRYING,
]);
export const IN_FLIGHT_STAGE_STATES: ReadonlySet<StageState> = new Set([
  StageState.PENDING,
  StageState.RUNNING,
  StageState.RETRYING,
  StageState.AWAITING_INPUT,
]);
export const SUCCEEDED_STAGE_STATES: ReadonlySet<StageState> = new Set([
  StageState.SUCCEEDED,
  StageState.PARTIALLY_SUCCEEDED,
]);

const STAGE_STATUS_TONE: Record<StageState, string> = {
  pending: "bg-overlay-strong text-fg-3",
  running: "bg-teal-500/15 text-teal-500",
  retrying: "bg-amber/15 text-amber",
  awaiting_input: "bg-amber/15 text-amber",
  succeeded: "bg-mint/15 text-mint",
  partially_succeeded: "bg-amber/15 text-amber",
  failed: "bg-coral/15 text-coral",
  skipped: "bg-overlay-strong text-fg-3",
  cancelled: "bg-overlay-strong text-fg-3",
};

const STAGE_STATUS_LABEL: Record<StageState, string> = {
  pending: "Pending",
  running: "Running",
  retrying: "Retrying",
  awaiting_input: "Awaiting input",
  succeeded: "Succeeded",
  partially_succeeded: "Partial",
  failed: "Failed",
  skipped: "Skipped",
  cancelled: "Cancelled",
};

export function stageStatusTone(status: StageState): string {
  return STAGE_STATUS_TONE[status];
}

export function stageStatusLabel(status: StageState): string {
  return STAGE_STATUS_LABEL[status];
}

/**
 * Display label for a stage. Suffixes `@N` for visits > 1 so a looped node
 * (e.g. `verify`) renders as `verify`, `verify@2`, `verify@3` in the
 * sidebar and stage header, matching Fabro's stage-reference syntax.
 */
export function formatStageLabel(stage: { name: string; visit: number }): string {
  return stage.visit > 1 ? `${stage.name}@${stage.visit}` : stage.name;
}

export function mapRunStagesToSidebarStages(
  stagesResult: PaginatedRunStageList | null | undefined,
): Stage[] {
  const stages: Stage[] = [];
  for (const stage of stagesResult?.data ?? []) {
    if (!isVisibleStage(stage.node_id)) continue;
    stages.push({
      id: stage.id,
      name: stage.name,
      handler: stage.handler,
      nodeId: stage.node_id,
      visit: stage.visit,
      graphVisit: stage.graph_visit ?? null,
      resumedFromStageId: stage.resumed_from_stage_id ?? null,
      parallelGroupId: stage.parallel_group_id ?? null,
      parallelBranchIndex: stage.parallel_branch_index ?? null,
      status: stage.status,
      duration: stage.wall_time_ms != null
        ? formatDurationMs(stage.wall_time_ms)
        : "--",
      startedAt: stage.started_at ?? null,
      wallTimeMs: stage.wall_time_ms ?? null,
      providerUsed: stage.provider_used ?? null,
      credentialLogin: stage.credential_login ?? null,
      backendFallback: stage.backend_fallback ?? null,
      usage: stage.usage,
    });
  }
  return stages;
}

/**
 * Aggregate per-node display state for the workflow graph.
 *
 * Status policy: if any visit is active (running/retrying), the node renders
 * that active state (latest active visit wins). Otherwise the node renders
 * the latest visit's terminal state. The click target is always the latest
 * visit's stageId.
 */
export function aggregateGraphNodeStatus(stages: readonly Stage[]): Map<
  string,
  { displayStatus: StageState; latestStageId: string }
> {
  // Single pass per nodeId: track the visit with the highest `visit` overall
  // (drives click target + terminal status) and the highest-visit *active*
  // stage (drives display when any visit is in flight).
  const latest = new Map<string, Stage>();
  const latestActive = new Map<string, Stage>();
  for (const stage of stages) {
    const prevLatest = latest.get(stage.nodeId);
    if (!prevLatest || stage.visit > prevLatest.visit) {
      latest.set(stage.nodeId, stage);
    }
    if (ACTIVE_STAGE_STATES.has(stage.status)) {
      const prevActive = latestActive.get(stage.nodeId);
      if (!prevActive || stage.visit > prevActive.visit) {
        latestActive.set(stage.nodeId, stage);
      }
    }
  }
  const result = new Map<string, { displayStatus: StageState; latestStageId: string }>();
  for (const [nodeId, latestStage] of latest) {
    const display = latestActive.get(nodeId) ?? latestStage;
    result.set(nodeId, { displayStatus: display.status, latestStageId: latestStage.id });
  }
  return result;
}

// ---------------------------------------------------------------------------
// Subworkflow groups
//
// An imported subworkflow's nodes carry its import prefix (`implement.plan`,
// `implement.checks.verify`). The graph renders each prefix as one collapsed
// node or an expanded cluster, and the sidebar nests its stages under it.
// ---------------------------------------------------------------------------

export interface StageGroupLeaf {
  kind: "leaf";
  nodeId: string;
}

export interface StageGroup {
  kind: "group";
  /** Full dotted prefix. It is also the collapsed graph node's DOT id. */
  prefix: string;
  /** The prefix relative to the enclosing group (`checks` inside `implement`). */
  label: string;
  parentPrefix: string | null;
  children: StageGroupEntry[];
  /** Every leaf node id under this group, nested groups included. */
  nodeIds: string[];
}

export type StageGroupEntry = StageGroupLeaf | StageGroup;

export interface StageGroupHierarchy {
  /** Root-level entries, in first-seen node order. */
  entries: StageGroupEntry[];
  /** Every group, keyed by prefix. Empty for a flat workflow. */
  groups: Map<string, StageGroup>;
  /** Group prefixes containing each leaf node, outermost first. */
  groupPathByNode: Map<string, string[]>;
}

interface PrefixTrieNode {
  path: string;
  isNode: boolean;
  children: Map<string, PrefixTrieNode>;
}

/**
 * Derive the subworkflow group hierarchy from a graph's node ids.
 *
 * - A dotted prefix `p` is a group only when no node has the exact id `p`, so a
 *   hand-written quoted id like `"deploy.prod"` beside a `deploy` node stays a
 *   plain leaf.
 * - A namespace with a single child is flattened into its parent: the lone
 *   `implement.setup.setup` sits directly inside `implement`, never in a
 *   one-stage `implement.setup` group.
 * - A flat workflow yields no groups.
 */
export function deriveStageGroups(nodeIds: Iterable<string>): StageGroupHierarchy {
  const root: PrefixTrieNode = { path: "", isNode: false, children: new Map() };
  for (const nodeId of nodeIds) {
    if (!nodeId) continue;
    let cursor = root;
    for (const segment of nodeId.split(".")) {
      const path = cursor.path ? `${cursor.path}.${segment}` : segment;
      let next = cursor.children.get(segment);
      if (!next) {
        next = { path, isNode: false, children: new Map() };
        cursor.children.set(segment, next);
      }
      cursor = next;
    }
    cursor.isNode = true;
  }

  const build = (trie: PrefixTrieNode): StageGroupEntry[] => {
    const nested = [...trie.children.values()].flatMap(build);
    if (trie.isNode) {
      // A real node never becomes a group; anything under its id is hoisted.
      return [{ kind: "leaf", nodeId: trie.path }, ...nested];
    }
    if (nested.length >= 2) {
      return [
        {
          kind: "group",
          prefix: trie.path,
          label: trie.path,
          parentPrefix: null,
          children: nested,
          nodeIds: [],
        },
      ];
    }
    return nested;
  };

  const entries = [...root.children.values()].flatMap(build);
  const groups = new Map<string, StageGroup>();
  const groupPathByNode = new Map<string, string[]>();

  const finish = (entry: StageGroupEntry, parent: StageGroup | null, path: string[]): string[] => {
    if (entry.kind === "leaf") {
      groupPathByNode.set(entry.nodeId, path);
      return [entry.nodeId];
    }
    entry.parentPrefix = parent?.prefix ?? null;
    entry.label =
      parent && entry.prefix.startsWith(`${parent.prefix}.`)
        ? entry.prefix.slice(parent.prefix.length + 1)
        : entry.prefix;
    groups.set(entry.prefix, entry);
    const childPath = [...path, entry.prefix];
    entry.nodeIds = entry.children.flatMap((child) => finish(child, entry, childPath));
    return entry.nodeIds;
  };
  for (const entry of entries) finish(entry, null, []);

  return { entries, groups, groupPathByNode };
}

/**
 * The node ids a run's group hierarchy is derived from: the run spec's graph
 * nodes when the run state is loaded, plus every stage's node, so stages the
 * spec doesn't name (or a spec that hasn't loaded) still place.
 */
export function runGraphNodeIds(
  graphNodes: Readonly<Record<string, unknown>> | null | undefined,
  stages: readonly Stage[],
): string[] {
  const ids = new Set<string>(graphNodes ? Object.keys(graphNodes) : []);
  for (const stage of stages) ids.add(stage.nodeId);
  return [...ids];
}

/** Whether the run as a whole is still going, or how it ended. */
export type RunRollupOutcome = "active" | "succeeded" | "failed";

export interface StageGroupRollup {
  status: StageState;
  /** Stage executions inside the group, every visit counted. */
  stageCount: number;
  /** Stage executions inside the group that are in flight right now. */
  activeCount: number;
  /** Wall time from the group's first start to its end (or `now`), when known. */
  elapsedMs: number | null;
  /** The latest stage execution inside the group. */
  latestStageId: string | null;
}

const UNSTARTED_ROLLUP: StageGroupRollup = {
  status: StageState.PENDING,
  stageCount: 0,
  activeCount: 0,
  elapsedMs: null,
  latestStageId: null,
};

function startedMs(stage: Stage): number {
  return stage.startedAt ? Date.parse(stage.startedAt) : Number.NaN;
}

/**
 * Orders stages by start time, falling back to their position in the stage
 * list (which is execution order) when either start time is missing or tied.
 */
function stageOrdering(stages: readonly Stage[]) {
  const position = new Map<string, number>();
  stages.forEach((stage, index) => position.set(stage.id, index));
  return (a: Stage, b: Stage): boolean => {
    const ta = startedMs(a);
    const tb = startedMs(b);
    if (Number.isFinite(ta) && Number.isFinite(tb) && ta !== tb) return ta > tb;
    return (position.get(a.id) ?? 0) > (position.get(b.id) ?? 0);
  };
}

/**
 * When the caller doesn't know the run's lifecycle, read it off the stages:
 * anything in flight means active; otherwise every node ending well means the
 * run succeeded.
 */
export function inferRunOutcome(stages: readonly Stage[]): RunRollupOutcome {
  if (stages.some((stage) => IN_FLIGHT_STAGE_STATES.has(stage.status))) return "active";
  for (const { displayStatus } of aggregateGraphNodeStatus(stages).values()) {
    if (!SUCCEEDED_STAGE_STATES.has(displayStatus) && displayStatus !== StageState.SKIPPED) {
      return "failed";
    }
  }
  return "succeeded";
}

/**
 * Roll a group's stages up into one status, fix-loop safe.
 *
 * Works over the latest visit per inner node (`aggregateGraphNodeStatus`).
 * Precedence: `awaiting_input > running/retrying > failed > succeeded > pending`.
 * A failed node stops counting once any other stage in the group started after
 * it, so `implement.checks` stays active while `fixup` repairs a failed
 * `verify`. The group only reads `succeeded` once control has left it (a stage
 * outside started after its latest stage) or the run itself succeeded; while
 * the run is active and control is still inside, it reads `running`.
 */
export function rollupStageGroup(
  group: Pick<StageGroup, "nodeIds">,
  stages: readonly Stage[],
  options: { runOutcome?: RunRollupOutcome; now?: number } = {},
): StageGroupRollup {
  const members = new Set(group.nodeIds);
  const inner = stages.filter((stage) => members.has(stage.nodeId));
  if (inner.length === 0) return UNSTARTED_ROLLUP;

  const isLater = stageOrdering(stages);
  const stageById = new Map(inner.map((stage) => [stage.id, stage]));
  let latestInner = inner[0];
  for (const stage of inner) if (isLater(stage, latestInner)) latestInner = stage;

  const activeStages = inner.filter((stage) => ACTIVE_STAGE_STATES.has(stage.status));
  const runOutcome = options.runOutcome ?? inferRunOutcome(stages);
  const controlLeft = stages.some(
    (stage) => !members.has(stage.nodeId) && isLater(stage, latestInner),
  );

  const nodeStates = [...aggregateGraphNodeStatus(inner).values()].map(
    ({ displayStatus, latestStageId }) => ({
      status: displayStatus,
      stage: stageById.get(latestStageId)!,
    }),
  );
  const superseded = (stage: Stage) =>
    inner.some((other) => other.id !== stage.id && isLater(other, stage));

  let status: StageState;
  if (nodeStates.some((n) => n.status === StageState.AWAITING_INPUT)) {
    status = StageState.AWAITING_INPUT;
  } else if (nodeStates.some((n) => n.status === StageState.RUNNING)) {
    status = StageState.RUNNING;
  } else if (nodeStates.some((n) => n.status === StageState.RETRYING)) {
    status = StageState.RETRYING;
  } else {
    const live = nodeStates.filter(
      (n) =>
        !(
          (n.status === StageState.FAILED || n.status === StageState.CANCELLED) &&
          superseded(n.stage)
        ),
    );
    const allSucceeded = live.every(
      (n) => SUCCEEDED_STAGE_STATES.has(n.status) || n.status === StageState.SKIPPED,
    );
    if (live.some((n) => n.status === StageState.FAILED)) {
      status = StageState.FAILED;
    } else if (live.some((n) => n.status === StageState.CANCELLED)) {
      status = StageState.CANCELLED;
    } else if (allSucceeded && live.some((n) => SUCCEEDED_STAGE_STATES.has(n.status))) {
      if (controlLeft || runOutcome === "succeeded") {
        status = live.some((n) => n.status === StageState.PARTIALLY_SUCCEEDED)
          ? StageState.PARTIALLY_SUCCEEDED
          : StageState.SUCCEEDED;
      } else if (runOutcome === "active") {
        // Between two inner stages: control is still inside the group.
        status = StageState.RUNNING;
      } else {
        status = StageState.PENDING;
      }
    } else if (!controlLeft && runOutcome === "active" && live.some((n) => n.status !== StageState.PENDING)) {
      status = StageState.RUNNING;
    } else {
      status = StageState.PENDING;
    }
  }

  const starts = inner.map(startedMs).filter(Number.isFinite);
  let elapsedMs: number | null = null;
  if (starts.length > 0) {
    const start = Math.min(...starts);
    if (ACTIVE_STAGE_STATES.has(status)) {
      elapsedMs = Math.max(0, (options.now ?? Date.now()) - start);
    } else {
      const ends = inner
        .filter((stage) => stage.wallTimeMs != null)
        .map((stage) => startedMs(stage) + (stage.wallTimeMs ?? 0))
        .filter(Number.isFinite);
      if (ends.length > 0) elapsedMs = Math.max(0, Math.max(...ends) - start);
    }
  }

  return {
    status,
    stageCount: inner.length,
    activeCount: activeStages.length,
    elapsedMs,
    latestStageId: latestInner.id,
  };
}

/** Roll up every group in a hierarchy, keyed by prefix. */
export function rollupStageGroups(
  hierarchy: StageGroupHierarchy,
  stages: readonly Stage[],
  options: { runOutcome?: RunRollupOutcome; now?: number } = {},
): Map<string, StageGroupRollup> {
  const runOutcome = options.runOutcome ?? inferRunOutcome(stages);
  const result = new Map<string, StageGroupRollup>();
  for (const [prefix, group] of hierarchy.groups) {
    result.set(prefix, rollupStageGroup(group, stages, { ...options, runOutcome }));
  }
  return result;
}

/** Elapsed wall time for a group summary, whole seconds once past one second. */
export function formatGroupElapsed(elapsedMs: number | null): string | null {
  if (elapsedMs == null) return null;
  return elapsedMs < 1000 ? formatDurationMs(elapsedMs) : formatDurationSecs(Math.floor(elapsedMs / 1000));
}

/**
 * `"<N> stages · <elapsed>"`, led by `"<M> active"` when more than one inner
 * stage is in flight at once. There is deliberately no `done/total`
 * denominator: a fix loop or an untaken branch would make it lie.
 */
export function formatGroupSummary(rollup: StageGroupRollup): string {
  const parts: string[] = [];
  if (rollup.activeCount > 1) parts.push(`${rollup.activeCount} active`);
  parts.push(`${rollup.stageCount} ${plural(rollup.stageCount, "stage", "stages")}`);
  const elapsed = formatGroupElapsed(rollup.elapsedMs);
  if (elapsed) parts.push(elapsed);
  return parts.join(" · ");
}

// ---------------------------------------------------------------------------
// Sidebar grouping
// ---------------------------------------------------------------------------

export interface SidebarStageItem {
  kind: "stage";
  stage: Stage;
  /** Display label, with the enclosing group prefix trimmed off. */
  label: string;
}

export interface SidebarGroupItem {
  kind: "group";
  group: StageGroup;
  items: SidebarItem[];
}

export type SidebarItem = SidebarStageItem | SidebarGroupItem;

/**
 * A stage's sidebar label: its human-readable name, trimmed of the enclosing
 * group's prefix when the name is still the dotted node id.
 */
export function stageDisplayName(stage: Pick<Stage, "name">, groupPrefix: string | null): string {
  if (groupPrefix && stage.name.startsWith(`${groupPrefix}.`)) {
    return stage.name.slice(groupPrefix.length + 1);
  }
  return stage.name;
}

/**
 * Nest the sidebar's stages under their subworkflow groups. Stages keep their
 * execution order; each group sits where its first stage ran. A flat workflow
 * comes back as a flat list.
 */
export function groupStagesForSidebar(
  stages: readonly Stage[],
  hierarchy: StageGroupHierarchy,
): SidebarItem[] {
  const root: SidebarItem[] = [];
  const groupItems = new Map<string, SidebarGroupItem>();
  for (const stage of stages) {
    const path = hierarchy.groupPathByNode.get(stage.nodeId) ?? [];
    let container = root;
    let innermost: string | null = null;
    for (const prefix of path) {
      let item = groupItems.get(prefix);
      if (!item) {
        const group = hierarchy.groups.get(prefix);
        if (!group) break;
        item = { kind: "group", group, items: [] };
        groupItems.set(prefix, item);
        container.push(item);
      }
      container = item.items;
      innermost = prefix;
    }
    container.push({ kind: "stage", stage, label: stageDisplayName(stage, innermost) });
  }
  return root;
}

// ---------------------------------------------------------------------------
// Graph expansion
// ---------------------------------------------------------------------------

/** Add a group prefix (and every enclosing group) to the expanded set. */
export function expandGroupPrefix(
  expanded: readonly string[],
  prefix: string,
  hierarchy?: StageGroupHierarchy,
): string[] {
  const next = new Set(expanded);
  let cursor: string | null = prefix;
  while (cursor) {
    next.add(cursor);
    cursor = hierarchy?.groups.get(cursor)?.parentPrefix ?? null;
  }
  return [...next].sort();
}

/** Remove a group prefix and every expanded descendant of it. */
export function collapseGroupPrefix(expanded: readonly string[], prefix: string): string[] {
  return expanded.filter((p) => p !== prefix && !p.startsWith(`${prefix}.`));
}

/** The graph endpoint's `expand` value: sorted prefixes, or nothing when collapsed. */
export function graphExpandParam(expanded: readonly string[]): string | undefined {
  return expanded.length > 0 ? [...expanded].sort().join(",") : undefined;
}

/** A run lifecycle kind as a rollup outcome; undefined when the run isn't loaded. */
export function runRollupOutcome(kind: string | undefined): RunRollupOutcome | undefined {
  if (!kind) return undefined;
  if (kind === "succeeded") return "succeeded";
  if (kind === "failed" || kind === "dead" || kind === "removing") return "failed";
  return "active";
}
