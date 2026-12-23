import { describe, expect, test } from "bun:test";

import type { SandboxProviderAccount } from "@qltysh/fabro-api-client";

import { boatAccountRows } from "./boat-account";

function account(overrides: Partial<SandboxProviderAccount> = {}): SandboxProviderAccount {
  return {
    can_start: true,
    spend_31d: { billed_seconds: 5400, cost: { usd_micros: 54_000, source: "provider" } },
    ...overrides,
  };
}

describe("boatAccountRows", () => {
  test("shows the account's state and its spend on Fabro runs", () => {
    const rows = boatAccountRows(
      account({
        plan: "pro",
        active: 3,
        max_active: 20,
        plan_hours_remaining: 12.25,
        wallet_usd_micros: 50_000_000,
        start_limits: { per_minute: 10, per_day: 500 },
      }),
    );
    const byTitle = Object.fromEntries(rows.map((row) => [row.title, row.value]));
    expect(byTitle).toEqual({
      "Starts": "Allowed",
      "Plan": "pro",
      "Running sandboxes": "3 of 20",
      "Plan hours left": "12.3 h",
      "Wallet": "$50.00",
      "Start limits": "10/min · 500/day",
      "Spend on Fabro runs": "$0.05 · 1h 30m billed",
    });
  });

  test("says why starts are blocked and what the next one would charge", () => {
    const rows = boatAccountRows(
      account({
        can_start: false,
        start_blocked_reason: "wallet_empty",
        next_start_usd_micros: 2_500_000,
      }),
    );
    expect(rows[0]).toEqual({ title: "Starts", value: "Blocked: wallet_empty" });
    expect(rows.find((row) => row.title === "Next start")?.value).toBe("$2.50");
  });
});
