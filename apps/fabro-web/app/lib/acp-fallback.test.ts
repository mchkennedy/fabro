import { describe, expect, test } from "bun:test";
import type {
  RunAgentDefault,
  UserAcpCredentialListResponse,
} from "@qltysh/fabro-api-client";

import { defaultAgentWarning } from "./acp-fallback";

const ACP_DEFAULT = {
  backend:      "acp",
  acp_agent_id: "claude",
  acp_command:  null,
  source:       "web",
} as RunAgentDefault;

function credentials(status: string): UserAcpCredentialListResponse {
  return {
    data: [{
      agent_id:     "claude",
      display_name: "Claude Code",
      credentials:  "per_user",
      slots:        [{ name: "CLAUDE_CODE_OAUTH_TOKEN", set: status === "available" }],
      status,
    }],
  } as UserAcpCredentialListResponse;
}

describe("defaultAgentWarning", () => {
  test("warns a viewer with no credentials for the default ACP agent", () => {
    expect(defaultAgentWarning(ACP_DEFAULT, credentials("no_credentials"))).toBe(
      "You have no credentials for Claude Code: its stages will run on the API agent.",
    );
  });

  test("says nothing when the viewer can use the agent", () => {
    expect(defaultAgentWarning(ACP_DEFAULT, credentials("available"))).toBeNull();
  });

  test("says nothing for the API agent or while loading", () => {
    const api = { ...ACP_DEFAULT, backend: "api", acp_agent_id: null } as RunAgentDefault;
    expect(defaultAgentWarning(api, credentials("no_credentials"))).toBeNull();
    expect(defaultAgentWarning(undefined, credentials("no_credentials"))).toBeNull();
    expect(defaultAgentWarning(ACP_DEFAULT, undefined)).toBeNull();
  });
});
