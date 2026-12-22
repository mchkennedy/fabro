import { useState } from "react";
import { useSWRConfig } from "swr";
import type { Automation } from "@qltysh/fabro-api-client";

import { ApiError, apiData, automationsApi } from "../lib/api-client";
import { automationOwnerWarning, viewerIsOwner } from "../lib/automation-owner";
import { useAuthMe, useRunAgentDefault, useUserAcpCredentials } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";
import { COMPACT_SECONDARY_BUTTON_CLASS } from "./ui";

/**
 * Who an automation's scheduled runs act for, with "Run as me" for anyone
 * else and "Clear" for the owner.
 */
export function AutomationOwner({ automation }: { automation: Automation }) {
  const { mutate } = useSWRConfig();
  const { data: auth } = useAuthMe();
  const { data: runDefault } = useRunAgentDefault();
  const { data: credentials } = useUserAcpCredentials();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const owner = automation.owner ?? null;
  const isViewer = viewerIsOwner(owner, auth?.user);
  const warning = automationOwnerWarning(owner, isViewer, runDefault, credentials);

  async function change(take: boolean) {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      const updated = await apiData(() =>
        take
          ? automationsApi.takeAutomationOwner(automation.id)
          : automationsApi.clearAutomationOwner(automation.id),
      );
      await mutate(queryKeys.automations.detail(automation.id), updated, { revalidate: false });
      await mutate(queryKeys.automations.list());
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't change who it runs as. Please try again.",
      );
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="mt-3 space-y-1 text-sm">
      <div className="flex flex-wrap items-center gap-3">
        <span className="text-fg-3">
          Runs as:{" "}
          {owner ? (
            <span className="font-mono text-fg">{owner.login}</span>
          ) : (
            <span className="text-fg-muted">nobody</span>
          )}
        </span>
        {isViewer ? (
          <button
            type="button"
            className={COMPACT_SECONDARY_BUTTON_CLASS}
            disabled={pending}
            onClick={() => void change(false)}
          >
            Clear
          </button>
        ) : (
          <button
            type="button"
            className={COMPACT_SECONDARY_BUTTON_CLASS}
            disabled={pending || !auth}
            onClick={() => void change(true)}
          >
            Run as me
          </button>
        )}
      </div>
      {warning ? <p className="text-amber">{warning}</p> : null}
      {error ? <p className="text-coral">{error}</p> : null}
    </div>
  );
}

/**
 * Before saving an edit: an edit by anyone but the owner clears the owner.
 * Says so, with "Run as me" to take it in the same step.
 */
export function AutomationEditOwnerNotice({
  automation,
  runAsMe,
  onRunAsMeChange,
}: {
  automation: Automation;
  runAsMe: boolean;
  onRunAsMeChange: (next: boolean) => void;
}) {
  const { data: auth } = useAuthMe();
  const owner = automation.owner ?? null;
  if (viewerIsOwner(owner, auth?.user)) return null;
  return (
    <div className="space-y-2 rounded-md border border-line bg-panel/60 px-4 py-3 text-sm text-fg-2">
      <p>
        {owner
          ? `Runs as ${owner.login}. Saving your changes clears that: its scheduled runs will act for nobody until someone takes it.`
          : "Runs as nobody: its scheduled runs use the API agent for ACP stages."}
      </p>
      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={runAsMe}
          onChange={(event) => onRunAsMeChange(event.target.checked)}
        />
        Run as me
      </label>
    </div>
  );
}
