import type { SandboxProviderAccount } from "@qltysh/fabro-api-client";

import { BOAT_PROVIDER } from "../lib/environment-providers";
import { formatDurationSecs, formatUsdMicros } from "../lib/format";
import { useSandboxProviderAccount } from "../lib/queries";
import { Panel, PanelSkeleton, Row } from "./settings-panel";

export interface AccountRow {
  title: string;
  value: string;
  help?: string;
}

function startLimitsText(account: SandboxProviderAccount): string | null {
  const limits = account.start_limits;
  if (!limits) return null;
  const parts = [
    limits.per_minute != null ? `${limits.per_minute}/min` : null,
    limits.per_hour != null ? `${limits.per_hour}/h` : null,
    limits.per_day != null ? `${limits.per_day}/day` : null,
  ].filter((part): part is string => part != null);
  return parts.length ? parts.join(" · ") : null;
}

/** The account's state and its 31-day spend on Fabro's runs, as rows. */
export function boatAccountRows(account: SandboxProviderAccount): AccountRow[] {
  const rows: AccountRow[] = [
    {
      title: "Starts",
      value: account.can_start
        ? "Allowed"
        : `Blocked${account.start_blocked_reason ? `: ${account.start_blocked_reason}` : ""}`,
    },
  ];
  if (account.plan) rows.push({ title: "Plan", value: account.plan });
  if (account.active != null) {
    rows.push({
      title: "Running sandboxes",
      value: account.max_active != null ? `${account.active} of ${account.max_active}` : `${account.active}`,
    });
  }
  if (account.plan_hours_remaining != null) {
    rows.push({
      title: "Plan hours left",
      value: `${account.plan_hours_remaining.toLocaleString("en-US", { maximumFractionDigits: 1 })} h`,
    });
  }
  const wallet = formatUsdMicros(account.wallet_usd_micros);
  if (wallet) rows.push({ title: "Wallet", value: wallet });
  const limits = startLimitsText(account);
  if (limits) rows.push({ title: "Start limits", value: limits });
  if (account.next_start_usd_micros) {
    rows.push({
      title: "Next start",
      value: formatUsdMicros(account.next_start_usd_micros) ?? "",
      help: "What starting one more sandbox would charge now.",
    });
  }
  const spend = account.spend_31d;
  rows.push({
    title: "Spend on Fabro runs",
    value: `${formatUsdMicros(spend.cost.usd_micros)} · ${formatDurationSecs(spend.billed_seconds)} billed`,
    help: "Last 31 days, Boat's own total, including sandboxes Fabro has since deleted.",
  });
  return rows;
}

export function BoatAccountPanel() {
  const query = useSandboxProviderAccount(BOAT_PROVIDER);
  if (query.error) {
    return (
      <Panel title="Boat account">
        <div className="px-4 py-3 text-sm text-fg-muted">
          The account could not be read: {query.error.message}
        </div>
      </Panel>
    );
  }
  if (!query.data) return <PanelSkeleton />;
  return (
    <Panel title="Boat account">
      {boatAccountRows(query.data).map((row) => (
        <Row key={row.title} title={row.title} help={row.help}>
          <span className="text-sm text-fg">{row.value}</span>
        </Row>
      ))}
    </Panel>
  );
}
