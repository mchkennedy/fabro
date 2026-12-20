import { type ComponentType, type ReactNode, useCallback, useMemo, useState } from "react";
import { Link } from "react-router";
import type { StageState } from "@qltysh/fabro-api-client";
import {
  ArrowPathIcon,
  ChatBubbleLeftEllipsisIcon,
  CheckCircleIcon,
  ExclamationCircleIcon,
  NoSymbolIcon,
  PauseCircleIcon,
  XCircleIcon,
} from "@heroicons/react/24/solid";
import {
  Bars3BottomLeftIcon,
  BoltIcon,
  ChevronDoubleLeftIcon,
  ChevronRightIcon,
  ChevronDoubleRightIcon,
  DocumentTextIcon,
  MapIcon,
  PaperClipIcon,
} from "@heroicons/react/24/outline";
import { stagePath } from "../lib/stage-routes";
import { formatDurationSecs } from "../lib/format";
import {
  ACTIVE_STAGE_STATES,
  SPINNING_STAGE_STATES,
  deriveStageGroups,
  formatGroupElapsed,
  formatGroupSummary,
  groupStagesForSidebar,
  rollupStageGroups,
  stageStatusLabel,
  type RunRollupOutcome,
  type SidebarItem,
  type Stage,
  type StageGroupRollup,
} from "../lib/stage-sidebar";
import { elapsedSecsSince, useTickingNow } from "../lib/time";
import { HoverCard } from "./ui";
import { StagePopover } from "./stage-popover";

export type { Stage };

const statusConfig: Record<StageState, { icon: ComponentType<{ className?: string }>; color: string }> = {
  pending: { icon: PauseCircleIcon, color: "text-fg-muted" },
  running: { icon: ArrowPathIcon, color: "text-teal-500" },
  retrying: { icon: ArrowPathIcon, color: "text-amber" },
  awaiting_input: { icon: ChatBubbleLeftEllipsisIcon, color: "text-amber" },
  succeeded: { icon: CheckCircleIcon, color: "text-mint" },
  partially_succeeded: { icon: ExclamationCircleIcon, color: "text-amber" },
  failed: { icon: XCircleIcon, color: "text-coral" },
  skipped: { icon: PauseCircleIcon, color: "text-fg-muted" },
  cancelled: { icon: NoSymbolIcon, color: "text-fg-muted" },
};

const COLLAPSED_STORAGE_KEY = "fabro:stage-sidebar-collapsed";

/** Read the persisted collapsed preference; defaults to expanded. */
function loadStoredCollapsed(): boolean {
  if (typeof window === "undefined") return false;
  try {
    return window.localStorage.getItem(COLLAPSED_STORAGE_KEY) === "1";
  } catch {
    // localStorage not available (e.g. sandboxed iframe)
    return false;
  }
}

function persistCollapsed(collapsed: boolean) {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(COLLAPSED_STORAGE_KEY, collapsed ? "1" : "0");
  } catch {
    // non-fatal
  }
}

interface SidebarRowProps {
  to: string;
  icon: ComponentType<{ className?: string }>;
  iconClass: string;
  label: string;
  /** Right-aligned text (e.g. stage duration); hidden when collapsed. */
  trailing?: string;
  active: boolean;
  collapsed: boolean;
  /** Spin the icon to signal an in-flight stage. */
  spin?: boolean;
  /** Rich popover shown on hover/focus; supersedes the collapsed-mode title. */
  popover?: ReactNode;
  /** Small badge after the label, e.g. a `×2` visit count. */
  badge?: string;
  /** Nesting depth under subworkflow groups; indents the row. */
  depth?: number;
}

const ROW_INDENT_REM = 0.75;

/** A single sidebar link. The icon stays visible when collapsed; the label
 * becomes screen-reader-only and a `title` tooltip stands in for sighted users. */
function SidebarRow({
  to,
  icon: Icon,
  iconClass,
  label,
  trailing,
  active,
  collapsed,
  spin,
  popover,
  badge,
  depth = 0,
}: SidebarRowProps) {
  const link = (
    <Link
      to={to}
      title={popover || !collapsed ? undefined : badge ? `${label} ${badge}` : label}
      style={!collapsed && depth > 0 ? { paddingLeft: `${0.5 + depth * ROW_INDENT_REM}rem` } : undefined}
      className={`flex items-center rounded-md py-1.5 text-sm transition-colors ${
        collapsed ? "mx-1 justify-center" : "gap-2 px-2"
      } ${active ? "bg-overlay text-fg" : "text-fg-3 hover:bg-overlay hover:text-fg"}`}
    >
      <Icon className={`size-4 shrink-0 ${iconClass} ${spin ? "animate-spin" : ""}`} />
      <span className={collapsed ? "sr-only" : "min-w-0 flex-1 truncate"}>
        {label}
        {badge && (
          <span className="ml-1.5 rounded bg-overlay-strong px-1 py-px font-mono text-[10px] tabular-nums text-fg-muted">
            {badge}
          </span>
        )}
      </span>
      {trailing != null && !collapsed && (
        <span className="shrink-0 font-mono text-xs tabular-nums text-fg-muted">{trailing}</span>
      )}
    </Link>
  );

  return (
    <li>
      {popover ? (
        <HoverCard openDelay={200} className="block" content={popover}>
          {link}
        </HoverCard>
      ) : (
        link
      )}
    </li>
  );
}

/** Section heading. When a `toggle` is given it sits inline with the heading
 * (or stands alone, centered, when collapsed) rather than on its own row. */
function SectionHeading({
  title,
  collapsed,
  toggle,
}: {
  title: string;
  collapsed: boolean;
  toggle?: ReactNode;
}) {
  if (collapsed) {
    return (
      <>
        <h3 className="sr-only">{title}</h3>
        {toggle && <div className="flex h-7 items-center justify-center">{toggle}</div>}
      </>
    );
  }
  return (
    <div className="flex h-7 items-center justify-between">
      <h3 className="px-2 text-xs font-medium uppercase tracking-wider text-fg-muted">{title}</h3>
      {toggle}
    </div>
  );
}

/** Collapsible subworkflow group header: rolled-up status, name, elapsed. */
function GroupHeaderRow({
  label,
  rollup,
  open,
  depth,
  onToggle,
}: {
  label: string;
  rollup: StageGroupRollup;
  open: boolean;
  depth: number;
  onToggle: () => void;
}) {
  const config = statusConfig[rollup.status];
  const Icon = config.icon;
  const summary = formatGroupSummary(rollup);
  return (
    <li>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        title={`${label} · ${stageStatusLabel(rollup.status)} · ${summary}`}
        style={depth > 0 ? { paddingLeft: `${0.5 + depth * ROW_INDENT_REM}rem` } : undefined}
        className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-fg-3 transition-colors hover:bg-overlay hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-teal-500"
      >
        <Icon
          className={`size-4 shrink-0 ${config.color} ${
            SPINNING_STAGE_STATES.has(rollup.status) ? "animate-spin" : ""
          }`}
        />
        <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
        <span className="shrink-0 font-mono text-xs tabular-nums text-fg-muted">
          {formatGroupElapsed(rollup.elapsedMs) ?? "--"}
        </span>
        <ChevronRightIcon
          aria-hidden="true"
          className={`size-3 shrink-0 text-fg-muted transition-transform duration-150 ${open ? "rotate-90" : ""}`}
        />
      </button>
    </li>
  );
}

/** Groups the sidebar opens on its own: something inside needs attention. */
const AUTO_OPEN_GROUP_STATES: ReadonlySet<StageState> = new Set<StageState>([
  "awaiting_input",
  "running",
  "retrying",
  "failed",
]);

function containsStage(items: readonly SidebarItem[], stageId: string | undefined): boolean {
  if (!stageId) return false;
  return items.some((item) =>
    item.kind === "stage" ? item.stage.id === stageId : containsStage(item.items, stageId),
  );
}

interface StageSidebarProps {
  stages: Stage[];
  runId: string;
  selectedStageId?: string;
  activeLink?: "settings" | "source" | "logs" | "artifacts" | "events";
  /**
   * The run spec's graph node ids, from which subworkflow groups are derived.
   * Without them, groups come from the stages' own node ids.
   */
  graphNodeIds?: readonly string[];
  /** The run's lifecycle, so a group only reads succeeded once it really is. */
  runOutcome?: RunRollupOutcome;
}

const WORKFLOW_LINKS: ReadonlyArray<{
  key: NonNullable<StageSidebarProps["activeLink"]>;
  path: string;
  icon: ComponentType<{ className?: string }>;
  label: string;
}> = [
  { key: "source", path: "source", icon: MapIcon, label: "Graph Source" },
  { key: "logs", path: "logs", icon: Bars3BottomLeftIcon, label: "Run Logs" },
  { key: "events", path: "events", icon: BoltIcon, label: "Run Events" },
  { key: "artifacts", path: "artifacts", icon: PaperClipIcon, label: "Artifacts" },
  { key: "settings", path: "settings", icon: DocumentTextIcon, label: "Run Settings" },
];

export function StageSidebar({
  stages,
  runId,
  selectedStageId,
  activeLink,
  graphNodeIds,
  runOutcome,
}: StageSidebarProps) {
  // Persisted so the choice carries across the Overview and Stages tabs.
  const [collapsed, setCollapsed] = useState(loadStoredCollapsed);
  const toggleCollapsed = useCallback(() => {
    setCollapsed((prev) => {
      const next = !prev;
      persistCollapsed(next);
      return next;
    });
  }, []);

  // Tick every second while any stage is running so the elapsed clock keeps up.
  const hasActive = stages.some((s) => ACTIVE_STAGE_STATES.has(s.status));
  const now = useTickingNow(hasActive);

  function stageDuration(stage: Stage): string {
    if (ACTIVE_STAGE_STATES.has(stage.status)) {
      const secs = elapsedSecsSince(stage.startedAt, now);
      if (secs !== null) return formatDurationSecs(secs);
    }
    return stage.duration;
  }

  // Keyed on the id list so the hierarchy keeps its identity across refetches.
  const nodeIdsKey = [...new Set([...(graphNodeIds ?? []), ...stages.map((s) => s.nodeId)])].join("\n");
  const hierarchy = useMemo(
    () => deriveStageGroups(nodeIdsKey ? nodeIdsKey.split("\n") : []),
    [nodeIdsKey],
  );
  const items = useMemo(() => groupStagesForSidebar(stages, hierarchy), [stages, hierarchy]);
  const rollups = rollupStageGroups(hierarchy, stages, { runOutcome, now });
  // Explicit open/closed choices per group; unset groups follow their status.
  const [groupOpen, setGroupOpen] = useState<Record<string, boolean>>({});

  function renderStageRow(stage: Stage, label: string, depth: number) {
    const config = statusConfig[stage.status];
    const duration = stageDuration(stage);
    return (
      <SidebarRow
        key={stage.id}
        to={stagePath(runId, stage.id)}
        icon={config.icon}
        iconClass={config.color}
        label={label}
        badge={stage.visit > 1 ? `×${stage.visit}` : undefined}
        trailing={duration}
        active={selectedStageId === stage.id}
        collapsed={collapsed}
        spin={SPINNING_STAGE_STATES.has(stage.status)}
        depth={depth}
        popover={
          <div className="space-y-2">
            <StagePopover runId={runId} stage={stage} duration={duration} />
            <p className="border-t border-line pt-2 font-mono text-[11px] text-fg-muted">
              {stage.nodeId}@{stage.visit}
            </p>
          </div>
        }
      />
    );
  }

  function renderItems(list: readonly SidebarItem[], depth: number): ReactNode[] {
    return list.flatMap((item) => {
      if (item.kind === "stage") return [renderStageRow(item.stage, item.label, depth)];
      const prefix = item.group.prefix;
      const rollup = rollups.get(prefix);
      if (!rollup) return renderItems(item.items, depth);
      const open =
        groupOpen[prefix] ??
        (AUTO_OPEN_GROUP_STATES.has(rollup.status) || containsStage(item.items, selectedStageId));
      return [
        <GroupHeaderRow
          key={`group:${prefix}`}
          label={item.group.label}
          rollup={rollup}
          open={open}
          depth={depth}
          onToggle={() => setGroupOpen((prev) => ({ ...prev, [prefix]: !open }))}
        />,
        ...(open ? renderItems(item.items, depth + 1) : []),
      ];
    });
  }

  const toggleButton = (
    <button
      type="button"
      onClick={toggleCollapsed}
      aria-expanded={!collapsed}
      aria-label={collapsed ? "Expand sidebar" : "Collapse sidebar"}
      title={collapsed ? "Expand sidebar" : "Collapse sidebar"}
      className="-mr-1 inline-flex size-7 shrink-0 items-center justify-center rounded-md text-fg-3 transition-colors hover:bg-overlay hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500"
    >
      {collapsed ? (
        <ChevronDoubleRightIcon className="size-4" />
      ) : (
        <ChevronDoubleLeftIcon className="size-4" />
      )}
    </button>
  );

  return (
    <nav
      className={`${collapsed ? "w-12" : "w-56"} shrink-0 transition-[width] duration-300 ease-[cubic-bezier(0.16,1,0.3,1)]`}
    >
      <div className="space-y-6">
        {stages.length > 0 && (
          <div>
            <SectionHeading title="Stages" collapsed={collapsed} toggle={toggleButton} />
            <ul className="mt-2 space-y-0.5 overflow-hidden">
              {collapsed || hierarchy.groups.size === 0
                ? stages.map((stage) => renderStageRow(stage, stage.name, 0))
                : renderItems(items, 0)}
            </ul>
          </div>
        )}

        <div>
          <SectionHeading
            title="Workflow"
            collapsed={collapsed}
            toggle={stages.length === 0 ? toggleButton : undefined}
          />
          {collapsed && stages.length > 0 && (
            <div aria-hidden="true" className="mx-3 border-t border-line" />
          )}
          <ul className="mt-2 space-y-0.5 overflow-hidden">
            {WORKFLOW_LINKS.map((link) => (
              <SidebarRow
                key={link.key}
                to={`/runs/${runId}/${link.path}`}
                icon={link.icon}
                iconClass="text-fg-muted"
                label={link.label}
                active={activeLink === link.key}
                collapsed={collapsed}
              />
            ))}
          </ul>
        </div>
      </div>
    </nav>
  );
}
