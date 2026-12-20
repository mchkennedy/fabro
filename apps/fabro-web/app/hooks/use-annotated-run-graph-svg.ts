import { useEffectEvent, useLayoutEffect } from "react";
import type { StageState } from "@qltysh/fabro-api-client";

import { graphTheme } from "../lib/graph-theme";
import {
  SUCCEEDED_STAGE_STATES,
  aggregateGraphNodeStatus,
  type Stage,
  type StageGroup,
  type StageGroupHierarchy,
  type StageGroupRollup,
} from "../lib/stage-sidebar";

const HOVER_OPEN_DELAY_MS = 200;
const SVG_NS = "http://www.w3.org/2000/svg";
const SHAPE_SELECTOR = "ellipse, polygon, path";

export type RunGraphNodeHover =
  | { kind: "stage"; stage: Stage; rect: DOMRect }
  | { kind: "group"; group: StageGroup; rollup: StageGroupRollup; rect: DOMRect };

export type GraphGroupToggle = "expand" | "collapse";

/** What the hook hands back once a fresh SVG is on the page. */
export interface MountedRunGraph {
  svg: SVGSVGElement;
  markup: string;
  /**
   * Screen rect of a group as currently drawn: its expanded cluster, or its
   * collapsed node. Null when the SVG doesn't draw it that way.
   */
  findGroupRect: (prefix: string, as: "cluster" | "node") => DOMRect | null;
}

// ---------------------------------------------------------------------------
// Pure planning: which SVG element gets which treatment. No DOM here, so it can
// be unit-tested on its own.
// ---------------------------------------------------------------------------

/** Graph styling per the stage consistency matrix. */
export type GraphVisual = "awaiting" | "running" | "failed" | "completed";

export function graphVisualFor(status: StageState | undefined | null): GraphVisual | null {
  if (!status) return null;
  if (status === "awaiting_input") return "awaiting";
  if (status === "running" || status === "retrying") return "running";
  if (status === "failed") return "failed";
  if (SUCCEEDED_STAGE_STATES.has(status)) return "completed";
  return null;
}

export type GraphNodePlan =
  | { kind: "stage"; stageId: string; stage: Stage | undefined; visual: GraphVisual | null }
  | { kind: "group"; prefix: string; visual: GraphVisual | null }
  | { kind: "exit"; visual: GraphVisual | null }
  | { kind: "plain" };

export interface GraphClusterRef {
  /** The cluster `<g>`'s `id` attribute. */
  id: string | null;
  /** The cluster's `<title>` text. */
  title: string | null;
}

/** Graphviz-safe form of a prefix, as used in `subgraph cluster_<name>`. */
export function sanitizeClusterName(prefix: string): string {
  return prefix.replace(/[^A-Za-z0-9_]/g, "_");
}

/**
 * The group prefix an expanded cluster draws. Matches the cluster's
 * `id="cluster_<prefix>"` first, then its `cluster_<sanitized>` subgraph name.
 */
export function clusterGroupPrefix(
  cluster: GraphClusterRef,
  groups: StageGroupHierarchy["groups"],
): string | null {
  const names = [cluster.id, cluster.title]
    .filter((value): value is string => !!value && value.startsWith("cluster_"))
    .map((value) => value.slice("cluster_".length));
  for (const name of names) if (groups.has(name)) return name;
  for (const name of names) {
    for (const prefix of groups.keys()) {
      if (sanitizeClusterName(prefix) === name) return prefix;
    }
  }
  return null;
}

/** `a->b` / `a:port->b` / `a--b` edge titles to their endpoint node ids. */
export function parseEdgeTitle(title: string): [string, string] | null {
  const match = title.match(/^(.+?)(?:->|--)(.+)$/);
  if (!match) return null;
  const strip = (end: string) => end.trim().replace(/:[^:]*$/, "");
  return [strip(match[1]), strip(match[2])];
}

/**
 * Every graph id that counts as executed for edge highlighting: nodes with a
 * stage, collapsed groups with an inner stage, `start` once anything ran, and
 * `exit` once the run ended.
 */
export function executedGraphIds({
  stages,
  rollups,
  terminalOutcome,
}: {
  stages: readonly Stage[];
  rollups: ReadonlyMap<string, StageGroupRollup>;
  terminalOutcome: "succeeded" | "failed" | "dead" | null;
}): Set<string> {
  const ids = new Set<string>(stages.map((stage) => stage.nodeId));
  for (const [prefix, rollup] of rollups) if (rollup.stageCount > 0) ids.add(prefix);
  if (stages.length > 0) ids.add("start");
  if (terminalOutcome) ids.add("exit");
  return ids;
}

export function planGraphNode({
  dotId,
  aggregated,
  stageById,
  groups,
  rollups,
  terminalOutcome,
}: {
  dotId: string;
  aggregated: ReturnType<typeof aggregateGraphNodeStatus>;
  stageById: ReadonlyMap<string, Stage>;
  groups: StageGroupHierarchy["groups"];
  rollups: ReadonlyMap<string, StageGroupRollup>;
  terminalOutcome: "succeeded" | "failed" | "dead" | null;
}): GraphNodePlan {
  if (dotId === "exit" && terminalOutcome) {
    return { kind: "exit", visual: terminalOutcome === "succeeded" ? "completed" : "failed" };
  }
  const node = aggregated.get(dotId);
  if (node) {
    return {
      kind: "stage",
      stageId: node.latestStageId,
      stage: stageById.get(node.latestStageId),
      visual: graphVisualFor(node.displayStatus),
    };
  }
  if (groups.has(dotId)) {
    const rollup = rollups.get(dotId);
    return {
      kind: "group",
      prefix: dotId,
      visual: rollup && rollup.stageCount > 0 ? graphVisualFor(rollup.status) : null,
    };
  }
  return { kind: "plain" };
}

// ---------------------------------------------------------------------------
// DOM application
// ---------------------------------------------------------------------------

const VISUAL_COLORS: Record<GraphVisual, { fill: string; border: string; text: string; strokeWidth?: string }> = {
  awaiting: {
    fill: graphTheme.gateFill,
    border: graphTheme.gateBorder,
    text: graphTheme.gateText,
    strokeWidth: "2",
  },
  running: {
    fill: graphTheme.runningFill,
    border: graphTheme.runningBorder,
    text: graphTheme.runningText,
    strokeWidth: "2",
  },
  failed: { fill: graphTheme.failedFill, border: graphTheme.failedBorder, text: graphTheme.failedText },
  completed: {
    fill: graphTheme.completedFill,
    border: graphTheme.completedBorder,
    text: graphTheme.completedText,
  },
};

function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs: Record<string, string | number>,
): SVGElementTagNameMap[K] {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, String(value));
  return el;
}

function appendPulse(shape: Element) {
  const gt = graphTheme;
  const animations: Array<[string, string]> = [
    ["fill", `${gt.runningFill};${gt.runningPulseFill};${gt.runningFill}`],
    ["stroke", `${gt.runningBorder};${gt.runningPulseStroke};${gt.runningBorder}`],
    ["stroke-width", "2;3.5;2"],
  ];
  for (const [attributeName, values] of animations) {
    shape.appendChild(
      svgEl("animate", { attributeName, values, dur: "1.5s", repeatCount: "indefinite" }),
    );
  }
}

/** Paint a node's shapes and labels for a visual state; running pulses. */
function paintNode(group: Element, visual: GraphVisual) {
  const colors = VISUAL_COLORS[visual];
  for (const shape of group.querySelectorAll(SHAPE_SELECTOR)) {
    shape.setAttribute("fill", colors.fill);
    shape.setAttribute("stroke", colors.border);
    if (colors.strokeWidth) shape.setAttribute("stroke-width", colors.strokeWidth);
    if (visual === "running") appendPulse(shape);
  }
  for (const text of group.querySelectorAll("text")) text.setAttribute("fill", colors.text);
}

function safeBBox(el: SVGGraphicsElement): DOMRect | null {
  try {
    const box = el.getBBox();
    return box.width > 0 || box.height > 0 ? box : null;
  } catch {
    return null;
  }
}

/** A small round badge (`+` / `−`) pinned to a box's top-right corner. */
function cornerBadge(box: DOMRect, glyph: string, stroke: string, className: string): SVGGElement {
  const cx = box.x + box.width - 2;
  const cy = box.y + 2;
  const badge = svgEl("g", { class: className });
  badge.appendChild(
    svgEl("circle", { cx, cy, r: 7, fill: graphTheme.nodeFill, stroke, "stroke-width": 1.25 }),
  );
  const text = svgEl("text", {
    x: cx,
    y: cy + 3.5,
    "text-anchor": "middle",
    "font-size": 11,
    "font-weight": 600,
    fill: stroke,
  });
  text.textContent = glyph;
  badge.appendChild(text);
  return badge;
}

/**
 * Synchronizes Graphviz SVG markup with imperative DOM annotations, animation
 * nodes, and pointer listeners: stage and group status styling, collapsed
 * subworkflow nodes that expand on click, expanded clusters with a collapse
 * chip, and traversed edges. Runs as a layout effect so a caller can re-anchor
 * the viewport (`onSvgMounted`) before the new SVG paints. Timers and DOM
 * listeners are cleaned up before resubscribe and on unmount.
 */
export function useAnnotatedRunGraphSvg({
  graphSvg,
  groupRollups,
  groups,
  innerRef,
  onGroupToggle,
  onHoverChange,
  onStageClick,
  onSvgMounted,
  stages,
  svgRef,
  terminalOutcome,
}: {
  graphSvg: string | null | undefined;
  /** Rolled-up status per group prefix (no ticking elapsed needed here). */
  groupRollups?: ReadonlyMap<string, StageGroupRollup>;
  groups?: StageGroupHierarchy;
  innerRef: { current: HTMLDivElement | null };
  onGroupToggle?: (prefix: string, action: GraphGroupToggle, rect: DOMRect) => void;
  onHoverChange: (hover: RunGraphNodeHover | null) => void;
  onStageClick: (stageId: string) => void;
  onSvgMounted?: (mounted: MountedRunGraph) => void;
  stages: Stage[];
  svgRef: { current: SVGSVGElement | null };
  terminalOutcome: "succeeded" | "failed" | "dead" | null;
}) {
  const hoverChanged = useEffectEvent((hover: RunGraphNodeHover | null) => onHoverChange(hover));
  const stageClicked = useEffectEvent((stageId: string) => onStageClick(stageId));
  const groupToggled = useEffectEvent(
    (prefix: string, action: GraphGroupToggle, rect: DOMRect) => onGroupToggle?.(prefix, action, rect),
  );
  const svgMounted = useEffectEvent((mounted: MountedRunGraph) => onSvgMounted?.(mounted));

  useLayoutEffect(() => {
    const inner = innerRef.current;
    if (!inner || !graphSvg) return;

    inner.innerHTML = graphSvg;
    const svg = inner.querySelector("svg");
    if (!svg) return;
    svgRef.current = svg;

    const groupMap = groups?.groups ?? new Map<string, StageGroup>();
    const rollups = groupRollups ?? new Map<string, StageGroupRollup>();
    const stageById = new Map<string, Stage>();
    for (const stage of stages) stageById.set(stage.id, stage);
    const aggregated = aggregateGraphNodeStatus(stages);
    const executed = executedGraphIds({ stages, rollups, terminalOutcome });

    let openTimer: ReturnType<typeof setTimeout> | null = null;
    const clearOpenTimer = () => {
      if (openTimer !== null) {
        clearTimeout(openTimer);
        openTimer = null;
      }
    };
    const listeners: Array<{ target: Element; type: string; listener: EventListener }> = [];
    const addListener = (target: Element, type: string, listener: EventListener) => {
      target.addEventListener(type, listener);
      listeners.push({ target, type, listener });
    };
    const hoverWith = (target: Element, hover: (rect: DOMRect) => RunGraphNodeHover) => {
      addListener(target, "mouseenter", () => {
        clearOpenTimer();
        openTimer = setTimeout(() => {
          openTimer = null;
          hoverChanged(hover(target.getBoundingClientRect()));
        }, HOVER_OPEN_DELAY_MS);
      });
      addListener(target, "mouseleave", () => {
        clearOpenTimer();
        hoverChanged(null);
      });
    };

    const collapsedNodes = new Map<string, SVGGElement>();
    for (const group of svg.querySelectorAll<SVGGElement>(".node")) {
      const dotId = group.querySelector("title")?.textContent?.trim();
      if (!dotId) continue;
      const plan = planGraphNode({
        dotId,
        aggregated,
        stageById,
        groups: groupMap,
        rollups,
        terminalOutcome,
      });

      if (plan.kind !== "plain" && plan.visual) paintNode(group, plan.visual);

      if (plan.kind === "stage") {
        group.style.cursor = "pointer";
        addListener(group, "click", () => stageClicked(plan.stageId));
        const stage = plan.stage;
        if (stage) hoverWith(group, (rect) => ({ kind: "stage", stage, rect }));
      } else if (plan.kind === "group") {
        const groupInfo = groupMap.get(plan.prefix)!;
        collapsedNodes.set(plan.prefix, group);
        group.style.cursor = "pointer";
        group.classList.add("subworkflow-collapsed");
        group.setAttribute("role", "button");
        group.setAttribute("aria-label", `Expand ${groupInfo.label}`);
        addListener(group, "click", () => {
          clearOpenTimer();
          hoverChanged(null);
          groupToggled(plan.prefix, "expand", group.getBoundingClientRect());
        });
        hoverWith(group, (rect) => ({
          kind: "group",
          group: groupInfo,
          rollup: rollups.get(plan.prefix) ?? {
            status: "pending",
            stageCount: 0,
            activeCount: 0,
            elapsedMs: null,
            latestStageId: null,
          },
          rect,
        }));
        const box = safeBBox(group);
        if (box) {
          const stroke = plan.visual ? VISUAL_COLORS[plan.visual].border : graphTheme.fontcolor;
          const badge = cornerBadge(box, "+", stroke, "graph-expand-affordance");
          badge.setAttribute("pointer-events", "none");
          group.appendChild(badge);
        }
      }
    }

    const clusters = new Map<string, SVGGElement>();
    for (const cluster of svg.querySelectorAll<SVGGElement>(".cluster")) {
      const prefix = clusterGroupPrefix(
        {
          id: cluster.getAttribute("id"),
          title: cluster.querySelector(":scope > title")?.textContent?.trim() ?? null,
        },
        groupMap,
      );
      if (!prefix) continue;
      clusters.set(prefix, cluster);
      const groupInfo = groupMap.get(prefix)!;
      const rollup = rollups.get(prefix);
      const visual = rollup && rollup.stageCount > 0 ? graphVisualFor(rollup.status) : null;
      const colors = visual ? VISUAL_COLORS[visual] : null;
      const outline = cluster.querySelector<SVGGraphicsElement>(":scope > polygon, :scope > path");
      if (outline && colors) {
        outline.setAttribute("stroke", colors.border);
        outline.setAttribute("stroke-width", colors.strokeWidth ?? "1.5");
      }
      if (colors) {
        for (const text of cluster.querySelectorAll(":scope > text")) text.setAttribute("fill", colors.text);
      }
      const box = outline ? safeBBox(outline) : null;
      if (box) {
        const chip = cornerBadge(
          box,
          "−",
          colors?.border ?? graphTheme.fontcolor,
          "graph-collapse-chip",
        );
        chip.setAttribute("role", "button");
        chip.setAttribute("aria-label", `Collapse ${groupInfo.label}`);
        chip.style.cursor = "pointer";
        addListener(chip, "click", (event) => {
          event.stopPropagation();
          groupToggled(prefix, "collapse", cluster.getBoundingClientRect());
        });
        cluster.appendChild(chip);
      }
    }

    for (const edge of svg.querySelectorAll(".edge")) {
      const ends = parseEdgeTitle(edge.querySelector("title")?.textContent?.trim() ?? "");
      if (!ends || !executed.has(ends[0]) || !executed.has(ends[1])) continue;
      edge.classList.add("edge-traversed");
      for (const path of edge.querySelectorAll("path")) {
        path.setAttribute("stroke", graphTheme.completedBorder);
        path.setAttribute("stroke-width", "1.5");
      }
      for (const head of edge.querySelectorAll("polygon")) {
        head.setAttribute("stroke", graphTheme.completedBorder);
        head.setAttribute("fill", graphTheme.completedBorder);
      }
    }

    svgMounted({
      svg,
      markup: graphSvg,
      findGroupRect: (prefix, as) => {
        const el = as === "cluster" ? clusters.get(prefix) : collapsedNodes.get(prefix);
        return el ? el.getBoundingClientRect() : null;
      },
    });

    return () => {
      clearOpenTimer();
      for (const { target, type, listener } of listeners) {
        target.removeEventListener(type, listener);
      }
      hoverChanged(null);
    };
  }, [graphSvg, groupRollups, groups, innerRef, stages, svgRef, terminalOutcome]);
}
