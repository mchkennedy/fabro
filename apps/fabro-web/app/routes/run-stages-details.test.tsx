import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";

import type {
  Usage,
  ReasoningOutput,
  StageModelUsage,
} from "@qltysh/fabro-api-client";

import { makeUsage } from "../lib/test-fixtures";
import { EventDetails, ModelUsagePopover, StageMcpServers } from "./run-stages";

const RUN_START = "2026-04-09T12:00:00Z";

function assistantMarkup(reasoning: ReasoningOutput | null): string {
  return renderToStaticMarkup(
    <EventDetails
      turn={{
        kind: "assistant",
        ts: "2026-04-09T12:00:05Z",
        content: "Refactored the auth module.",
        inputTokens: 120,
        outputTokens: 30,
        toolCallCount: null,
        reasoning,
      }}
      runStart={RUN_START}
    />,
  );
}

describe("EventDetails reasoning", () => {
  test("shows nothing when the response disclosed no reasoning", () => {
    const html = assistantMarkup(null);

    expect(html).toContain("Refactored the auth module.");
    expect(html).not.toContain("Reasoning");
  });

  test("labels a trace-only response Reasoning, not Reasoning trace", () => {
    const html = assistantMarkup({ trace: "Considered A." });

    expect(html).toContain("Reasoning");
    expect(html).not.toContain("Reasoning trace");
    expect(html).toContain("Considered A.");
  });

  test("distinguishes the summary from the verbatim trace when both arrive", () => {
    const html = assistantMarkup({
      summary: "Checked the config.",
      trace: "Considered A.",
    });

    expect(html).toContain("Reasoning trace");
    expect(html).toContain("Checked the config.");
    expect(html).toContain("Considered A.");
  });

  test("renders short reasoning in full, with no disclosure control", () => {
    const html = assistantMarkup({ trace: "Considered A." });

    expect(html).not.toContain("Show all");
    expect(html).not.toContain("aria-expanded");
  });

  test("connects a long trace's expand button to its controlled content", () => {
    const trace = "x".repeat(281);
    const html = assistantMarkup({ trace });

    const controls = html.match(/aria-controls="([^"]+)"/)?.[1];
    expect(controls).toBeDefined();
    expect(html).toContain(`id="${controls}"`);
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain("Show all (281 characters)");
    // Collapsed, so the preview is truncated rather than the whole trace.
    expect(html).not.toContain(trace);
    expect(html).toContain(`${"x".repeat(280)}…`);
  });
});

const PROVIDER_USED: StageModelUsage = {
  mode: "agent",
  provider: "moonshot",
  model: "kimi-k3",
  reasoning_effort: "max",
};

function popoverMarkup(usage: Usage): string {
  return renderToStaticMarkup(
    <ModelUsagePopover providerUsed={PROVIDER_USED} usage={usage} />,
  );
}

describe("ModelUsagePopover usage", () => {
  test("shows the visit's token buckets and cost next to the model", () => {
    const html = popoverMarkup(
      makeUsage(
        {
          input: 28_640,
          output: 7_550,
          reasoning: 1_200,
          cache_read: 4_800,
          cache_write: 1_500,
        },
        720_000,
      ),
    );

    expect(html).toContain("kimi-k3");
    expect(html).toContain("Cache read");
    expect(html).toContain("4.8k");
    expect(html).toContain("Cache creation");
    expect(html).toContain("1.5k");
    expect(html).toContain("Uncached");
    expect(html).toContain("28.6k");
    // Output folds in reasoning tokens, matching the Usage tab.
    expect(html).toContain("Output");
    expect(html).toContain("8.8k");
    expect(html).toContain("Cost");
    expect(html).toContain("$0.72");
  });

  test("omits the token section for a stage that called no model", () => {
    const html = popoverMarkup(makeUsage());

    expect(html).toContain("kimi-k3");
    expect(html).not.toContain("Tokens");
    expect(html).not.toContain("Cost");
  });

  test("still shows tokens when nothing priced the stage", () => {
    const html = popoverMarkup(
      makeUsage({ input: 1_000, output: 500 }),
    );

    expect(html).toContain("Uncached");
    expect(html).toContain("1.0k");
    expect(html).not.toContain("Cost");
  });

  test("shows a provider-reported cost when token counts are unavailable", () => {
    const html = popoverMarkup(
      makeUsage({}, { usd_micros: 720_000, source: "provider" }),
    );

    expect(html).toContain("kimi-k3");
    expect(html).toContain("Cost");
    expect(html).toContain("$0.72");
  });
});

describe("ModelUsagePopover on ACP", () => {
  const acpUsed = (model: string): StageModelUsage => ({ mode: "acp", provider: "acp", model });

  test("labels the agent's program Agent", () => {
    const html = renderToStaticMarkup(
      <ModelUsagePopover
        providerUsed={acpUsed("claude-code-acp")}
        usage={makeUsage()}
        acpModelNames={new Set(["claude-sonnet-5-5"])}
      />,
    );
    expect(html).toContain("claude-code-acp");
    expect(html).toMatch(/Agent<\/[^>]+>(<[^>]+>)*claude-code-acp/);
  });

  test("labels a model the agent was selected on or reported Model", () => {
    const html = renderToStaticMarkup(
      <ModelUsagePopover
        providerUsed={acpUsed("claude-sonnet-5-5")}
        usage={makeUsage()}
        acpModelNames={new Set(["claude-sonnet-5-5"])}
      />,
    );
    expect(html).toMatch(/Model<\/[^>]+>(<[^>]+>)*claude-sonnet-5-5/);
  });
});

describe("StageMcpServers", () => {
  test("names the offered servers and why the others were not offered", () => {
    const html = renderToStaticMarkup(
      <StageMcpServers
        report={{
          offered: [{ name: "docs", transport: "http" }],
          dropped: [{ name: "fabro", transport: "auto", reason: "no route to the server" }],
        }}
      />,
    );
    expect(html).toContain("MCP servers: docs (http)");
    expect(html).toContain("Not offered: fabro (auto): no route to the server");
  });

  test("says when nothing was offered", () => {
    const html = renderToStaticMarkup(
      <StageMcpServers report={{ offered: [], dropped: [] }} />,
    );
    expect(html).toContain("none offered");
  });
});
