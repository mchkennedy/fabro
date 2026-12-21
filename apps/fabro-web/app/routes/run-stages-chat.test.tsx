import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { StageState } from "@qltysh/fabro-api-client";

import type { Stage } from "../lib/stage-sidebar";
import { makeUsage } from "../lib/test-fixtures";
import { StageChatView } from "./run-stages";

function stage(overrides: Partial<Stage> = {}): Stage {
  return {
    id: "plan@1",
    name: "Plan",
    handler: "agent",
    status: StageState.SUCCEEDED,
    duration: "1m 12s",
    visit: 1,
    nodeId: "plan",
    graphVisit: 1,
    resumedFromStageId: null,
    startedAt: "2026-04-09T12:00:00Z",
    providerUsed: null,
    usage: makeUsage(),
    ...overrides,
  };
}

describe("StageChatView", () => {
  test("shows a completed stage duration when the final assistant turn has no tokens", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[
          {
            kind: "assistant",
            ts: "2026-04-09T12:00:01Z",
            content: "Finished",
            inputTokens: 0,
            outputTokens: 0,
            toolCallCount: null,
            reasoning: null,
          },
          {
            kind: "tool",
            ts: "2026-04-09T12:00:02Z",
            toolName: "shell",
            input: "{}",
            result: "ok",
            isError: false,
            durationMs: 5,
          },
        ]}
        pendingTools={[]}
        stage={stage()}
      />,
    );

    expect(html).toContain("1m 12s");
  });

  test("renders no node for a text-free assistant turn between tool batches", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[
          {
            kind: "tool",
            ts: "2026-04-09T12:00:01Z",
            toolName: "shell",
            input: "{}",
            result: "ok",
            isError: false,
            durationMs: 5,
          },
          {
            kind: "assistant",
            ts: "2026-04-09T12:00:02Z",
            content: "   ",
            inputTokens: 0,
            outputTokens: 0,
            toolCallCount: 1,
            reasoning: null,
          },
          {
            kind: "tool",
            ts: "2026-04-09T12:00:03Z",
            toolName: "shell",
            input: "{}",
            result: "ok",
            isError: false,
            durationMs: 5,
          },
          {
            kind: "assistant",
            ts: "2026-04-09T12:00:04Z",
            content: "Done",
            inputTokens: 10,
            outputTokens: 20,
            toolCallCount: null,
            reasoning: null,
          },
        ]}
        pendingTools={[]}
        stage={stage()}
      />,
    );

    // The boundary keeps the two batches as separate chips, but contributes
    // no element of its own between them.
    expect(html.match(/1 tool call/g)).toHaveLength(2);
    expect(html).not.toContain('class="prose prose-sm max-w-none"');
    expect(html.match(/class="prose /g)).toHaveLength(1);
    expect(html).toContain("Done");
  });

  test("connects a long prompt's expand button to its controlled content", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[
          {
            kind: "system",
            ts: "2026-04-09T12:00:00Z",
            content: "x".repeat(281),
          },
        ]}
        pendingTools={[]}
        stage={stage()}
      />,
    );

    const controls = html.match(/aria-controls="([^"]+)"/)?.[1];
    expect(controls).toBeDefined();
    expect(html).toContain(`id="${controls}"`);
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain("Show all (281 characters)");
  });

  test("announces in-progress tool calls as a polite live status", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[]}
        pendingTools={[
          {
            toolCallId: "call-1",
            toolName: "shell",
            input: JSON.stringify({ command: "cargo build" }),
          },
        ]}
        stage={stage({ status: StageState.RUNNING, duration: "--" })}
      />,
    );

    expect(html).toContain('role="status"');
    expect(html).toContain('aria-live="polite"');
    expect(html).toContain("1 tool call in progress");
  });
});

describe("StageChatView on a live ACP stage", () => {
  const prompt = { kind: "system" as const, ts: "2026-04-09T12:00:00Z", content: "Implement it" };
  const message = {
    kind: "assistant" as const,
    ts: "2026-04-09T12:00:05Z",
    content: "On it.",
    inputTokens: 0,
    outputTokens: 0,
    toolCallCount: null,
    reasoning: null,
  };
  const acpProvider = { mode: "acp", provider: "anthropic", model: "claude" } as Stage["providerUsed"];

  test("a running stage with nothing recorded says it is connecting, never blank", () => {
    const html = renderToStaticMarkup(
      <StageChatView turns={[]} pendingTools={[]} stage={stage({ status: StageState.RUNNING, duration: "--" })} />,
    );
    expect(html).toContain("Connecting to agent…");
    expect(html).not.toContain("No agent activity recorded");
  });

  test("an ACP stage says it is connecting to the ACP agent until the agent speaks", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[prompt]}
        pendingTools={[]}
        stage={stage({ status: StageState.RUNNING, providerUsed: acpProvider })}
      />,
    );
    expect(html).toContain("Implement it");
    expect(html).toContain("Connecting to ACP agent…");
  });

  test("once the agent has spoken, a live stage shows it is working", () => {
    const html = renderToStaticMarkup(
      <StageChatView turns={[prompt, message]} pendingTools={[]} stage={stage({ status: StageState.RUNNING })} />,
    );
    expect(html).toContain("On it.");
    expect(html).toContain("Working…");
  });

  test("live tool lines replace the working indicator", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[prompt, message]}
        pendingTools={[{ toolCallId: "t1", toolName: "Bash", input: '{"command":"cargo test"}' }]}
        stage={stage({ status: StageState.RUNNING })}
      />,
    );
    expect(html).toContain("cargo test");
    expect(html).not.toContain("Working…");
  });

  test("a stage awaiting input is live but static", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[prompt, message]}
        pendingTools={[{ toolCallId: "t1", toolName: "Bash", input: "{}" }]}
        stage={stage({ status: StageState.AWAITING_INPUT })}
      />,
    );
    // In flight: the tool line shows, and the final-answer footer does not.
    expect(html).toContain("1 tool call in progress");
    expect(html).not.toContain("1m 12s");

    const idle = renderToStaticMarkup(
      <StageChatView turns={[prompt, message]} pendingTools={[]} stage={stage({ status: StageState.AWAITING_INPUT })} />,
    );
    expect(idle).toContain("Awaiting input");
    expect(idle).not.toContain("Working…");
  });

  test("a settled stage shows no live indicator", () => {
    const html = renderToStaticMarkup(
      <StageChatView turns={[prompt, message]} pendingTools={[]} stage={stage()} />,
    );
    expect(html).not.toContain("Working…");
    expect(html).not.toContain("Connecting");
  });

  test("a thought renders as a collapsed Thinking block", () => {
    const html = renderToStaticMarkup(
      <StageChatView
        turns={[prompt, { kind: "thought", ts: "2026-04-09T12:00:03Z", content: "Read the spec first." }, message]}
        pendingTools={[]}
        stage={stage()}
      />,
    );
    expect(html).toContain("<details");
    expect(html).not.toContain("<details open");
    expect(html).toContain("Thinking");
    expect(html).toContain("Read the spec first.");
    expect(html.indexOf("Read the spec first.")).toBeLessThan(html.indexOf("On it."));
  });
});
