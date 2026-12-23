import { describe, expect, test } from "bun:test";
import type { UserAcpCredentialAgent } from "@qltysh/fabro-api-client";

import { agentsAwaitingViewerCredentials } from "./acp-credential-notices";

function entry(
  agent_id: string,
  shared_value_discarded: boolean,
  status: UserAcpCredentialAgent["status"],
): UserAcpCredentialAgent {
  return {
    agent_id,
    display_name: agent_id,
    credentials: "per_user",
    slots: [],
    status,
    shared_value_discarded,
  };
}

describe("agentsAwaitingViewerCredentials", () => {
  test("names a discarded agent only until the viewer has connected", () => {
    expect(
      agentsAwaitingViewerCredentials([
        entry("claude", true, "no_credentials"),
        entry("codex", true, "available"),
        entry("gemini", false, "no_credentials"),
      ]).map((agent) => agent.agent_id),
    ).toEqual(["claude"]);
  });
});
