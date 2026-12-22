import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type {
  AcpAgent,
  DetectAcpAgentOptionsRequest,
  ReplaceAcpAgentRequest,
} from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import useSWR, { SWRConfig, unstable_serialize } from "swr";

import { makeAcpAgent, makeAcpAgentOptions } from "../lib/acp-agent-fixtures";
import { queryKeys } from "../lib/query-keys";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let agent: AcpAgent | null;
let replaced: { id: string; ifMatch: string; body: ReplaceAcpAgentRequest }[] = [];
let detections: { id: string; body: DetectAcpAgentOptionsRequest | undefined }[] = [];
let replaceFailure: Error | null = null;
let detectFailure: Error | null = null;
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

// The agent is read through a real SWR cache seeded per test, so the page's
// own cache writes (after detection) re-render it as they would in the app.
mock.module("../lib/queries", () => ({
  useAcpAgent: (id: string | undefined) =>
    useSWR<AcpAgent | null>(id ? queryKeys.acpAgents.detail(id) : null, () => agent),
  useEnvironments: () => ({ data: { data: [{ id: "default" }, { id: "gpu" }] } }),
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  acpAgentsApi: {
    replaceAcpAgent: (id: string, ifMatch: string, body: ReplaceAcpAgentRequest) => {
      replaced.push({ id, ifMatch, body });
      if (replaceFailure) return Promise.reject(replaceFailure);
      return Promise.resolve({ data: { ...agent, revision: "c".repeat(64) } });
    },
    detectAcpAgentOptions: (id: string, body?: DetectAcpAgentOptionsRequest) => {
      detections.push({ id, body });
      if (detectFailure) return Promise.reject(detectFailure);
      return Promise.resolve({
        data: {
          ...agent,
          detected: makeAcpAgentOptions({ environment_id: body?.environment_id ?? "default" }),
        },
      });
    },
  },
}));

const { default: SettingsAcpAgentsEdit } = await import("./settings-acp-agents-edit");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <SWRConfig
        value={{
          provider:          () => new Map(),
          fallback:          { [unstable_serialize(queryKeys.acpAgents.detail("claude"))]: agent },
          revalidateOnMount: false,
        }}
      >
        <MemoryRouter initialEntries={["/settings/acp-agents/claude/edit"]}>
          <Routes>
            <Route path="/settings/acp-agents/:id/edit" element={<SettingsAcpAgentsEdit />} />
            <Route path="/settings/acp-agents" element={<div>list page</div>} />
          </Routes>
        </MemoryRouter>
      </SWRConfig>,
    );
  });
  return textContent(renderer.root);
}

function field(label: string) {
  return renderer.root.findByProps({ "aria-label": label });
}

async function type(label: string, value: string) {
  await act(async () => {
    field(label).props.onChange({ target: { value } });
  });
}

function button(label: string) {
  return renderer.root.find((node) => node.type === "button" && textContent(node) === label);
}

async function click(label: string) {
  await act(async () => {
    await button(label).props.onClick();
  });
}

async function submit() {
  await act(async () => {
    await renderer.root.findByType("form").props.onSubmit({ preventDefault() {} });
  });
}

function optionLabels(label: string): string[] {
  return field(label)
    .findAllByType("option")
    .map((option) => textContent(option));
}

function apiError(status: number, message: string) {
  return new actualApiClient.ApiError({ status, message, requestId: null, body: null });
}

describe("SettingsAcpAgentsEdit route", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    agent = makeAcpAgent({ env_keys: ["ANTHROPIC_BASE_URL", "OLD_FLAG", "REGION"] });
    replaced = [];
    detections = [];
    replaceFailure = null;
    detectFailure = null;
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("shows stored variable names with blank write-only values", () => {
    const text = render();

    expect(text).toContain("ANTHROPIC_BASE_URL");
    expect(text).toContain("OLD_FLAG");
    expect(field("New value for ANTHROPIC_BASE_URL").props.value).toBe("");
    expect(renderer.root.findAllByProps({ "aria-label": "ACP agent ID" })).toHaveLength(0);
  });

  test("saves against the revision, keeping, overwriting and removing stored variables", async () => {
    render();
    await type("Display name", "Claude Code");
    await type("New value for REGION", "eu");
    await click("Add variable");
    await type("Key", "EXTRA");
    await type("Value", "1");
    await act(async () => {
      field("Remove OLD_FLAG").props.onClick();
    });
    await submit();

    expect(replaced).toHaveLength(1);
    expect(replaced[0].id).toBe("claude");
    expect(replaced[0].ifMatch).toBe("a".repeat(64));
    expect(replaced[0].body).toEqual({
      credential_env:    [],
      credentials:       "per_user",
      display_name:      "Claude Code",
      description:       "Claude Code through claude-agent-acp.",
      command:           ["claude-agent-acp"],
      model:             null,
      reasoning_effort:  null,
      read_only_mode:    null,
      env:               { REGION: "eu", EXTRA: "1" },
      preserve_env_keys: ["ANTHROPIC_BASE_URL"],
    });
    expect(textContent(renderer.root)).toContain("list page");
  });

  test("a revision conflict asks for a reload and keeps the form", async () => {
    replaceFailure = apiError(409, "revision mismatch");
    render();
    await type("Display name", "Claude Code");
    await submit();

    expect(textContent(renderer.root)).toContain("This ACP agent changed since you opened it.");
    expect(field("Display name").props.value).toBe("Claude Code");
    expect(button("Save changes").props.disabled).toBe(false);
  });

  test("surfaces a validation error from the API", async () => {
    replaceFailure = apiError(422, "command must not be empty");
    render();
    await submit();

    expect(textContent(renderer.root)).toContain("command must not be empty");
  });

  test("detection fills the pickers and keeps a saved value the agent did not offer", async () => {
    agent = makeAcpAgent({ model: "my-finetune", reasoning_effort: "high" });
    const text = render();

    expect(text).toContain("Never");
    expect(field("Default model").type).toBe("input");
    expect(field("Detection environment").props.value).toBe("default");

    await type("Detection environment", "gpu");
    await click("Detect models");

    expect(detections).toEqual([{ id: "claude", body: { environment_id: "gpu" } }]);
    expect(textContent(renderer.root)).toContain("in environment gpu");
    expect(textContent(renderer.root)).toContain("3 models · 2 reasoning efforts · 2 modes");

    // The saved model is not among the detected ones: it stays as a custom value.
    expect(field("Default model").type).toBe("select");
    expect(field("Default model").props.value).toBe("__custom__");
    expect(field("Default model custom value").props.value).toBe("my-finetune");
    expect(optionLabels("Default model")).toEqual([
      "Agent default",
      "Auto",
      "Opus 5.5",
      "Sonnet 5.5 (agent's current)",
      "Custom value…",
    ]);
    expect(
      field("Default model").findAllByType("optgroup").map((group) => group.props.label),
    ).toEqual(["Anthropic"]);

    // The saved effort is offered: it is selected in the picker.
    expect(field("Default reasoning effort").props.value).toBe("high");
    expect(optionLabels("Default reasoning effort")).toContain("Low (agent's current)");
    expect(optionLabels("Read-only mode")).toEqual([
      "Agent default",
      "Default",
      "Plan",
      "Custom value…",
    ]);

    await type("Read-only mode", "plan");
    await submit();

    expect(replaced[0].body.model).toBe("my-finetune");
    expect(replaced[0].body.reasoning_effort).toBe("high");
    expect(replaced[0].body.read_only_mode).toBe("plan");
  });

  test("a picker can go back to the agent default or take a custom value", async () => {
    agent = makeAcpAgent({ model: "opus", detected: makeAcpAgentOptions() });
    render();

    expect(field("Default model").props.value).toBe("opus");
    await type("Default model", "");
    await type("Default reasoning effort", "__custom__");
    await type("Default reasoning effort custom value", "xhigh");
    await submit();

    expect(replaced[0].body.model).toBeNull();
    expect(replaced[0].body.reasoning_effort).toBe("xhigh");
  });

  test("a failed detection shows the API's detail and leaves the fields as they were", async () => {
    detectFailure = apiError(422, "the agent did not start: claude-agent-acp: command not found");
    render();
    await click("Detect models");

    expect(textContent(renderer.root)).toContain(
      "the agent did not start: claude-agent-acp: command not found",
    );
    expect(field("Default model").type).toBe("input");
    expect(button("Detect models").props.disabled).toBe(false);
  });

  test("detection waits for unsaved command or environment changes to be saved", async () => {
    render();
    expect(button("Detect models").props.disabled).toBe(false);

    await type("Command", "agy acp");
    expect(button("Detect models").props.disabled).toBe(true);
    expect(textContent(renderer.root)).toContain(
      "Save your command and environment variable changes first.",
    );
    await click("Detect models");
    expect(detections).toHaveLength(0);

    await type("Command", "claude-agent-acp");
    await type("New value for ANTHROPIC_BASE_URL", "sk-2");
    expect(button("Detect models").props.disabled).toBe(true);
  });

  test("says so when the agent cannot be loaded", () => {
    agent = null;
    expect(render()).toContain("Couldn't load this ACP agent.");
  });
});
