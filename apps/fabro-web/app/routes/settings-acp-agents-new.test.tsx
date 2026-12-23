import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type { CreateAcpAgentRequest } from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";

import { makeAcpAgent } from "../lib/acp-agent-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let created: CreateAcpAgentRequest[] = [];
let createFailure: Error | null = null;
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  acpAgentsApi: {
    createAcpAgent: (body: CreateAcpAgentRequest) => {
      created.push(body);
      if (createFailure) return Promise.reject(createFailure);
      return Promise.resolve({
        data: makeAcpAgent({ id: body.id, env_keys: Object.keys(body.env ?? {}) }),
      });
    },
  },
}));

const { default: SettingsAcpAgentsNew } = await import("./settings-acp-agents-new");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/settings/acp-agents/new"]}>
        <Routes>
          <Route path="/settings/acp-agents/new" element={<SettingsAcpAgentsNew />} />
          <Route path="/settings/acp-agents/:id/edit" element={<div>edit page</div>} />
        </Routes>
      </MemoryRouter>,
    );
  });
  return textContent(renderer.root);
}

async function type(label: string, value: string, index = 0) {
  await act(async () => {
    renderer.root.findAllByProps({ "aria-label": label })[index].props.onChange({ target: { value } });
  });
}

async function click(label: string) {
  await act(async () => {
    renderer.root
      .find((node) => node.type === "button" && textContent(node) === label)
      .props.onClick();
  });
}

async function submit() {
  await act(async () => {
    await renderer.root.findByType("form").props.onSubmit({ preventDefault() {} });
  });
}

describe("SettingsAcpAgentsNew route", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    created = [];
    createFailure = null;
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("renders free-text defaults and says detection comes after saving", () => {
    const text = render();

    expect(text).toContain("New ACP agent");
    expect(text).toContain("Available after you create the agent.");
    expect(renderer.root.findByProps({ "aria-label": "Default model" }).type).toBe("input");
    expect(renderer.root.findByProps({ "aria-label": "Default reasoning effort" }).type).toBe("input");
    expect(renderer.root.findByProps({ "aria-label": "Read-only mode" }).type).toBe("input");
  });

  test("creates the agent from the form and opens its edit page", async () => {
    render();
    await type("ACP agent ID", "claude");
    await type("Display name", "Claude");
    await type("Command", "claude-agent-acp --debug");
    await click("Add variable");
    await type("Key", "ANTHROPIC_BASE_URL");
    await type("Value", "sk-1");
    await type("Default model", "opus");
    await type("Read-only mode", "plan");
    await submit();

    expect(created).toEqual([
      {
        credential_env:   [],
        credentials:      "per_user",
        id:               "claude",
        display_name:     "Claude",
        description:      null,
        command:          ["claude-agent-acp", "--debug"],
        model:            "opus",
        reasoning_effort: null,
        read_only_mode:   "plan",
        env:              { ANTHROPIC_BASE_URL: "sk-1" },
      },
    ]);
    expect(textContent(renderer.root)).toContain("edit page");
  });

  test("does not submit an invalid id and shows the API's error on failure", async () => {
    render();
    await type("ACP agent ID", "Bad ID");
    await type("Display name", "Claude");
    await type("Command", "claude-agent-acp");
    await submit();
    expect(created).toHaveLength(0);
    expect(textContent(renderer.root)).toContain("ID must be lowercase letters");

    createFailure = new actualApiClient.ApiError({
      status:    409,
      message:   "ACP agent already exists: claude",
      requestId: null,
      body:      null,
    });
    await type("ACP agent ID", "claude");
    await submit();
    expect(created).toHaveLength(1);
    expect(textContent(renderer.root)).toContain("ACP agent already exists: claude");
  });
});
