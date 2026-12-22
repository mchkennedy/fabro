import { describe, expect, test } from "bun:test";

import { makeAcpAgent } from "../lib/acp-agent-fixtures";
import {
  acpAgentToFormValues,
  createAcpAgentRequestFromForm,
  defaultAcpAgentFormValues,
  envFromForm,
  hasUnsavedLaunchChanges,
  isAcpAgentFormValid,
  replaceAcpAgentRequestFromForm,
  type AcpAgentFormValues,
} from "./acp-agent-form";

function values(overrides: Partial<AcpAgentFormValues> = {}): AcpAgentFormValues {
  return {
    ...defaultAcpAgentFormValues(),
    id:          "claude",
    displayName: "Claude",
    command:     "claude-agent-acp",
    ...overrides,
  };
}

describe("ACP agent form helpers", () => {
  test("maps a saved agent to form values with stored env names and blank values", () => {
    const form = acpAgentToFormValues(makeAcpAgent({
      command:        ["agy", "acp"],
      model:          "opus",
      read_only_mode: "plan",
    }));

    expect(form).toMatchObject({
      id:              "claude",
      displayName:     "Claude",
      command:         "agy acp",
      model:           "opus",
      reasoningEffort: "",
      readOnlyMode:    "plan",
      env:             [{ key: "ANTHROPIC_BASE_URL", value: "", stored: true }],
    });
  });

  test("builds create requests with trimmed fields, an argv command and null defaults", () => {
    const request = createAcpAgentRequestFromForm(values({
      id:          " claude ",
      displayName: " Claude ",
      description: "  ",
      command:     "  agy   acp ",
      model:       " opus ",
      env:         [
        { key: " ANTHROPIC_BASE_URL ", value: "sk-1", stored: false },
        { key: "", value: "ignored", stored: false },
      ],
    }));

    expect(request).toEqual({
      credential_env:   [],
      credentials:      "per_user",
      id:               "claude",
      display_name:     "Claude",
      description:      null,
      command:          ["agy", "acp"],
      model:            "opus",
      reasoning_effort: null,
      read_only_mode:   null,
      env:              { ANTHROPIC_BASE_URL: "sk-1" },
    });
  });

  test("keeps blank stored variables, overwrites filled ones and drops removed ones", () => {
    const agent = makeAcpAgent({ env_keys: ["KEEP", "OVERWRITE", "REMOVE"] });
    const form = acpAgentToFormValues(agent);
    const request = replaceAcpAgentRequestFromForm(
      {
        ...form,
        env: [
          { key: "KEEP", value: "", stored: true },
          { key: "OVERWRITE", value: "new", stored: true },
          { key: "ADDED", value: "added", stored: false },
        ],
      },
      agent,
    );

    expect(request.env).toEqual({ OVERWRITE: "new", ADDED: "added" });
    expect(request.preserve_env_keys).toEqual(["KEEP"]);
  });

  test("a new row that reuses a stored name wins over keeping it", () => {
    expect(envFromForm([
      { key: "TOKEN", value: "", stored: true },
      { key: "TOKEN", value: "fresh", stored: false },
    ])).toEqual({ env: { TOKEN: "fresh" }, preserveEnvKeys: [] });
  });

  test("an untouched command is sent back as the saved argv", () => {
    const agent = makeAcpAgent({ command: ["sh", "-c", "exec agent --acp"] });
    const form = acpAgentToFormValues(agent);

    expect(replaceAcpAgentRequestFromForm(form, agent).command)
      .toEqual(["sh", "-c", "exec agent --acp"]);
    expect(replaceAcpAgentRequestFromForm({ ...form, command: "agy acp" }, agent).command)
      .toEqual(["agy", "acp"]);
  });

  test("validates id, display name and command", () => {
    expect(isAcpAgentFormValid(values(), { isEdit: false })).toBe(true);
    expect(isAcpAgentFormValid(values({ id: "Bad ID" }), { isEdit: false })).toBe(false);
    expect(isAcpAgentFormValid(values({ id: "Bad ID" }), { isEdit: true })).toBe(true);
    expect(isAcpAgentFormValid(values({ displayName: " " }), { isEdit: false })).toBe(false);
    expect(isAcpAgentFormValid(values({ command: " " }), { isEdit: false })).toBe(false);
  });

  test("reports unsaved command and environment changes only", () => {
    const agent = makeAcpAgent();
    const form = acpAgentToFormValues(agent);

    expect(hasUnsavedLaunchChanges(form, agent)).toBe(false);
    expect(hasUnsavedLaunchChanges({ ...form, displayName: "Other", model: "opus" }, agent)).toBe(false);
    expect(hasUnsavedLaunchChanges({ ...form, command: "agy acp" }, agent)).toBe(true);
    expect(hasUnsavedLaunchChanges({ ...form, env: [] }, agent)).toBe(true);
    expect(hasUnsavedLaunchChanges(
      { ...form, env: [{ key: "ANTHROPIC_BASE_URL", value: "sk-2", stored: true }] },
      agent,
    )).toBe(true);
    expect(hasUnsavedLaunchChanges(
      { ...form, env: [...form.env, { key: "EXTRA", value: "", stored: false }] },
      agent,
    )).toBe(true);
    expect(hasUnsavedLaunchChanges(
      { ...form, env: [...form.env, { key: "", value: "", stored: false }] },
      agent,
    )).toBe(false);
  });

  test("names credential slots once each and carries the account mode", () => {
    const request = createAcpAgentRequestFromForm(values({
      credentialEnv: " CLAUDE_CODE_OAUTH_TOKEN, ANTHROPIC_API_KEY  CLAUDE_CODE_OAUTH_TOKEN ",
    }));
    expect(request.credential_env).toEqual(["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]);
    expect(request.credentials).toBe("per_user");

    const agent = makeAcpAgent({ credential_env: ["CLAUDE_CODE_OAUTH_TOKEN"], credentials: "none" });
    const form = acpAgentToFormValues(agent);
    expect(form.credentialEnv).toBe("CLAUDE_CODE_OAUTH_TOKEN");
    expect(form.credentials).toBe("none");
    expect(replaceAcpAgentRequestFromForm(form, agent).credentials).toBe("none");
  });
});
