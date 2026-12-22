import { useState } from "react";
import { useSWRConfig } from "swr";
import type {
  AcpCredentialStatus,
  UserAcpCredentialAgent,
} from "@qltysh/fabro-api-client";

import { ApiError, apiData, usersApi } from "../lib/api-client";
import { useUserAcpCredentials } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";
import { Muted, Panel, PanelSkeleton, Row } from "../components/settings-panel";
import { SlackLinkPanel } from "../components/slack-link-panel";
import {
  COMPACT_SECONDARY_BUTTON_CLASS,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
} from "../components/ui";
import { formatAbsoluteTs, formatRelativeTime } from "../lib/format";

/** What a user reads for an agent's status. */
export function credentialStatusText(agent: UserAcpCredentialAgent): string {
  const status: AcpCredentialStatus = agent.status;
  switch (status) {
    case "available":
      if (agent.credentials === "none") return "Needs no account";
      if (agent.slots.length === 0) return "Uses this server's own sign-in";
      return "Connected";
    case "no_credentials":
      return "Not connected: your runs use the API agent for its stages";
    case "agent_has_no_slots":
      return "No credential slot yet: an admin names one in Settings → ACP agents";
    case "no_acting_user":
    case "inline_agent":
      return "Not available";
  }
}

export default function ProfileAcpCredentials() {
  const { data, error } = useUserAcpCredentials();

  if (error) {
    return (
      <Panel title="ACP credentials">
        <div className="px-4 py-6 text-sm text-fg-2">
          Couldn&apos;t load your ACP credentials. Please try again.
        </div>
      </Panel>
    );
  }
  if (!data) {
    return (
      <div className="space-y-6">
        <PanelSkeleton />
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <p className="text-sm/6 text-fg-3">
        Each ACP agent runs on the account of the user a run acts for. Store
        your own credentials here; they are never shown again, and no one else
        can read them. Without them, your runs use the API agent for the
        agent&apos;s stages.
      </p>
      {data.data.length === 0 ? (
        <Panel title="ACP credentials">
          <div className="px-4 py-6 text-sm text-fg-muted">
            This server has no ACP agents.
          </div>
        </Panel>
      ) : (
        data.data.map((agent) => <AgentCredentials key={agent.agent_id} agent={agent} />)
      )}
      <SlackLinkPanel />
    </div>
  );
}

function AgentCredentials({ agent }: { agent: UserAcpCredentialAgent }) {
  const { mutate } = useSWRConfig();
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [pending, setPending] = useState<"save" | "disconnect" | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const filled = Object.fromEntries(
    Object.entries(drafts).filter(([, value]) => value.trim() !== ""),
  );
  const anySet = agent.slots.some((slot) => slot.set);

  async function run(kind: "save" | "disconnect", call: () => Promise<unknown>) {
    setFailure(null);
    setPending(kind);
    try {
      await call();
      setDrafts({});
      await mutate(queryKeys.user.acpCredentials());
    } catch (e) {
      setFailure(
        e instanceof ApiError && e.message
          ? e.message
          : "Couldn't save your credentials. Please try again.",
      );
    } finally {
      setPending(null);
    }
  }

  const save = () =>
    run("save", () =>
      apiData(() => usersApi.setUserAcpCredentials(agent.agent_id, { values: filled })),
    );
  const disconnect = () =>
    run("disconnect", () =>
      apiData(() => usersApi.deleteUserAcpCredentials(agent.agent_id)),
    );

  return (
    <Panel title={agent.display_name}>
      <Row title="Status">
        <span data-testid={`status-${agent.agent_id}`}>{credentialStatusText(agent)}</span>
      </Row>
      {agent.slots.map((slot) => (
        <Row
          key={slot.name}
          title={<span className="font-mono">{slot.name}</span>}
          help={
            slot.set && slot.updated_at ? (
              <span title={formatAbsoluteTs(slot.updated_at)}>
                Set {formatRelativeTime(slot.updated_at)}
              </span>
            ) : (
              <Muted>Not set</Muted>
            )
          }
        >
          <input
            type="password"
            aria-label={`Value for ${slot.name}`}
            value={drafts[slot.name] ?? ""}
            onChange={(e) => setDrafts({ ...drafts, [slot.name]: e.target.value })}
            placeholder={slot.set ? "Stored — enter a value to replace it" : "Value"}
            autoComplete="off"
            spellCheck={false}
            className={`${INPUT_CLASS} font-mono`}
          />
        </Row>
      ))}
      {agent.slots.length > 0 ? (
        <div className="flex items-center justify-end gap-3 px-4 py-3">
          {failure ? (
            <span role="alert" className="mr-auto text-sm text-coral">
              {failure}
            </span>
          ) : null}
          {anySet ? (
            <button
              type="button"
              onClick={disconnect}
              disabled={pending !== null}
              className={COMPACT_SECONDARY_BUTTON_CLASS}
            >
              {pending === "disconnect" ? "Disconnecting…" : "Disconnect"}
            </button>
          ) : null}
          <button
            type="button"
            onClick={save}
            disabled={pending !== null || Object.keys(filled).length === 0}
            className={PRIMARY_BUTTON_CLASS}
          >
            {pending === "save" ? "Saving…" : "Save"}
          </button>
        </div>
      ) : null}
    </Panel>
  );
}
