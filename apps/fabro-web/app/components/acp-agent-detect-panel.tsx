import { useState } from "react";
import { useSWRConfig } from "swr";
import type { AcpAgent, AcpAgentOptions } from "@qltysh/fabro-api-client";

import { upsertAcpAgentInList } from "../lib/acp-agent-cache";
import { ApiError, acpAgentsApi, apiData } from "../lib/api-client";
import { formatAbsoluteTs, formatRelativeTime } from "../lib/format";
import { queryKeys } from "../lib/query-keys";
import { useEnvironments } from "../lib/queries";
import { Muted, Panel, Row } from "./settings-panel";
import { useToast } from "./toast";
import { ErrorMessage, INPUT_CLASS, SECONDARY_BUTTON_CLASS } from "./ui";

const DEFAULT_ENVIRONMENT_ID = "default";

/**
 * Detects what a saved agent offers by starting it in a short-lived sandbox,
 * and writes the returned agent into the cache so the form's pickers fill in.
 */
export function AcpAgentDetectPanel({
  agent,
  unsavedLaunchChanges,
}: {
  agent: AcpAgent;
  /** The form's command or environment differs from the saved agent. */
  unsavedLaunchChanges: boolean;
}) {
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const environments = useEnvironments();
  const [environmentId, setEnvironmentId] = useState(DEFAULT_ENVIRONMENT_ID);
  const [detecting, setDetecting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const listed = environments.data?.data.map((environment) => environment.id) ?? [];
  const environmentIds = listed.includes(DEFAULT_ENVIRONMENT_ID)
    ? listed
    : [DEFAULT_ENVIRONMENT_ID, ...listed];

  async function detect() {
    if (detecting || unsavedLaunchChanges) return;
    setDetecting(true);
    setError(null);
    try {
      const detected = await apiData(() =>
        acpAgentsApi.detectAcpAgentOptions(agent.id, { environment_id: environmentId }),
      );
      await Promise.all([
        mutate(queryKeys.acpAgents.detail(agent.id), detected, { revalidate: false }),
        mutate(
          queryKeys.acpAgents.list(),
          (current) => upsertAcpAgentInList(current, detected),
          { revalidate: false },
        ),
      ]);
      toast.push({ message: `Detected options for “${agent.id}”.` });
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't detect the agent's options. Please try again.",
      );
    } finally {
      setDetecting(false);
    }
  }

  return (
    <Panel title="Detect options">
      <Row
        title="Environment"
        help="Detection starts the saved command in a short-lived sandbox created from this environment, reads the models, reasoning efforts and session modes the agent offers, then removes the sandbox."
      >
        <select
          name="detect_environment"
          aria-label="Detection environment"
          value={environmentId}
          onChange={(e) => setEnvironmentId(e.target.value)}
          disabled={detecting}
          className={INPUT_CLASS}
        >
          {environmentIds.map((id) => (
            <option key={id} value={id}>
              {id}
            </option>
          ))}
        </select>
      </Row>
      <Row
        title="Last detected"
        help="Reasoning efforts are those of the agent's starting model; other models may offer different ones."
      >
        <div className="space-y-2">
          {agent.detected ? <DetectedSummary detected={agent.detected} /> : <Muted>Never</Muted>}
          <div>
            <button
              type="button"
              onClick={detect}
              disabled={detecting || unsavedLaunchChanges}
              className={SECONDARY_BUTTON_CLASS}
            >
              {detecting ? "Detecting…" : "Detect models"}
            </button>
          </div>
          {detecting ? (
            <p className="text-xs/5 text-fg-3">
              Starting a sandbox and asking the agent what it offers. This can take a minute.
            </p>
          ) : unsavedLaunchChanges ? (
            <p className="text-xs/5 text-amber">
              Save your command and environment variable changes first. Detection runs against the
              saved agent.
            </p>
          ) : null}
          {error ? <ErrorMessage message={error} /> : null}
        </div>
      </Row>
    </Panel>
  );
}

function DetectedSummary({ detected }: { detected: AcpAgentOptions }) {
  return (
    <div className="text-sm text-fg-2">
      <span title={formatAbsoluteTs(detected.detected_at)}>
        {formatRelativeTime(detected.detected_at)}
      </span>{" "}
      in environment <span className="font-mono text-fg">{detected.environment_id}</span>
      <div className="mt-0.5 text-xs/5 text-fg-3">
        {count(detected.models.length, "model", "models")} ·{" "}
        {count(detected.reasoning_efforts.length, "reasoning effort", "reasoning efforts")} ·{" "}
        {count(detected.modes.length, "mode", "modes")}
      </div>
    </div>
  );
}

function count(n: number, singular: string, plural: string): string {
  return `${n} ${n === 1 ? singular : plural}`;
}
