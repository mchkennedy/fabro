import type { RunUsage, SandboxUsage } from "@qltysh/fabro-api-client";

import { providerLabel } from "../lib/environment-providers";
import { formatBytesAsMemory, formatDurationSecs, formatUsdMicros } from "../lib/format";

const EMPTY_VALUE = "—";

/**
 * What the models of a run cost, as the Usage tab's model total shows it:
 * `null` when a used API model has no known cost. ACP rows that reported no
 * cost are left out of that total (and said so), not made unknown.
 */
export interface ModelCost {
  usdMicros:   number | null;
  /** ACP rows left out because they reported no cost. */
  acpUnpriced: number;
}

/**
 * The run's whole cost: its models' and its sandboxes'. `null` when a part
 * that was used has no known cost, so the total is never understated.
 */
export function runTotalCostMicros(usage: RunUsage, models: ModelCost): number | null {
  const sandboxes = usage.sandboxes.length ? (usage.sandbox_cost?.usd_micros ?? null) : 0;
  if (models.usdMicros == null || sandboxes == null) return null;
  return models.usdMicros + sandboxes;
}

function formatPeakCpu(percent: number | null | undefined): string {
  return percent == null ? EMPTY_VALUE : `${Math.round(percent)}%`;
}

function Cost({ micros }: { micros: number | null | undefined }) {
  const formatted = formatUsdMicros(micros);
  return formatted == null ? <span className="text-fg-muted">unknown</span> : <>{formatted}</>;
}

/**
 * Billed time is the provider's: on Boat, machine time at the size's rate.
 * When it differs from the wall-clock time, both are shown.
 */
function BilledTime({ sandbox }: { sandbox: SandboxUsage }) {
  const billed = formatDurationSecs(sandbox.billed_seconds);
  const machine = sandbox.machine_seconds;
  if (machine == null || machine === sandbox.billed_seconds) return <>{billed}</>;
  return (
    <>
      {billed}
      <span className="text-fg-muted ml-1.5">{`(${formatDurationSecs(machine)} up)`}</span>
    </>
  );
}

/** One row per sandbox the run used, with a sandbox total and the run's total. */
export function SandboxUsageSection({
  usage,
  models,
  acpNote,
}: {
  usage:    RunUsage;
  models:   ModelCost;
  /** The model total's note on ACP rows that reported no cost. */
  acpNote?: string | null;
}) {
  if (!usage.sandboxes.length) return null;
  const runTotal = runTotalCostMicros(usage, models);
  return (
    <div>
      <h3 className="mb-3 text-sm font-semibold text-fg">Sandbox</h3>
      <div className="overflow-hidden rounded-md border border-line">
        <table className="w-full text-sm">
          <thead>
            <tr className="border-b border-line bg-panel/60 text-left text-xs font-medium text-fg-3">
              <th className="px-4 py-2.5 font-medium">Sandbox</th>
              <th className="px-4 py-2.5 font-medium">Size</th>
              <th className="px-4 py-2.5 font-medium text-right">Billed time</th>
              <th className="px-4 py-2.5 font-medium text-right">Peak CPU</th>
              <th className="px-4 py-2.5 font-medium text-right">Peak memory</th>
              <th className="px-4 py-2.5 font-medium text-right">OOM kills</th>
              <th className="px-4 py-2.5 font-medium text-right">Cost</th>
            </tr>
          </thead>
          <tbody>
            {usage.sandboxes.map((sandbox) => (
              <tr key={sandbox.sandbox_id} className="border-b border-line last:border-b-0">
                <td className="px-4 py-3 text-fg-2">
                  <span className="font-mono text-xs">{sandbox.sandbox_id}</span>
                  <span className="text-fg-muted ml-2 text-xs">
                    {providerLabel(sandbox.provider)}
                    {sandbox.running ? " · running" : ""}
                  </span>
                </td>
                <td className="px-4 py-3 text-xs text-fg-3">{sandbox.size ?? EMPTY_VALUE}</td>
                <td className="px-4 py-3 text-right font-mono text-xs text-fg-3">
                  <BilledTime sandbox={sandbox} />
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs tabular-nums text-fg-3">
                  {formatPeakCpu(sandbox.peak_cpu)}
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs tabular-nums text-fg-3">
                  {sandbox.peak_memory_bytes == null
                    ? EMPTY_VALUE
                    : formatBytesAsMemory(sandbox.peak_memory_bytes)}
                </td>
                <td
                  className={`px-4 py-3 text-right font-mono text-xs tabular-nums ${
                    sandbox.oom_kills ? "text-coral" : "text-fg-3"
                  }`}
                >
                  {sandbox.oom_kills ?? EMPTY_VALUE}
                </td>
                <td className="px-4 py-3 text-right font-mono text-xs text-fg-3">
                  <Cost micros={sandbox.cost?.usd_micros} />
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr className="border-t border-line-strong bg-overlay">
              <td className="px-4 py-3 font-medium text-fg" colSpan={6}>
                Sandbox total
              </td>
              <td className="px-4 py-3 text-right font-mono text-xs font-medium text-fg">
                <Cost micros={usage.sandbox_cost?.usd_micros} />
              </td>
            </tr>
            <tr className="border-t border-line bg-overlay">
              <td className="px-4 py-3 font-medium text-fg" colSpan={6}>
                Run total
                <span className="text-fg-muted ml-2 text-xs font-normal">models and sandboxes</span>
              </td>
              <td className="px-4 py-3 text-right font-mono text-xs font-medium text-fg">
                <Cost micros={runTotal} />
                {acpNote && runTotal != null ? (
                  <div className="text-fg-muted mt-1 font-sans text-[11px] font-normal">
                    {acpNote}
                  </div>
                ) : null}
              </td>
            </tr>
          </tfoot>
        </table>
      </div>
    </div>
  );
}
