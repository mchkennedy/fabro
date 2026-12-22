import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type {
  AcpAgentListResponse,
  DiagnosticsCheck,
  RunAgentDefault,
  UserAcpCredentialListResponse,
  UpdateRunAgentDefaultRequest,
} from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";

import { makeAcpAgent, makeAcpAgentOptions } from "../lib/acp-agent-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let agents: AcpAgentListResponse | undefined;
let runDefault: RunAgentDefault | undefined;
let yourCredentials: UserAcpCredentialListResponse | undefined;
let sharedCheck: DiagnosticsCheck | undefined;
let runDefaultMutations: unknown[][] = [];
let updates: UpdateRunAgentDefaultRequest[] = [];
let resets = 0;
let deletes: { id: string; ifMatch: string }[] = [];
let updateFailure: Error | null = null;
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useAcpAgents: () => ({ data: agents }),
  useUserAcpCredentials: () => ({ data: yourCredentials }),
  useAcpSharedCredentialsCheck: () => ({ data: sharedCheck }),
  useRunAgentDefault: () => ({
    data:   runDefault,
    mutate: (...args: unknown[]) => {
      runDefaultMutations.push(args);
      return Promise.resolve();
    },
  }),
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  acpAgentsApi: {
    updateRunAgentDefault: (body: UpdateRunAgentDefaultRequest) => {
      updates.push(body);
      if (updateFailure) return Promise.reject(updateFailure);
      return Promise.resolve({
        data: {
          backend:      body.backend,
          acp_agent_id: body.acp_agent_id ?? null,
          acp_command:  null,
          source:       "web",
        },
      });
    },
    resetRunAgentDefault: () => {
      resets += 1;
      return Promise.resolve({ data: undefined });
    },
    deleteAcpAgent: (id: string, ifMatch: string) => {
      deletes.push({ id, ifMatch });
      return Promise.resolve({ data: undefined });
    },
  },
}));

// The real dialog needs a DOM; a plain stand-in exposes its confirm action.
const actualUi = await import("../components/ui");
mock.module("../components/ui", () => ({
  ...actualUi,
  ConfirmDialog: (props: { open: boolean; title: string; onConfirm: () => void }) =>
    props.open ? (
      <button type="button" onClick={props.onConfirm}>
        Confirm {props.title}
      </button>
    ) : null,
}));

const { default: SettingsAcpAgents } = await import("./settings-acp-agents");
const { AdminProvider } = await import("../lib/flags");
mock.restore();

function render({ admin = true }: { admin?: boolean } = {}) {
  act(() => {
    renderer = TestRenderer.create(
      <AdminProvider value={admin}>
        <MemoryRouter initialEntries={["/settings/acp-agents"]}>
          <SettingsAcpAgents />
        </MemoryRouter>
      </AdminProvider>,
    );
  });
  return textContent(renderer.root);
}

function select(label: string) {
  return renderer.root.find(
    (node) => node.type === "select" && node.props["aria-label"] === label,
  );
}

function button(label: string) {
  return renderer.root.find(
    (node) => node.type === "button" && textContent(node) === label,
  );
}

function buttons(label: string) {
  return renderer.root.findAll(
    (node) => node.type === "button" && textContent(node) === label,
  );
}

async function choose(label: string, value: string) {
  await act(async () => {
    select(label).props.onChange({ target: { value } });
  });
}

describe("SettingsAcpAgents route", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    agents = {
      data: [
        makeAcpAgent({
          model:            "opus",
          reasoning_effort: "high",
          detected:         makeAcpAgentOptions(),
        }),
        makeAcpAgent({
          id:           "antigravity",
          display_name: "Antigravity",
          description:  null,
          command:      ["agy", "acp"],
          env_keys:     [],
          revision:     "b".repeat(64),
        }),
      ],
      meta: { total: 2 },
    };
    runDefault = {
      backend:      "api",
      acp_agent_id: null,
      acp_command:  null,
      source:       "settings_file",
    };
    yourCredentials = undefined;
    sharedCheck = undefined;
    runDefaultMutations = [];
    updates = [];
    resets = 0;
    deletes = [];
    updateFailure = null;
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("renders agent rows with command, defaults and detection state", () => {
    const text = render();

    expect(text).toContain("Claude");
    expect(text).toContain("claude-agent-acp");
    expect(text).toContain("opus");
    expect(text).toContain("high");
    expect(text).toContain("Options detected");
    expect(text).toContain("Antigravity");
    expect(text).toContain("agy acp");
    expect(text).toContain("Options not detected");
    expect(text).toContain("New agent");
  });

  test("renders an empty state that explains ACP agents", () => {
    agents = { data: [], meta: { total: 0 } };
    const text = render();

    expect(text).toContain("No ACP agents defined yet.");
    expect(text).toContain("claude-agent-acp");
    expect(text).toContain("The command must exist in the sandbox image.");
  });

  test("loads a reconciled settings.toml default with its catalog agent selected", () => {
    runDefault = {
      backend:      "acp",
      acp_agent_id: "claude",
      acp_command:  "claude-agent-acp --verbose",
      source:       "settings_file",
    };
    const text = render();

    expect(select("Default backend").props.value).toBe("acp");
    expect(select("Default ACP agent").props.value).toBe("claude");
    expect(text).toContain("This value comes from settings.toml");
    expect(text).toContain("Synced from settings.toml into the ACP agents catalog below.");
    expect(text).toContain("claude-agent-acp --verbose");
    expect(buttons("Reset to settings file")).toHaveLength(0);
    // Reconciled catalog agent is selected, so it can be pinned as a web override.
    expect(button("Save").props.disabled).toBe(false);
    expect(text).not.toContain("Choose an agent to use the ACP agent backend.");
    expect(text).not.toContain("Create an ACP agent below before choosing");
  });

  test("loads an inline-only settings.toml default without a misleading missing-agent error", () => {
    agents = { data: [], meta: { total: 0 } };
    runDefault = {
      backend:      "acp",
      acp_agent_id: null,
      acp_command:  "claude-agent-acp --verbose",
      source:       "settings_file",
    };
    const text = render();

    expect(select("Default backend").props.value).toBe("acp");
    expect(select("Default ACP agent").props.value).toBe("");
    expect(text).toContain("This value comes from settings.toml");
    expect(text).toContain("claude-agent-acp --verbose");
    expect(text).toContain("Active via inline command in settings.toml.");
    expect(text).not.toContain("Create an ACP agent below before choosing the ACP agent backend.");
    expect(buttons("Reset to settings file")).toHaveLength(0);
    // `acp` still needs a catalog agent before a web override can be saved.
    expect(button("Save").props.disabled).toBe(true);
  });

  test("warns when switching to ACP with no catalog agents and no inline settings command", async () => {
    agents = { data: [], meta: { total: 0 } };
    render();
    await choose("Default backend", "acp");

    expect(textContent(renderer.root)).toContain(
      "Create an ACP agent below before choosing the ACP agent backend.",
    );
    expect(button("Save").props.disabled).toBe(true);
  });

  test("saves the chosen backend and agent, then stores the response", async () => {
    render();
    await choose("Default backend", "acp");
    await choose("Default ACP agent", "claude");
    await act(async () => {
      button("Save").props.onClick();
    });

    expect(updates).toEqual([{ backend: "acp", acp_agent_id: "claude" }]);
    expect(runDefaultMutations).toHaveLength(1);
    expect(runDefaultMutations[0][0]).toEqual({
      backend:      "acp",
      acp_agent_id: "claude",
      acp_command:  null,
      source:       "web",
    });
  });

  test("an agent may be saved with the API backend", async () => {
    render();
    await choose("Default ACP agent", "antigravity");
    await act(async () => {
      button("Save").props.onClick();
    });

    expect(updates).toEqual([{ backend: "api", acp_agent_id: "antigravity" }]);
  });

  test("resets a value saved here back to the settings file", async () => {
    runDefault = { backend: "acp", acp_agent_id: "claude", acp_command: null, source: "web" };
    render();

    // Unchanged from the stored value: nothing to save.
    expect(button("Save").props.disabled).toBe(true);

    await act(async () => {
      button("Reset to settings file").props.onClick();
    });

    expect(resets).toBe(1);
    // Revalidates rather than writing a value: DELETE returns no body.
    expect(runDefaultMutations).toEqual([[]]);
  });

  test("deletes an agent against its revision", async () => {
    render();
    const row = renderer.root.find(
      (node) =>
        typeof node.type !== "string" &&
        typeof node.props.onDelete === "function" &&
        node.props.agent?.id === "antigravity" &&
        "isDefault" in node.props,
    );
    await act(async () => {
      row.props.onDelete();
    });
    await act(async () => {
      await button("Confirm Delete ACP agent").props.onClick();
    });

    expect(deletes).toEqual([{ id: "antigravity", ifMatch: "b".repeat(64) }]);
    expect(buttons("Confirm Delete ACP agent")).toHaveLength(0);
  });

  test("shows the API's validation error", async () => {
    updateFailure = new actualApiClient.ApiError({
      status:    422,
      message:   "unknown ACP agent: claude",
      requestId: null,
      body:      null,
    });
    render();
    await choose("Default backend", "acp");
    await choose("Default ACP agent", "claude");
    await act(async () => {
      button("Save").props.onClick();
    });

    expect(textContent(renderer.root)).toContain("unknown ACP agent: claude");
    expect(runDefaultMutations).toHaveLength(0);
    expect(button("Save").props.disabled).toBe(false);
  });

  test("says on each row whether the reader's credentials are connected", () => {
    const slot = { name: "CLAUDE_CODE_OAUTH_TOKEN", set: true, updated_at: null };
    yourCredentials = {
      data: [
        {
          agent_id:               "claude",
          display_name:           "Claude",
          credentials:            "per_user",
          slots:                  [slot],
          status:                 "available",
          shared_value_discarded: false,
        },
        {
          agent_id:     "antigravity",
          display_name: "Antigravity",
          credentials:  "per_user",
          slots:        [{ ...slot, set: false }],
          status:       "no_credentials",
          shared_value_discarded: false,
        },
      ],
    };
    const text = render();

    expect(text).toContain("Your credentials connected");
    expect(text).toContain("Your credentials missing");
    expect(text).not.toContain("was removed");
  });

  test("asks the reader to connect an agent whose shared credential the upgrade removed", () => {
    yourCredentials = {
      data: [
        {
          agent_id:               "claude",
          display_name:           "Claude",
          credentials:            "per_user",
          slots:                  [{ name: "CLAUDE_CODE_OAUTH_TOKEN", set: false, updated_at: null }],
          status:                 "no_credentials",
          shared_value_discarded: true,
        },
      ],
    };
    const text = render();

    expect(text).toContain("The shared credential of Claude was removed");
    expect(text).toContain("Connect your own");
  });

  test("lists the shared credentials the server diagnostics warn about", () => {
    sharedCheck = {
      name:        "Shared ACP credentials",
      status:      "warning",
      summary:     "1 account credential more than one person can reach",
      details:     [{ text: "The server secret ANTHROPIC_API_KEY is an ACP account credential every run can reach", warn: true }],
      remediation: "Have each user connect their own credentials",
    };
    const text = render();

    expect(text).toContain("The server secret ANTHROPIC_API_KEY");
    expect(text).toContain("Have each user connect their own credentials");
  });

  test("shows a non-admin the agents read-only", () => {
    const text = render({ admin: false });

    expect(text).toContain("Claude");
    expect(text).toContain("An admin of this server manages ACP agents");
    expect(text).not.toContain("New agent");
    expect(buttons("Save")).toHaveLength(0);
    expect(select("Default backend").props.disabled).toBe(true);
    expect(
      renderer.root.findAll(
        (node) =>
          typeof node.props["aria-label"] === "string" &&
          node.props["aria-label"].startsWith("Actions for"),
      ),
    ).toHaveLength(0);
  });
});
