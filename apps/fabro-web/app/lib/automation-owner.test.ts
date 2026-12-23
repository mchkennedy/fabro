import { describe, expect, test } from "bun:test";
import type {
  ActingUser,
  AuthSessionUser,
  RunAgentDefault,
  UserAcpCredentialListResponse,
} from "@qltysh/fabro-api-client";

import { automationOwnerWarning, viewerIsOwner } from "./automation-owner";

const ALICE: ActingUser = {
  identity: { issuer: "https://github.com", subject: "1001" },
  login:    "alice",
};

function viewer(login: string, subject?: string): AuthSessionUser {
  return {
    login,
    name:  login,
    email: `${login}@example.com`,
    ...(subject ? { idpIssuer: "https://github.com", idpSubject: subject } : {}),
  } as AuthSessionUser;
}

const ACP_DEFAULT = {
  backend: "acp", acp_agent_id: "claude", acp_command: null, source: "web",
} as RunAgentDefault;

const NO_CREDENTIALS = {
  data: [{
    agent_id: "claude", display_name: "Claude Code", credentials: "per_user",
    slots: [], status: "no_credentials",
  }],
} as unknown as UserAcpCredentialListResponse;

describe("viewerIsOwner", () => {
  test("matches by identity when the session carries one", () => {
    expect(viewerIsOwner(ALICE, viewer("alice", "1001"))).toBe(true);
    expect(viewerIsOwner(ALICE, viewer("alice", "9999"))).toBe(false);
  });

  test("falls back to the login, and is false with no owner", () => {
    expect(viewerIsOwner(ALICE, viewer("alice"))).toBe(true);
    expect(viewerIsOwner(null, viewer("alice"))).toBe(false);
  });
});

describe("automationOwnerWarning", () => {
  test("warns when the default agent is ACP and nobody owns it", () => {
    expect(automationOwnerWarning(null, false, ACP_DEFAULT, NO_CREDENTIALS)).toContain(
      "use the API agent",
    );
  });

  test("warns an owner with no credentials, and says nothing about another owner's", () => {
    expect(automationOwnerWarning(ALICE, true, ACP_DEFAULT, NO_CREDENTIALS)).toContain(
      "no credentials for Claude Code",
    );
    expect(automationOwnerWarning(ALICE, false, ACP_DEFAULT, NO_CREDENTIALS)).toBeNull();
  });

  test("says nothing for the API agent", () => {
    const api = { ...ACP_DEFAULT, backend: "api" } as RunAgentDefault;
    expect(automationOwnerWarning(null, false, api, NO_CREDENTIALS)).toBeNull();
  });
});
