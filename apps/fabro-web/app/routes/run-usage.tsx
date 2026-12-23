import { Fragment, useMemo } from "react";

import { SandboxUsageSection, type ModelCost } from "../components/sandbox-usage";
import { EmptyState } from "../components/state";
import { Tooltip } from "../components/ui";
import {
  formatDurationMs,
  formatTokenCount,
  formatUsdMicros,
} from "../lib/format";
import { useRunUsage } from "../lib/queries";
import { IN_FLIGHT_STAGE_STATES } from "../lib/stage-sidebar";
import { useTickingNow } from "../lib/time";
import {
  billableOutputTokens,
  costSourceTag,
  hasTokens,
  hasUsage,
  usageTokenBuckets,
} from "../lib/usage";
import type {
  Cost,
  RunUsage,
  RunUsageStage,
  Usage,
  UsageModelRef,
} from "@qltysh/fabro-api-client";

const EMPTY_VALUE = "—";
const NOT_REPORTED = "not reported";

/** The provider every ACP stage's usage is grouped under. */
const ACP_PROVIDER = "acp";

function isAcpModel(model?: UsageModelRef | null): boolean {
  return model?.provider === ACP_PROVIDER;
}

function formatTokens(n: number | null | undefined) {
  if (n == null) return EMPTY_VALUE;
  return formatTokenCount(n, { compactDecimal: true });
}

function formatModelRef(model?: UsageModelRef | null): string | null {
  if (!model) return null;
  const speed = model.speed ? ` · ${model.speed}` : "";
  return `${model.provider}:${model.model_id}${speed}`;
}

function isInFlight(stage: RunUsageStage): boolean {
  return stage.state != null && IN_FLIGHT_STAGE_STATES.has(stage.state);
}

/**
 * A row shows while it is in flight, once it has usage, and always for an
 * ACP stage: an agent that reported nothing still ran on a model. A finished
 * API or command row with no usage stays hidden.
 */
function isVisibleRow(row: MappedStageRow): boolean {
  if (row.inFlight || row.isAcp) return true;
  return row.usage != null && hasUsage(row.usage);
}

interface MappedStageRow {
  stage:      string;
  model:      string | null;
  isAcp:      boolean;
  usage:      Usage | null;
  wallTimeMs: number;
  inFlight:   boolean;
}

function liveWallTimeMs(stage: RunUsageStage, now: number): number {
  if (stage.started_at) {
    const startedMs = new Date(stage.started_at).getTime();
    if (Number.isFinite(startedMs)) {
      return Math.max(0, now - startedMs);
    }
  }
  return stage.timing.wall_time_ms;
}

export const handle = { wide: true };

function mapStageRow(stage: RunUsageStage, wallTimeMs: number): MappedStageRow {
  const hasModel = stage.model != null;
  return {
    stage: stage.stage.name,
    model: formatModelRef(stage.model),
    isAcp: isAcpModel(stage.model),
    usage: hasModel ? stage.usage : null,
    wallTimeMs,
    inFlight: isInFlight(stage),
  };
}

/** Hover breakdown of the disjoint token buckets behind an `in / out` count. */
function TokenBreakdown({ usage }: { usage: Usage }) {
  const buckets = usageTokenBuckets(usage);
  return (
    <div className="min-w-44 py-0.5">
      <div className="border-line text-fg-2 mb-1.5 border-b pb-1 font-medium">
        Tokens in / out
      </div>
      <dl className="grid grid-cols-[1fr_auto] gap-x-6 gap-y-1">
        {buckets.map((bucket) => (
          <Fragment key={bucket.label}>
            <dt className="text-fg-3">{bucket.label}</dt>
            <dd className="text-fg text-right font-mono tabular-nums">
              {formatTokens(bucket.value)}
            </dd>
          </Fragment>
        ))}
      </dl>
      <p className="border-line text-fg-3 mt-1.5 border-t pt-1">
        Includes subagent tokens, each priced at the model it ran on.
      </p>
    </div>
  );
}

/**
 * Renders an `input / output` token count, decided apart from the cost: an
 * agent may report tokens and no cost, or a cost and no tokens. With tokens,
 * hovering the count reveals the cache breakdown. An ACP row with none says
 * the agent did not report them rather than showing zero; any other row with
 * none (no model, or no response yet) shows dashes.
 */
function TokensCell({ usage, isAcp = false }: { usage: Usage | null; isAcp?: boolean }) {
  if (usage && hasTokens(usage)) {
    return (
      <Tooltip label={<TokenBreakdown usage={usage} />}>
        <span>
          {formatTokens(usage.tokens.input)} <span className="text-fg-muted">/</span>{" "}
          {formatTokens(billableOutputTokens(usage.tokens))}
        </span>
      </Tooltip>
    );
  }
  if (isAcp) {
    return (
      <Tooltip label="This agent did not report token usage.">
        <span className="text-fg-muted font-sans">{NOT_REPORTED}</span>
      </Tooltip>
    );
  }
  return (
    <>
      {EMPTY_VALUE} <span className="text-fg-muted">/</span> {EMPTY_VALUE}
    </>
  );
}

function CostAmount({ cost }: { cost: Cost }) {
  const tag = costSourceTag(cost);
  return (
    <>
      {formatUsdMicros(cost.usd_micros)}
      {tag ? (
        <span className="text-fg-muted ml-1.5 font-sans text-[10px] uppercase tracking-wide">
          {tag}
        </span>
      ) : null}
    </>
  );
}

/**
 * Renders a cost, decided apart from the tokens. A known cost shows with
 * where it came from when that was not the catalog ("reported" for an
 * agent's or provider's own figure). Without one: an ACP row says the agent
 * did not report it; a row with tokens says the cost is unknown (a model the
 * catalog cannot price) rather than showing zero; anything else is a dash.
 */
function CostCell({ usage, isAcp = false }: { usage: Usage | null | undefined; isAcp?: boolean }) {
  if (usage?.cost) return <CostAmount cost={usage.cost} />;
  if (isAcp) return <span className="text-fg-muted font-sans">{NOT_REPORTED}</span>;
  if (usage && hasTokens(usage)) return <span className="text-fg-muted">unknown</span>;
  return <>{EMPTY_VALUE}</>;
}

/**
 * The totals row's cost: the server's total when it has one. When it has
 * none only because ACP rows reported no cost, the sum of the rows that have
 * one; when an API row is unpriced, unknown.
 */
interface TotalCost {
  /** `null` when no visible row has tokens or a cost. */
  cost:        Cost | "unknown" | null;
  /** Visible ACP rows that reported no cost. */
  acpUnpriced: number;
}

function totalCost(rows: MappedStageRow[], totals: Usage | null): TotalCost {
  const reporting = rows.filter((row) => row.usage != null && hasUsage(row.usage));
  const acpUnpriced = rows.filter((row) => row.isAcp && row.usage?.cost == null).length;
  if (totals?.cost) return { cost: totals.cost, acpUnpriced };
  if (!reporting.length) return { cost: null, acpUnpriced };
  const apiUnpriced = reporting.some((row) => !row.isAcp && row.usage?.cost == null);
  if (apiUnpriced) return { cost: "unknown", acpUnpriced };
  const costs = reporting.flatMap((row) => (row.usage?.cost ? [row.usage.cost] : []));
  if (!costs.length) return { cost: null, acpUnpriced };
  const sources = new Set(costs.map((cost) => cost.source));
  return {
    cost: {
      usd_micros: costs.reduce((sum, cost) => sum + cost.usd_micros, 0),
      source:     sources.size === 1 ? costs[0].source : "application",
    },
    acpUnpriced,
  };
}

function TotalCostCell({ total }: { total: TotalCost }) {
  if (total.cost === "unknown") return <span className="text-fg-muted">unknown</span>;
  if (total.cost == null) return <>{EMPTY_VALUE}</>;
  return <CostAmount cost={total.cost} />;
}

function TotalTokensCell({ usage }: { usage: Usage | null }) {
  if (!usage || !hasTokens(usage)) return <>{EMPTY_VALUE}</>;
  return <TokensCell usage={usage} />;
}

function excludedAcpNote(count: number): string {
  return `Excludes ${count} ACP ${count === 1 ? "stage" : "stages"} that reported no cost.`;
}

function ModelCell({ model, isAcp }: { model: string | null; isAcp: boolean }) {
  return (
    <>
      {model ?? EMPTY_VALUE}
      {isAcp ? (
        <span className="text-fg-muted border-line ml-1.5 rounded border px-1 font-sans text-[10px] uppercase tracking-wide">
          ACP
        </span>
      ) : null}
    </>
  );
}

export default function RunUsageRoute({ params }: { params: { id: string } }) {
  const usageQuery = useRunUsage(params.id);
  const runUsage: RunUsage | undefined = usageQuery.data;
  const hasInFlight = runUsage?.stages.some(isInFlight) ?? false;

  // Tick once per second only while a stage is in-flight.
  const now = useTickingNow(hasInFlight);

  // Completed rows don't depend on `now`; memoize them by `runUsage` so we
  // don't reallocate them every tick.
  const completedRows = useMemo<MappedStageRow[]>(() => {
    if (!runUsage) return [];
    return runUsage.stages.map((stage) => mapStageRow(stage, stage.timing.wall_time_ms));
  }, [runUsage]);

  // The model breakdown is server-derived and stable across ticks too.
  const modelBreakdown = useMemo(() => {
    if (!runUsage) return [];
    return runUsage.by_model
      .map((entry) => ({
        model:  formatModelRef(entry.model) ?? EMPTY_VALUE,
        isAcp:  isAcpModel(entry.model),
        stages: entry.stages,
        usage:  entry.usage,
      }))
      .sort(
        (a, b) =>
          (b.usage.cost?.usd_micros ?? -1) - (a.usage.cost?.usd_micros ?? -1),
      );
  }, [runUsage]);

  // Re-derive only the in-flight rows on each tick; everything else stays put.
  const rows = useMemo<MappedStageRow[]>(() => {
    if (!runUsage) return [];
    if (!hasInFlight) return completedRows;
    return runUsage.stages.map((stage, idx) =>
      isInFlight(stage)
        ? mapStageRow(stage, liveWallTimeMs(stage, now))
        : completedRows[idx],
    );
  }, [runUsage, completedRows, hasInFlight, now]);

  // While ticking, sum the displayed row runtimes so the footer updates in
  // lock-step. Otherwise trust the server's authoritative total.
  const totalWallTimeMs = hasInFlight
    ? rows.reduce((sum, row) => sum + row.wallTimeMs, 0)
    : (runUsage?.totals.timing.wall_time_ms ?? 0);

  const modelStageCount = modelBreakdown.reduce((sum, row) => sum + row.stages, 0);
  const visibleRows = rows.filter(isVisibleRow);
  const totalUsage = runUsage ? runUsage.totals.usage : null;
  const total = totalCost(visibleRows, totalUsage);
  const totalNote = total.acpUnpriced > 0 ? excludedAcpNote(total.acpUnpriced) : null;

  const hasSandboxUsage = (runUsage?.sandboxes.length ?? 0) > 0;
  const modelCost: ModelCost = {
    usdMicros:
      total.cost === "unknown" ? null : total.cost == null ? 0 : total.cost.usd_micros,
    acpUnpriced: total.acpUnpriced,
  };

  if (!visibleRows.length && !(runUsage && hasSandboxUsage)) {
    return (
      <div className="py-12">
        <EmptyState
          title={rows.length ? "No model usage" : "No stages yet"}
          description={
            rows.length
              ? "This run didn't call any AI models."
              : "Stages will appear as soon as the run starts executing."
          }
        />
      </div>
    );
  }

  if (!visibleRows.length && runUsage) {
    return (
      <div className="mx-auto max-w-5xl space-y-6">
        <SandboxUsageSection usage={runUsage} models={modelCost} acpNote={totalNote} />
      </div>
    );
  }

  return (
    <div className="mx-auto max-w-5xl space-y-6">
      <div className="overflow-hidden rounded-md border border-line">
        <table className="w-full text-sm">
          <thead>
            <tr className="border-b border-line bg-panel/60 text-left text-xs font-medium text-fg-3">
              <th className="px-4 py-2.5 font-medium">Stage</th>
              <th className="px-4 py-2.5 font-medium">Model</th>
              <th className="px-4 py-2.5 font-medium text-right">Tokens</th>
              <th className="px-4 py-2.5 font-medium text-right">Run time</th>
              <th className="px-4 py-2.5 font-medium text-right">Cost</th>
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((row) => (
              <tr key={row.stage} className="border-b border-line last:border-b-0">
                <td className="px-4 py-3 text-fg-2">{row.stage}</td>
                <td className="px-4 py-3 font-mono text-xs text-fg-3">
                  <ModelCell model={row.model} isAcp={row.isAcp} />
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs tabular-nums text-fg-3">
                  <TokensCell usage={row.usage} isAcp={row.isAcp} />
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs text-fg-3">
                  {formatDurationMs(row.wallTimeMs)}
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs text-fg-3">
                  <CostCell usage={row.usage} isAcp={row.isAcp} />
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr className="border-t border-line-strong bg-overlay">
              <td className="px-4 py-3 font-medium text-fg">Total</td>
              <td className="px-4 py-3 text-xs text-fg-muted">All models</td>
              <td className="px-4 py-3 text-right font-mono text-xs tabular-nums font-medium text-fg">
                <TotalTokensCell usage={totalUsage} />
              </td>
              <td className="px-4 py-3 text-right font-mono text-xs font-medium text-fg">
                {formatDurationMs(totalWallTimeMs)}
              </td>
              <td className="px-4 py-3 text-right font-mono text-xs font-medium text-fg">
                <TotalCostCell total={total} />
                {totalNote ? (
                  <div className="text-fg-muted mt-1 font-sans text-[11px] font-normal">
                    {totalNote}
                  </div>
                ) : null}
              </td>
            </tr>
          </tfoot>
        </table>
      </div>

      {modelBreakdown.length > 0 ? (
        <div>
          <h3 className="mb-3 text-sm font-semibold text-fg">By model</h3>
          <div className="overflow-hidden rounded-md border border-line">
            <table className="w-full text-sm">
              <thead>
                <tr className="border-b border-line bg-panel/60 text-left text-xs font-medium text-fg-3">
                  <th className="px-4 py-2.5 font-medium">Model</th>
                  <th className="px-4 py-2.5 font-medium text-right">Stages</th>
                  <th className="px-4 py-2.5 font-medium text-right">Tokens</th>
                  <th className="px-4 py-2.5 font-medium text-right">Cost</th>
                </tr>
              </thead>
              <tbody>
                {modelBreakdown.map((row) => (
                  <tr key={row.model} className="border-b border-line last:border-b-0">
                    <td className="px-4 py-3 font-mono text-xs text-fg-2">
                      <ModelCell model={row.model} isAcp={row.isAcp} />
                    </td>
                    <td className="px-4 py-3 text-right font-mono text-xs tabular-nums text-fg-3">
                      {row.stages}
                    </td>
                    <td className="px-4 py-3 text-right font-mono text-xs tabular-nums text-fg-3">
                      <TokensCell usage={row.usage} isAcp={row.isAcp} />
                    </td>
                    <td className="px-4 py-3 text-right font-mono text-xs text-fg-3">
                      <CostCell usage={row.usage} isAcp={row.isAcp} />
                    </td>
                  </tr>
                ))}
              </tbody>
              <tfoot>
                <tr className="border-t border-line-strong bg-overlay">
                  <td className="px-4 py-3 font-medium text-fg">Total</td>
                  <td className="px-4 py-3 text-right font-mono text-xs tabular-nums font-medium text-fg">
                    {modelStageCount}
                  </td>
                  <td className="px-4 py-3 text-right font-mono text-xs tabular-nums font-medium text-fg">
                    <TotalTokensCell usage={totalUsage} />
                  </td>
                  <td className="px-4 py-3 text-right font-mono text-xs font-medium text-fg">
                    <TotalCostCell total={total} />
                  </td>
                </tr>
              </tfoot>
            </table>
          </div>
        </div>
      ) : null}

      {runUsage ? <SandboxUsageSection usage={runUsage} models={modelCost} acpNote={totalNote} /> : null}
    </div>
  );
}
