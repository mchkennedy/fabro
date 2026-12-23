import { useCallback, useMemo, useRef, useState } from "react";
import { useNavigate, useParams } from "react-router";
import { stagePath } from "../lib/stage-routes";
import { ApiError } from "../lib/api-client";
import { useAuthMe, useRun, useRunGraph, useRunGraphSource, useRunStages, useRunState } from "../lib/queries";
import { AcpFallbackNotice } from "../components/acp-fallback-notice";
import { FloatingTooltip } from "../components/floating-tooltip";
import { RunSummaryPanel } from "../components/run-summary-panel";
import { StagePopover } from "../components/stage-popover";
import { StageSidebar } from "../components/stage-sidebar";
import { clampZoom, wheelZoomFactor, zoomAtPoint } from "../lib/graph-viewport";
import { useElementEvent } from "../hooks/effects";
import { useRememberedGraphView } from "../hooks/use-remembered-graph-view";
import { GraphToolbar } from "../components/graph-toolbar";
import { EmptyState, ErrorState } from "../components/state";
import {
  ACTIVE_STAGE_STATES,
  collapseGroupPrefix,
  deriveStageGroups,
  expandGroupPrefix,
  formatGroupSummary,
  graphExpandParam,
  mapRunStagesToSidebarStages,
  rollupStageGroup,
  rollupStageGroups,
  runGraphNodeIds,
  runRollupOutcome,
  stageStatusLabel,
  stageStatusTone,
  type RunRollupOutcome,
  type Stage,
  type StageGroup,
} from "../lib/stage-sidebar";
import { useTickingNow } from "../lib/time";
import {
  useAnnotatedRunGraphSvg,
  type GraphGroupToggle,
  type MountedRunGraph,
  type RunGraphNodeHover,
} from "../hooks/use-annotated-run-graph-svg";

export const handle = { wide: true, fullHeight: true };

type Direction = "LR" | "TB";

// Mirrors fabro-graphviz's RANKDIR_RE (lib/components/fabro-graphviz/src/render.rs) —
// keep the accepted `rankdir=` syntax in sync with that regex.
const RANKDIR_RE = /rankdir\s*=\s*(\w+)/;

function parseSourceDirection(source: string | undefined): Direction | undefined {
  const value = source?.match(RANKDIR_RE)?.[1];
  return value === "LR" || value === "TB" ? value : undefined;
}

// Non-passive so the wheel handler can call preventDefault on the browser's own ⌘-zoom.
// Kept at module scope for a stable identity, since the effect resubscribes when its
// options object changes.
const WHEEL_LISTENER_OPTS: AddEventListenerOptions = { passive: false };

// Pointer-downs on these start no pan: they are click targets of their own.
const PAN_EXCLUDED_SELECTOR = "button, .node, .cluster";

type ScreenRect = Pick<DOMRect, "left" | "top" | "width" | "height">;

/**
 * Pan delta that keeps a group anchored on screen while it swaps between its
 * collapsed node and its expanded cluster. Left-to-right graphs hold the left
 * edge and vertical center; top-to-bottom graphs hold the top edge and
 * horizontal center. The graph's `translate()` runs before `scale()`, so the
 * screen-space delta adds straight onto `pan` at the same zoom.
 */
export function anchorPanShift(
  before: ScreenRect,
  after: ScreenRect,
  direction: Direction,
): { x: number; y: number } {
  if (direction === "LR") {
    return {
      x: before.left - after.left,
      y: before.top + before.height / 2 - (after.top + after.height / 2),
    };
  }
  return {
    x: before.left + before.width / 2 - (after.left + after.width / 2),
    y: before.top - after.top,
  };
}

const EXPANDED_STORAGE_PREFIX = "fabro:run-graph-expanded:";

function loadExpandedPrefixes(runId: string | undefined): string[] {
  if (!runId || typeof window === "undefined") return [];
  try {
    const raw = window.sessionStorage.getItem(`${EXPANDED_STORAGE_PREFIX}${runId}`);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((p): p is string => typeof p === "string") : [];
  } catch {
    return [];
  }
}

function storeExpandedPrefixes(runId: string | undefined, prefixes: readonly string[]) {
  if (!runId || typeof window === "undefined") return;
  try {
    const key = `${EXPANDED_STORAGE_PREFIX}${runId}`;
    if (prefixes.length === 0) window.sessionStorage.removeItem(key);
    else window.sessionStorage.setItem(key, JSON.stringify(prefixes));
  } catch {
    // sessionStorage unavailable (private mode, sandboxed iframe): expansion
    // just doesn't survive a remount.
  }
}

/**
 * The run graph's expanded subworkflow prefixes, kept per run in
 * sessionStorage. Writes happen on the setter (the click path), never in an
 * effect; a route-param change rebinds to that run's stored set during render.
 */
function useExpandedGraphPrefixes(
  runId: string | undefined,
): [string[], (next: string[]) => void] {
  const [state, setState] = useState(() => ({ runId, prefixes: loadExpandedPrefixes(runId) }));
  let current = state;
  if (state.runId !== runId) {
    current = { runId, prefixes: loadExpandedPrefixes(runId) };
    setState(current);
  }
  const setPrefixes = useCallback(
    (next: string[]) => {
      storeExpandedPrefixes(runId, next);
      setState({ runId, prefixes: next });
    },
    [runId],
  );
  return [current.prefixes, setPrefixes];
}

type PendingGraphSwap =
  | { kind: "anchor"; prefix: string; as: "cluster" | "node"; rect: ScreenRect; fromMarkup: string }
  | { kind: "fit"; fromMarkup: string };

/** Non-interactive hover summary for a collapsed subworkflow node. */
function GroupRollupPopover({
  group,
  stages,
  runOutcome,
}: {
  group: StageGroup;
  stages: Stage[];
  runOutcome: RunRollupOutcome | undefined;
}) {
  const live = stages.some(
    (stage) => group.nodeIds.includes(stage.nodeId) && ACTIVE_STAGE_STATES.has(stage.status),
  );
  const now = useTickingNow(live);
  const rollup = rollupStageGroup(group, stages, { runOutcome, now });
  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-3">
        <span className="truncate font-medium text-fg">{group.label}</span>
        <span
          className={`inline-flex shrink-0 items-center rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider ${stageStatusTone(rollup.status)}`}
        >
          {rollup.stageCount > 0 ? stageStatusLabel(rollup.status) : "Not started"}
        </span>
      </div>
      <p className="font-mono text-[11px] tabular-nums text-fg-muted">
        {rollup.stageCount > 0
          ? formatGroupSummary(rollup)
          : `${group.nodeIds.length} nodes`}
      </p>
      <p className="text-[11px] text-fg-muted">Click to expand</p>
    </div>
  );
}

export default function RunOverview() {
  const { id } = useParams();
  const [direction, setDirection] = useState<Direction | undefined>(undefined);
  const sourceQuery = useRunGraphSource(id, direction === undefined);
  const activeDirection = direction ?? parseSourceDirection(sourceQuery.data ?? undefined) ?? "TB";
  const stagesQuery = useRunStages(id);
  const [expandedPrefixes, setExpandedPrefixes] = useExpandedGraphPrefixes(id);
  const graphQuery = useRunGraph(id, direction, graphExpandParam(expandedPrefixes));
  const runQuery = useRun(id);
  const authQuery = useAuthMe();
  const runStateQuery = useRunState(id);
  const stages = useMemo(
    () => mapRunStagesToSidebarStages(stagesQuery.data),
    [stagesQuery.data],
  );
  const graphNodes = runStateQuery.data?.spec?.graph?.nodes;
  // Keyed on the id list so the hierarchy keeps its identity across stage refetches.
  const nodeIdsKey = runGraphNodeIds(graphNodes, stages).join("\n");
  const groups = useMemo(
    () => deriveStageGroups(nodeIdsKey ? nodeIdsKey.split("\n") : []),
    [nodeIdsKey],
  );
  const runOutcome = runRollupOutcome(runQuery.data?.lifecycle.status.kind);
  const groupRollups = useMemo(
    () => rollupStageGroups(groups, stages, { runOutcome }),
    [groups, stages, runOutcome],
  );
  const groupPrefixes = useMemo(() => [...groups.groups.keys()].sort(), [groups]);
  const graphSvg = graphQuery.data;
  const graphErrorDescription =
    graphQuery.error instanceof ApiError
      ? graphQuery.error.message
      : graphQuery.error
        ? "The graph render request failed."
        : undefined;
  const apiStatus = runQuery.data?.lifecycle.status;
  const terminalOutcome: "succeeded" | "failed" | "dead" | null =
    apiStatus?.kind === "succeeded" ||
    apiStatus?.kind === "failed" ||
    apiStatus?.kind === "dead"
      ? apiStatus.kind
      : null;
  const containerRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const navigate = useNavigate();
  const [viewTB, setViewTB] = useRememberedGraphView(id ? `${id}-TB` : undefined);
  const [viewLR, setViewLR] = useRememberedGraphView(id ? `${id}-LR` : undefined);
  const view = activeDirection === "LR" ? viewLR : viewTB;
  const setView = activeDirection === "LR" ? setViewLR : setViewTB;
  const dragState = useRef<{ startX: number; startY: number; startPanX: number; startPanY: number } | null>(null);
  const [hoveredNode, setHoveredNode] = useState<RunGraphNodeHover | null>(null);
  // Set on an expand/collapse click; resolved once the re-rendered SVG mounts.
  const pendingSwap = useRef<PendingGraphSwap | null>(null);

  const openStage = useCallback(
    (stageId: string) => {
      if (id) navigate(stagePath(id, stageId));
    },
    [id, navigate],
  );

  const toggleGroup = useCallback(
    (prefix: string, action: GraphGroupToggle, rect: DOMRect) => {
      if (graphSvg) {
        pendingSwap.current = {
          kind: "anchor",
          prefix,
          as: action === "expand" ? "cluster" : "node",
          rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
          fromMarkup: graphSvg,
        };
      }
      setExpandedPrefixes(
        action === "expand"
          ? expandGroupPrefix(expandedPrefixes, prefix, groups)
          : collapseGroupPrefix(expandedPrefixes, prefix),
      );
    },
    [expandedPrefixes, graphSvg, groups, setExpandedPrefixes],
  );

  const allExpanded =
    groupPrefixes.length > 0 && groupPrefixes.every((prefix) => expandedPrefixes.includes(prefix));
  const toggleAllGroups = useCallback(() => {
    if (graphSvg) pendingSwap.current = { kind: "fit", fromMarkup: graphSvg };
    setExpandedPrefixes(allExpanded ? [] : groupPrefixes);
  }, [allExpanded, graphSvg, groupPrefixes, setExpandedPrefixes]);

  const onPointerDown = useCallback((e: React.PointerEvent) => {
    if (e.target instanceof Element && e.target.closest(PAN_EXCLUDED_SELECTOR)) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    dragState.current = { startX: e.clientX, startY: e.clientY, startPanX: view.pan.x, startPanY: view.pan.y };
  }, [view.pan]);

  const onPointerMove = useCallback((e: React.PointerEvent) => {
    const drag = dragState.current;
    if (!drag) return;
    setView((v) => ({
      ...v,
      pan: {
        x: drag.startPanX + e.clientX - drag.startX,
        y: drag.startPanY + e.clientY - drag.startY,
      },
    }));
  }, [setView]);

  const onPointerUp = useCallback(() => {
    dragState.current = null;
  }, []);

  // Two-finger scroll pans; ⌘/Ctrl + scroll (and trackpad pinch, which arrives as
  // ctrl+wheel) zooms anchored at the cursor. Native listener so preventDefault sticks.
  const onWheel = useCallback((e: WheelEvent) => {
    const el = containerRef.current;
    if (!el) return;
    e.preventDefault();
    if (e.ctrlKey || e.metaKey) {
      const r = el.getBoundingClientRect();
      const cursor = { x: e.clientX - (r.left + r.width / 2), y: e.clientY - (r.top + r.height / 2) };
      setView((v) => zoomAtPoint(v, wheelZoomFactor(e.deltaY), cursor, activeDirection));
    } else {
      setView((v) => ({ ...v, pan: { x: v.pan.x - e.deltaX, y: v.pan.y - e.deltaY } }));
    }
  }, [activeDirection, setView]);
  // The container only exists once the graph has loaded, so gate the listener on
  // graphSvg. The effect then re-runs and binds once the container is on the page.
  useElementEvent(containerRef, "wheel", onWheel, WHEEL_LISTENER_OPTS, Boolean(graphSvg));

  const fitToWindow = useCallback(() => {
    const svg = svgRef.current;
    const container = containerRef.current;
    if (!svg || !container) return;

    const svgW = svg.viewBox.baseVal.width || svg.getBoundingClientRect().width;
    const svgH = svg.viewBox.baseVal.height || svg.getBoundingClientRect().height;
    const padPx = 48;
    const containerW = container.clientWidth - padPx;
    const containerH = container.clientHeight - padPx;

    const fitPct = Math.min(containerW / svgW, containerH / svgH) * 100;
    setView({ zoom: clampZoom(fitPct, activeDirection), pan: { x: 0, y: 0 } });
  }, [activeDirection, setView]);

  const onSvgMounted = useCallback(
    ({ markup, findGroupRect }: MountedRunGraph) => {
      const pending = pendingSwap.current;
      // Re-annotations of the same SVG (stage updates) leave the swap pending.
      if (!pending || pending.fromMarkup === markup) return;
      pendingSwap.current = null;
      if (pending.kind === "fit") {
        fitToWindow();
        return;
      }
      const after = findGroupRect(pending.prefix, pending.as);
      if (!after) return;
      const shift = anchorPanShift(pending.rect, after, activeDirection);
      if (shift.x === 0 && shift.y === 0) return;
      setView((v) => ({ ...v, pan: { x: v.pan.x + shift.x, y: v.pan.y + shift.y } }));
    },
    [activeDirection, fitToWindow, setView],
  );

  useAnnotatedRunGraphSvg({
    graphSvg,
    groupRollups,
    groups,
    innerRef,
    onGroupToggle: toggleGroup,
    onHoverChange: setHoveredNode,
    onStageClick:  openStage,
    onSvgMounted,
    stages,
    svgRef,
    terminalOutcome,
  });

  return (
    <div className="flex min-h-0 flex-1 gap-6">
      <div className="min-h-0 shrink-0 overflow-y-auto overflow-x-hidden pb-[var(--fabro-interview-dock-clearance,0px)]">
        <StageSidebar
          stages={stages}
          runId={id!}
          graphNodeIds={graphNodes ? Object.keys(graphNodes) : undefined}
          runOutcome={runOutcome}
        />
      </div>

      <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-4 pb-[var(--fabro-interview-dock-clearance,0px)]">
        <div className="shrink-0">
          <RunSummaryPanel runId={id!} />
        </div>
        <AcpFallbackNotice
          stages={stages}
          actingLogin={runQuery.data?.acting_user?.login ?? null}
          viewerLogin={authQuery.data?.user.login ?? null}
        />
        {graphSvg === undefined && graphQuery.isLoading ? (
          <div className="flex-1" />
        ) : graphSvg ? (
          <div className="graph-svg relative flex min-h-0 flex-1 flex-col rounded-md border border-line bg-panel-alt">
            <GraphToolbar
              direction={activeDirection}
              setDirection={setDirection}
              fitToWindow={fitToWindow}
              zoom={view.zoom}
              onZoomBy={(factor) => setView((v) => zoomAtPoint(v, factor, undefined, activeDirection))}
            />
            {groupPrefixes.length > 0 && (
              <div
                role="toolbar"
                aria-label="Subworkflow controls"
                className="absolute left-3 top-3 z-10 flex items-center rounded-md border border-line bg-panel p-0.5"
              >
                <button
                  type="button"
                  onClick={toggleAllGroups}
                  title={allExpanded ? "Collapse every subworkflow" : "Expand every subworkflow"}
                  className="flex h-7 items-center rounded px-2 text-xs text-fg-muted transition-colors hover:bg-overlay hover:text-fg-3 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-teal-500"
                >
                  {allExpanded ? "Collapse all" : "Expand all"}
                </button>
              </div>
            )}

            <div
              ref={containerRef}
              className="min-h-0 flex-1 touch-none overflow-hidden overscroll-contain p-6"
              style={{ cursor: dragState.current ? "grabbing" : "grab" }}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
            >
              <div
                ref={innerRef}
                className="flex h-full items-center justify-center [&_svg]:mx-auto [&_svg]:block"
                style={{ transform: `translate(${view.pan.x}px, ${view.pan.y}px) scale(${view.zoom / 100})`, transformOrigin: "center center" }}
              />
            </div>
          </div>
        ) : graphQuery.error ? (
          <ErrorState
            title="Couldn't render workflow graph"
            description={graphErrorDescription}
            onRetry={() => void graphQuery.mutate()}
          />
        ) : (
          <EmptyState
            title="No workflow graph"
            description="This run doesn't have a renderable graph yet."
          />
        )}
      </div>
      {hoveredNode && (
        <FloatingTooltip
          rect={hoveredNode.rect}
          placement="top"
          className="max-w-[18rem] rounded-lg bg-panel p-3 text-xs text-fg-2 shadow-xl outline-1 -outline-offset-1 outline-line-strong"
        >
          {hoveredNode.kind === "stage" ? (
            <StagePopover
              runId={id!}
              stage={hoveredNode.stage}
              duration={hoveredNode.stage.duration}
            />
          ) : (
            <GroupRollupPopover
              group={hoveredNode.group}
              stages={stages}
              runOutcome={runOutcome}
            />
          )}
        </FloatingTooltip>
      )}
    </div>
  );
}
