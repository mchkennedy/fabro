import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type {
  Model,
  Provider,
  RunAgentDefault,
  RunModelDefault,
  UpdateRunModelDefaultRequest,
} from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";

import { setupReactTestEnv, textContent } from "../lib/test-utils";

let providers: Provider[] = [];
let models: Model[] = [];
let runDefault: RunModelDefault | undefined;
let runAgent: RunAgentDefault | undefined;
let updates: UpdateRunModelDefaultRequest[] = [];
let resets = 0;
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useProviders:       () => ({ data: { data: providers } }),
  useModels:          () => ({ data: { data: models, meta: { has_more: false } }, isLoading: false }),
  useRunModelDefault: () => ({ data: runDefault }),
  useRunAgentDefault: () => ({ data: runAgent }),
  isModelListKey:     (key: unknown) =>
    Array.isArray(key) && key[0] === "models" && key[1] === "list",
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  modelsApi: {
    updateRunModelDefault: (body: UpdateRunModelDefaultRequest) => {
      updates.push(body);
      return Promise.resolve({
        data: {
          provider:   body.provider,
          model:      body.model,
          configured: `${body.provider}/${body.model}`,
          source:     "web",
          ready:      true,
          in_use:     { provider: body.provider, model: body.model },
        },
      });
    },
    resetRunModelDefault: () => {
      resets += 1;
      return Promise.resolve({ data: undefined });
    },
  },
}));

const { default: SettingsModels } = await import("./settings-models");
const { AdminProvider } = await import("../lib/flags");
mock.restore();

function provider(id: string, overrides: Partial<Provider> = {}): Provider {
  return {
    id,
    display_name:         id.charAt(0).toUpperCase() + id.slice(1),
    adapter:              "http",
    base_url:             `https://${id}.example/v1`,
    priority:             0,
    model_count:          2,
    configured:           true,
    expected_secret_name: `${id.toUpperCase()}_API_KEY`,
    ...overrides,
  } as Provider;
}

function model(providerId: string, id: string, overrides: Partial<Model> = {}): Model {
  return {
    id,
    provider:             providerId,
    family:               "test",
    display_name:         id,
    limits:               { context_window: 200_000, max_output: null },
    training:             null,
    knowledge_cutoff:     null,
    features:             { tools: true, vision: false, reasoning: true, prompt_cache: false, sampling: true },
    controls:             { reasoning_effort: [] },
    costs:                { input_cost_per_mtok: null, output_cost_per_mtok: null, cache_input_cost_per_mtok: null },
    estimated_output_tps: null,
    aliases:              [],
    default:              false,
    small_default:        false,
    configured:           true,
    run_default:          false,
    ...overrides,
  } as Model;
}

function render({ admin = true }: { admin?: boolean } = {}) {
  act(() => {
    renderer = TestRenderer.create(
      <AdminProvider value={admin}>
        <MemoryRouter initialEntries={["/settings/models"]}>
          <SettingsModels />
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

function optionValues(label: string): string[] {
  return select(label)
    .findAll((node) => node.type === "option")
    .map((node) => node.props.value as string);
}

function buttons(label: string) {
  return renderer.root.findAll(
    (node) => node.type === "button" && textContent(node) === label,
  );
}

function button(label: string) {
  const found = buttons(label);
  expect(found.length).toBeGreaterThan(0);
  return found[0];
}

function count(text: string, needle: string): number {
  return text.split(needle).length - 1;
}

async function choose(label: string, value: string) {
  await act(async () => {
    select(label).props.onChange({ target: { value } });
  });
}

describe("SettingsModels route", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    providers = [
      provider("anthropic", { priority: 10 }),
      provider("openai", { priority: 5 }),
      provider("gemini", { configured: false }),
    ];
    models = [
      model("anthropic", "claude-sonnet-5.5", { default: true, run_default: true }),
      model("anthropic", "claude-haiku-5", { small_default: true }),
      model("openai", "gpt-5.4", { default: true }),
      model("openai", "gpt-5.4-mini"),
      model("gemini", "gemini-pro", { default: true, configured: false }),
    ];
    runDefault = {
      provider:   "anthropic",
      model:      "claude-sonnet-5.5",
      configured: null,
      source:     "automatic",
      ready:      true,
      in_use:     { provider: "anthropic", model: "claude-sonnet-5.5" },
    };
    runAgent = { backend: "api", acp_agent_id: null, acp_command: null, source: "settings_file" };
    updates = [];
    resets = 0;
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("states the automatic default and where it comes from", () => {
    const text = render();

    expect(select("Default provider").props.value).toBe("anthropic");
    expect(select("Default model").props.value).toBe("claude-sonnet-5.5");
    expect(text).toContain("automatic");
    expect(text).toContain(
      "Automatic: the default of the highest-priority provider that has a working key.",
    );
    expect(text).toContain("The model a run's stages use when the workflow names none.");
    expect(buttons("Reset")).toHaveLength(0);
  });

  test("states a default from settings.toml", () => {
    runDefault = {
      provider:   "openai",
      model:      "gpt-5.4",
      configured: "openai/gpt-5.4",
      source:     "settings_file",
      ready:      true,
      in_use:     { provider: "openai", model: "gpt-5.4" },
    };
    const text = render();

    expect(select("Default provider").props.value).toBe("openai");
    expect(text).toContain("settings.toml");
    expect(text).toContain("This value comes from [run.model] in settings.toml.");
    expect(buttons("Reset")).toHaveLength(0);
  });

  test("states a default saved here, which can be reset", async () => {
    runDefault = {
      provider:   "openai",
      model:      "gpt-5.4",
      configured: "openai/gpt-5.4",
      source:     "web",
      ready:      true,
      in_use:     { provider: "openai", model: "gpt-5.4" },
    };
    const text = render();

    expect(text).toContain("saved here");
    // Unchanged from the stored value: nothing to save.
    expect(button("Save").props.disabled).toBe(true);
    await act(async () => {
      button("Reset").props.onClick();
    });
    expect(resets).toBe(1);
  });

  test("marks one row as the default for runs and words provider defaults apart", () => {
    const text = render();

    expect(count(text, "Default for runs")).toBe(1);
    expect(count(text, "Provider default")).toBe(2);
    expect(text).not.toContain("gemini-pro");
  });

  test("saves the chosen provider and model", async () => {
    render();
    await choose("Default provider", "openai");
    // Choosing a provider picks its own default model.
    expect(select("Default model").props.value).toBe("gpt-5.4");
    await choose("Default model", "gpt-5.4-mini");
    await act(async () => {
      button("Save").props.onClick();
    });

    expect(updates).toEqual([{ provider: "openai", model: "gpt-5.4-mini" }]);
  });

  test("shows a non-admin the default without the controls to change it", () => {
    runDefault = {
      provider:   "openai",
      model:      "gpt-5.4",
      configured: "openai/gpt-5.4",
      source:     "web",
      ready:      true,
      in_use:     { provider: "openai", model: "gpt-5.4" },
    };
    const text = render({ admin: false });

    expect(text).toContain("An admin of this server manages the default model for runs.");
    expect(select("Default provider").props.value).toBe("openai");
    expect(select("Default model").props.value).toBe("gpt-5.4");
    expect(select("Default provider").props.disabled).toBe(true);
    expect(select("Default model").props.disabled).toBe(true);
    expect(text).toContain("saved here");
    expect(buttons("Save")).toHaveLength(0);
    expect(buttons("Reset")).toHaveLength(0);
    expect(buttons("Set as default")).toHaveLength(0);
    expect(count(text, "Default for runs")).toBe(1);
  });

  test("only usable providers are offered", () => {
    render();
    expect(optionValues("Default provider")).toEqual(["anthropic", "openai"]);
  });

  test("sets a row as the default from the table", async () => {
    render();
    // Every row but the default has the action.
    expect(buttons("Set as default")).toHaveLength(3);
    await act(async () => {
      buttons("Set as default")[1].props.onClick();
    });

    expect(updates).toHaveLength(1);
    expect(updates[0].provider).toBe("openai");
  });

  test("warns when the default's provider has no working key and keeps it selectable", () => {
    runDefault = {
      provider:   "gemini",
      model:      "gemini-pro",
      configured: "gemini/gemini-pro",
      source:     "web",
      ready:      false,
      in_use:     { provider: "anthropic", model: "claude-sonnet-5.5" },
    };
    models = models.map((m) => ({ ...m, run_default: false }));
    const text = render();

    expect(text).toContain("Gemini");
    expect(text).toContain("has no working key.");
    expect(text).toContain("Runs that rely on the default will fail.");
    expect(text).toContain("Ask Fabro and pull request text are using");
    expect(text).toContain("anthropic/claude-sonnet-5.5");
    expect(text).toContain("Add secret");
    expect(select("Default provider").props.value).toBe("gemini");
    expect(optionValues("Default provider")).toContain("gemini");
    expect(select("Default model").props.value).toBe("gemini-pro");
    expect(count(text, "Default for runs")).toBe(0);
    // The unusable value itself cannot be saved again.
    expect(button("Save").props.disabled).toBe(true);
  });

  test("says when the default does not name a known model", () => {
    runDefault = {
      provider:   null,
      model:      null,
      configured: "gtp-5.4",
      source:     "settings_file",
      ready:      false,
      in_use:     { provider: "anthropic", model: "claude-sonnet-5.5" },
    };
    const text = render();

    expect(text).toContain("gtp-5.4");
    expect(text).toContain("is not a model this server knows.");
  });

  test("notes that runs use an ACP agent by default", () => {
    runAgent = { backend: "acp", acp_agent_id: "claude", acp_command: null, source: "web" };
    const text = render();

    expect(text).toContain("Runs use the ACP agent");
    expect(text).toContain("claude");
    expect(text).toContain("This model applies to stages that run on the API.");
  });
});
