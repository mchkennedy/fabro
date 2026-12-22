import type {
  RunAgentDefault,
  StageBackendFallback,
  UserAcpCredentialListResponse,
} from "@qltysh/fabro-api-client";

import type { Stage } from "./stage-sidebar";

/** What a reader sees for why an ACP stage ran on the API agent. */
export function backendFallbackReasonText(
  fallback: StageBackendFallback,
  login: string | null,
): string {
  const agent = fallback.agent ?? "its ACP agent";
  switch (fallback.reason) {
    case "no_credentials":
      return login
        ? `${login} has no credentials for ${agent}`
        : `No credentials for ${agent}`;
    case "no_acting_user":
      return `The run acts for no user, so ${agent} has no account`;
    case "agent_has_no_slots":
      return `${agent} has no credential slot yet`;
    case "inline_agent":
      return "An agent written into the workflow runs only for the dev token";
    default:
      return fallback.reason;
  }
}

/** One line of the run's notice: stages that fell back for the same cause. */
export interface BackendFallbackGroup {
  agent: string | null;
  reason: string;
  model: string | null;
  count: number;
}

/**
 * The run's ACP stages that ran on the API agent, grouped by agent, reason
 * and model, in the order they first appear.
 */
export function groupBackendFallbacks(
  stages: readonly Stage[],
): BackendFallbackGroup[] {
  const groups = new Map<string, BackendFallbackGroup>();
  for (const stage of stages) {
    const fallback = stage.backendFallback;
    if (!fallback) continue;
    const agent = fallback.agent ?? null;
    const model = fallback.model ?? null;
    const key = JSON.stringify([agent, fallback.reason, model]);
    const group = groups.get(key);
    if (group) group.count += 1;
    else groups.set(key, { agent, reason: fallback.reason, model, count: 1 });
  }
  return [...groups.values()];
}

/**
 * The line to show before someone starts a run whose stages default to an
 * ACP agent they cannot use: those stages would run on the API agent. Null
 * when the default is the API agent, an inline command, or one they can use,
 * or while either answer is still loading.
 */
export function defaultAgentWarning(
  runDefault: RunAgentDefault | undefined,
  credentials: UserAcpCredentialListResponse | undefined,
): string | null {
  if (!runDefault || !credentials) return null;
  if (runDefault.backend !== "acp" || !runDefault.acp_agent_id) return null;
  const agent = credentials.data.find(
    (entry) => entry.agent_id === runDefault.acp_agent_id,
  );
  if (!agent || agent.status === "available") return null;
  const name = agent.display_name || agent.agent_id;
  switch (agent.status) {
    case "no_credentials":
      return `You have no credentials for ${name}: its stages will run on the API agent.`;
    case "agent_has_no_slots":
      return `${name} has no credential slot yet: its stages will run on the API agent.`;
    default:
      return `${name} is not available to you: its stages will run on the API agent.`;
  }
}
