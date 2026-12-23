import { afterEach, describe, expect, mock, test } from "bun:test";
import TestRenderer from "react-test-renderer";

import type {
  RunUsage,
  RunUsageStage,
  StageTiming,
  Usage,
} from "@qltysh/fabro-api-client";

import { makeUsage } from "../lib/test-fixtures";

function stageTiming(wall_time_ms = 0, inference_time_ms = 0, tool_time_ms = 0): StageTiming {
  return {
    wall_time_ms,
    inference_time_ms,
    tool_time_ms,
    active_time_ms: inference_time_ms + tool_time_ms,
  };
}

let currentUsage: RunUsage | undefined;

mock.module("../lib/queries", () => ({
  useRunUsage: () => ({ data: currentUsage }),
}));

const { default: RunUsageRoute } = await import("./run-usage");

function runUsage(overrides: Partial<RunUsage> = {}): RunUsage {
  return {
    stages: [],
    totals: {
      timing: stageTiming(),
      usage: makeUsage(),
    },
    by_model: [],
    sandboxes: [],
    ...overrides,
  };
}

function renderUsage(data: RunUsage): TestRenderer.ReactTestRenderer {
  currentUsage = data;
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

  let renderer: TestRenderer.ReactTestRenderer | undefined;
  TestRenderer.act(() => {
    renderer = TestRenderer.create(<RunUsageRoute params={{ id: "run_1" }} />);
  });
  return renderer!;
}

function textFromNode(node: ReturnType<TestRenderer.ReactTestRenderer["toJSON"]>): string {
  if (!node) return "";
  if (typeof node === "string") return node;
  if (Array.isArray(node)) return node.map(textFromNode).join(" ");
  return (node.children ?? []).map(textFromNode).join(" ");
}

function textFromInstance(node: TestRenderer.ReactTestInstance): string {
  return node.children
    .map((child) => (typeof child === "string" ? child : textFromInstance(child)))
    .join("");
}

describe("RunUsage", () => {
  afterEach(() => {
    currentUsage = undefined;
    delete (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT;
  });

  test("shows a no-model-usage empty state when every stage called no model", () => {
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "start", name: "start" },
            model: null,
            usage: makeUsage(),
            timing: stageTiming(),
            state: "succeeded",
          },
          {
            stage: { id: "command", name: "command" },
            model: null,
            usage: makeUsage(),
            timing: stageTiming(61000),
            state: "succeeded",
          },
        ],
        totals: {
          timing: stageTiming(61000),
          usage: makeUsage(),
        },
      }),
    );

    const text = textFromNode(renderer.toJSON());
    expect(text).toContain("No model usage");
    expect(text).toContain("This run didn't call any AI models.");
    expect(text).not.toContain("No stages yet");
    expect(text).not.toContain("By model");
    expect(text).not.toContain("start");
    expect(text).not.toContain("command");
  });

  test("renders mixed LLM and non-LLM rows while counting only LLM rows by model", () => {
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "start", name: "start" },
            model: null,
            usage: makeUsage(),
            timing: stageTiming(),
            state: "succeeded",
          },
          {
            stage: { id: "agent", name: "agent" },
            model: {
              provider: "anthropic",
              model_id: "claude-sonnet-4-5",
            },
            usage: makeUsage({ input: 1200, output: 300 }, 240000),
            timing: stageTiming(42000),
            state: "succeeded",
          },
        ],
        totals: {
          timing: stageTiming(42000),
          usage: makeUsage({ input: 1200, output: 300 }, 240000),
        },
        by_model: [
          {
            model: {
              provider: "anthropic",
              model_id: "claude-sonnet-4-5",
            },
            stages: 1,
            usage: makeUsage({ input: 1200, output: 300 }, 240000),
          },
        ],
      }),
    );

    const text = textFromNode(renderer.toJSON());
    expect(text).not.toContain("start");
    expect(text).toContain("agent");
    expect(text).toContain("By model");
    expect(text).toContain("$0.24");
    // A catalog estimate carries no source tag.
    expect(text).not.toContain("reported");

    const footers = renderer.root.findAll((node) => node.type === "tfoot");
    const byModelFooterCells = footers[1].findAll((node) => node.type === "td");
    expect(textFromInstance(byModelFooterCells[1])).toBe("1");
  });

  test("tags a provider-reported cost with its source", () => {
    const reported = makeUsage({ input: 1200, output: 300 }, {
      usd_micros: 240000,
      source: "provider",
    });
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "agent", name: "agent" },
            model: { provider: "openrouter", model_id: "kimi-k3" },
            usage: reported,
            timing: stageTiming(42000),
            state: "succeeded",
          },
        ],
        totals: { timing: stageTiming(42000), usage: reported },
        by_model: [
          {
            model: { provider: "openrouter", model_id: "kimi-k3" },
            stages: 1,
            usage: reported,
          },
        ],
      }),
    );

    const text = textFromNode(renderer.toJSON());
    expect(text).toContain("$0.24");
    expect(text).toContain("reported");
  });

  test("says unknown for a total whose cost is unknown, not zero", () => {
    // One stage priced from the catalog, one the catalog could not price:
    // the rows keep their own costs and the total has none.
    const priced = makeUsage({ input: 1200, output: 300 }, 240000);
    const unpriced = makeUsage({ input: 500, output: 50 });
    const total = makeUsage({ input: 1700, output: 350 });
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "plan", name: "plan" },
            model: { provider: "openai", model_id: "gpt-5.4" },
            usage: priced,
            timing: stageTiming(1000),
            state: "succeeded",
          },
          {
            stage: { id: "work", name: "work" },
            model: { provider: "openai", model_id: "mystery" },
            usage: unpriced,
            timing: stageTiming(2000),
            state: "succeeded",
          },
        ],
        totals: { timing: stageTiming(3000), usage: total },
        by_model: [
          { model: { provider: "openai", model_id: "gpt-5.4" }, stages: 1, usage: priced },
          { model: { provider: "openai", model_id: "mystery" }, stages: 1, usage: unpriced },
        ],
      }),
    );

    const text = textFromNode(renderer.toJSON());
    expect(text).toContain("$0.24");
    expect(text).toContain("unknown");
    expect(text).not.toContain("$0.00");

    const footers = renderer.root.findAll((node) => node.type === "tfoot");
    const footerCells = footers[0].findAll((node) => node.type === "td");
    expect(textFromInstance(footerCells[4])).toBe("unknown");
  });

  describe("ACP stages", () => {
    const ACP_MODEL = { provider: "acp", model_id: "claude-sonnet-5-5" };

    function acpStage(usage: Usage, overrides: Partial<RunUsageStage> = {}): RunUsageStage {
      return {
        stage: { id: "review", name: "review" },
        model: ACP_MODEL,
        usage,
        timing: stageTiming(5000),
        state: "succeeded",
        ...overrides,
      };
    }

    /** The text of the main table's body row cells, by column. */
    function rowCells(renderer: TestRenderer.ReactTestRenderer, row = 0): string[] {
      const body = renderer.root.findAll((node) => node.type === "tbody")[0];
      const tr = body.findAll((node) => node.type === "tr")[row];
      return tr.findAll((node) => node.type === "td").map(textFromInstance);
    }

    function footerCells(renderer: TestRenderer.ReactTestRenderer): string[] {
      const footer = renderer.root.findAll((node) => node.type === "tfoot")[0];
      return footer.findAll((node) => node.type === "td").map(textFromInstance);
    }

    test("a finished ACP stage that reported nothing has a row naming its model", () => {
      const renderer = renderUsage(
        runUsage({
          stages: [acpStage(makeUsage())],
          totals: { timing: stageTiming(5000), usage: makeUsage() },
        }),
      );

      const text = textFromNode(renderer.toJSON());
      expect(text).not.toContain("No model usage");
      const cells = rowCells(renderer);
      expect(cells[0]).toBe("review");
      expect(cells[1]).toContain("acp:claude-sonnet-5-5");
      expect(cells[1]).toContain("ACP");
      expect(cells[2]).toBe("not reported");
      expect(cells[4]).toBe("not reported");
      expect(text).not.toContain("0 / 0");
      // No row reported tokens or a cost: the totals are dashes, with the note.
      const footer = footerCells(renderer);
      expect(footer[2]).toBe("—");
      expect(footer[4]).toContain("—");
      expect(footer[4]).toContain("Excludes 1 ACP stage that reported no cost.");
    });

    test("shows the tokens and the reported cost an agent sent", () => {
      const usage = makeUsage({ input: 1200, output: 300 }, { usd_micros: 240000, source: "provider" });
      const renderer = renderUsage(
        runUsage({
          stages: [acpStage(usage)],
          totals: { timing: stageTiming(5000), usage },
          by_model: [{ model: ACP_MODEL, stages: 1, usage }],
        }),
      );

      const cells = rowCells(renderer);
      expect(cells[2]).toContain("1.2k");
      expect(cells[4]).toContain("$0.24");
      expect(cells[4]).toContain("reported");
      expect(footerCells(renderer)[4]).not.toContain("Excludes");
    });

    test("decides each cell on its own: tokens and no cost", () => {
      const usage = makeUsage({ input: 1200, output: 300 });
      const renderer = renderUsage(
        runUsage({
          stages: [acpStage(usage)],
          totals: { timing: stageTiming(5000), usage },
          by_model: [{ model: ACP_MODEL, stages: 1, usage }],
        }),
      );

      const cells = rowCells(renderer);
      expect(cells[2]).toContain("1.2k");
      expect(cells[4]).toBe("not reported");
      expect(textFromNode(renderer.toJSON())).not.toContain("unknown");
    });

    test("decides each cell on its own: a cost and no tokens", () => {
      const usage = makeUsage({}, { usd_micros: 500000, source: "provider" });
      const renderer = renderUsage(
        runUsage({
          stages: [acpStage(usage)],
          totals: { timing: stageTiming(5000), usage },
          by_model: [{ model: ACP_MODEL, stages: 1, usage }],
        }),
      );

      const cells = rowCells(renderer);
      expect(cells[2]).toBe("not reported");
      expect(cells[4]).toContain("$0.50");
      expect(cells[4]).toContain("reported");
    });

    test("an in-flight ACP row names its model and the cost reported so far", () => {
      const usage = makeUsage({}, { usd_micros: 120000, source: "provider" });
      const renderer = renderUsage(
        runUsage({
          stages: [acpStage(usage, { state: "running", started_at: new Date().toISOString() })],
          totals: { timing: stageTiming(), usage },
          by_model: [{ model: ACP_MODEL, stages: 1, usage }],
        }),
      );

      const cells = rowCells(renderer);
      expect(cells[1]).toContain("acp:claude-sonnet-5-5");
      expect(cells[2]).toBe("not reported");
      expect(cells[4]).toContain("$0.12");
    });

    test("totals sum the priced rows and say which ACP stages reported no cost", () => {
      const priced = makeUsage({ input: 1200, output: 300 }, 240000);
      const acp = makeUsage({ input: 500, output: 50 });
      // The server's total has no cost: one part was unpriced.
      const total = makeUsage({ input: 1700, output: 350 });
      const renderer = renderUsage(
        runUsage({
          stages: [
            {
              stage: { id: "plan", name: "plan" },
              model: { provider: "openai", model_id: "gpt-5.4" },
              usage: priced,
              timing: stageTiming(1000),
              state: "succeeded",
            },
            acpStage(acp),
          ],
          totals: { timing: stageTiming(6000), usage: total },
          by_model: [
            { model: { provider: "openai", model_id: "gpt-5.4" }, stages: 1, usage: priced },
            { model: ACP_MODEL, stages: 1, usage: acp },
          ],
        }),
      );

      const footer = footerCells(renderer);
      expect(footer[2]).toContain("1.7k");
      expect(footer[4]).toContain("$0.24");
      expect(footer[4]).toContain("Excludes 1 ACP stage that reported no cost.");
    });

    test("totals stay unknown when an API row is unpriced", () => {
      const unpriced = makeUsage({ input: 500, output: 50 });
      const acp = makeUsage({ input: 100, output: 10 });
      const total = makeUsage({ input: 600, output: 60 });
      const renderer = renderUsage(
        runUsage({
          stages: [
            {
              stage: { id: "work", name: "work" },
              model: { provider: "openai", model_id: "mystery" },
              usage: unpriced,
              timing: stageTiming(1000),
              state: "succeeded",
            },
            acpStage(acp),
          ],
          totals: { timing: stageTiming(6000), usage: total },
          by_model: [
            { model: { provider: "openai", model_id: "mystery" }, stages: 1, usage: unpriced },
            { model: ACP_MODEL, stages: 1, usage: acp },
          ],
        }),
      );

      expect(footerCells(renderer)[4]).toContain("unknown");
    });

    test("an ACP row and an API row of the same model name are told apart", () => {
      const api = makeUsage({ input: 1200, output: 300 }, 240000);
      const acp = makeUsage({ input: 500, output: 50 });
      const apiModel = { provider: "anthropic", model_id: "claude-sonnet-5-5" };
      const renderer = renderUsage(
        runUsage({
          stages: [
            {
              stage: { id: "plan", name: "plan" },
              model: apiModel,
              usage: api,
              timing: stageTiming(1000),
              state: "succeeded",
            },
            acpStage(acp),
          ],
          totals: { timing: stageTiming(6000), usage: makeUsage({ input: 1700, output: 350 }) },
          by_model: [
            { model: apiModel, stages: 1, usage: api },
            { model: ACP_MODEL, stages: 1, usage: acp },
          ],
        }),
      );

      expect(rowCells(renderer, 0)[1]).toBe("anthropic:claude-sonnet-5-5");
      expect(rowCells(renderer, 1)[1]).toContain("acp:claude-sonnet-5-5");
      expect(rowCells(renderer, 1)[1]).toContain("ACP");
    });
  });

  test("an in-flight API row with a model and no response yet shows dashes, not zeros", () => {
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "plan", name: "plan" },
            model: { provider: "openai", model_id: "gpt-5.4" },
            usage: makeUsage(),
            timing: stageTiming(),
            started_at: new Date().toISOString(),
            state: "running",
          },
        ],
      }),
    );

    const body = renderer.root.findAll((node) => node.type === "tbody")[0];
    const cells = body.findAll((node) => node.type === "td").map(textFromInstance);
    expect(cells[1]).toBe("openai:gpt-5.4");
    expect(cells[2]).toBe("— / —");
    expect(cells[4]).toBe("—");
  });

  test("a finished row whose cost is exactly zero has usage and shows", () => {
    const free = makeUsage({}, 0);
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "free", name: "free" },
            model: { provider: "openai", model_id: "gpt-5.4" },
            usage: free,
            timing: stageTiming(1000),
            state: "succeeded",
          },
        ],
        totals: { timing: stageTiming(1000), usage: free },
        by_model: [{ model: { provider: "openai", model_id: "gpt-5.4" }, stages: 1, usage: free }],
      }),
    );

    const text = textFromNode(renderer.toJSON());
    expect(text).not.toContain("No model usage");
    expect(text).toContain("$0.00");
  });

  test("keeps the empty state for runs with no stages", () => {
    const renderer = renderUsage(runUsage());

    const text = textFromNode(renderer.toJSON());
    expect(text).toContain("No stages yet");
    expect(text).toContain("Stages will appear as soon as the run starts executing.");
  });

  test("renders an in-flight row with live usage and includes its elapsed time in the footer", () => {
    const originalNow = Date.now;
    // Pin "now" to 30s after the in-flight row started.
    const startedAt = "2026-04-29T12:00:00.000Z";
    const fakeNow = new Date("2026-04-29T12:00:30.000Z").getTime();
    Date.now = () => fakeNow;

    try {
      const renderer = renderUsage(
        runUsage({
          stages: [
            {
              stage: { id: "in-flight", name: "in-flight" },
              model: {
                provider: "anthropic",
                model_id: "claude-opus-4-6",
                speed: "fast",
              },
              usage: makeUsage({ input: 1200, output: 300 }, 240000),
              timing: stageTiming(),
              started_at: startedAt,
              state: "running",
            },
          ],
          totals: {
            timing: stageTiming(),
            usage: makeUsage({ input: 1200, output: 300 }, 240000),
          },
          by_model: [
            {
              model: {
                provider: "anthropic",
                model_id: "claude-opus-4-6",
                speed: "fast",
              },
              stages: 1,
              usage: makeUsage({ input: 1200, output: 300 }, 240000),
            },
          ],
        }),
      );

      const text = textFromNode(renderer.toJSON());
      // Empty-state must NOT show — the table should appear as soon as the
      // first stage starts.
      expect(text).not.toContain("No stages yet");
      expect(text).toContain("in-flight");
      expect(text).toContain("anthropic:claude-opus-4-6 · fast");
      expect(text).toContain("1.2k");
      expect(text).toContain("0.3k");
      expect(text).toContain("$0.24");
      expect(text).toContain("By model");

      // Both the row's runtime cell and the footer total should reflect
      // ~30s elapsed since started_at.
      expect(text).toContain("30s");

      const footers = renderer.root.findAll((node) => node.type === "tfoot");
      const footerCells = footers[0].findAll((node) => node.type === "td");
      // The Run time column in the footer is index 3 (Total / [empty Model] /
      // Tokens / Run time / Cost).
      const footerRuntime = textFromInstance(footerCells[3]);
      expect(footerRuntime).toContain("30s");
    } finally {
      Date.now = originalNow;
    }
  });
  test("a run with only sandbox usage shows the sandbox section with its totals", () => {
    const renderer = renderUsage(
      runUsage({
        sandboxes: [
          {
            provider: "boat",
            sandbox_id: "bx_23456789",
            size: "small",
            billed_seconds: 1800,
            machine_seconds: 3600,
            cost: { usd_micros: 18_000, source: "provider" },
            peak_cpu: 97.4,
            peak_memory_bytes: 3 * 1024 * 1024 * 1024,
            oom_kills: 2,
            running: false,
            captured_at: "2026-12-22T10:00:00Z",
          },
        ],
        sandbox_cost: { usd_micros: 18_000, source: "provider" },
      }),
    );
    const text = textFromNode(renderer.toJSON());
    expect(text).not.toContain("No stages yet");
    expect(text).toContain("bx_23456789");
    expect(text).toContain("Boat");
    expect(text).toContain("small");
    expect(text).toContain("30m");
    expect(text).toContain("(1h up)");
    expect(text).toContain("97%");
    expect(text).toContain("3 GiB");
    expect(text).toContain("Sandbox total");
    expect(text).toContain("Run total");
    expect(text.match(/\$0\.02/g)?.length).toBe(3);
  });

  test("the run total is unknown when a used sandbox has no cost", () => {
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "plan", name: "plan" },
            model: { provider: "anthropic", model_id: "claude-opus-4-6" },
            usage: makeUsage({ input: 1000, output: 100 }, 240_000),
            timing: stageTiming(1000),
            state: "succeeded",
          },
        ],
        totals: { timing: stageTiming(1000), usage: makeUsage({ input: 1000, output: 100 }, 240_000) },
        by_model: [
          {
            model: { provider: "anthropic", model_id: "claude-opus-4-6" },
            stages: 1,
            usage: makeUsage({ input: 1000, output: 100 }, 240_000),
          },
        ],
        sandboxes: [
          {
            provider: "boat",
            sandbox_id: "bx_1",
            billed_seconds: 60,
            running: true,
            captured_at: "2026-12-22T10:00:00Z",
          },
        ],
      }),
    );
    const footers = renderer.root.findAll((node) => node.type === "tfoot");
    const sandboxFooter = textFromInstance(footers[footers.length - 1]);
    expect(sandboxFooter).toContain("Run total");
    expect(sandboxFooter).toContain("unknown");
    expect(textFromNode(renderer.toJSON())).toContain("running");
  });

  test("an ACP stage that reported no cost is left out of the run total, not made unknown", () => {
    const acpModel = { provider: "acp", model_id: "claude-sonnet-5-5" };
    const acpUsage = makeUsage({ input: 400, output: 40 });
    const renderer = renderUsage(
      runUsage({
        stages: [
          {
            stage: { id: "review", name: "review" },
            model: acpModel,
            usage: acpUsage,
            timing: stageTiming(5000),
            state: "succeeded",
          },
        ],
        totals: { timing: stageTiming(5000), usage: acpUsage },
        by_model: [{ model: acpModel, stages: 1, usage: acpUsage }],
        sandboxes: [
          {
            provider: "boat",
            sandbox_id: "bx_1",
            billed_seconds: 600,
            cost: { usd_micros: 6_000, source: "provider" },
            running: false,
            captured_at: "2026-12-22T10:00:00Z",
          },
        ],
        sandbox_cost: { usd_micros: 6_000, source: "provider" },
      }),
    );
    const footers = renderer.root.findAll((node) => node.type === "tfoot");
    const sandboxFooter = textFromInstance(footers[footers.length - 1]);
    expect(sandboxFooter).toContain("Run total");
    expect(sandboxFooter).not.toContain("unknown");
    expect(sandboxFooter.match(/\$0\.01/g)?.length).toBe(2);
    expect(sandboxFooter).toContain("Excludes 1 ACP stage that reported no cost.");
  });
});
