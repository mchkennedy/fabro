import { describe, expect, test } from "bun:test";

import { ApiError } from "./api-client";
import {
  applyTurnEvent,
  createAskFabroAdapter,
} from "./ask-fabro-runtime";
import type { SessionStreamEvent } from "./session-stream";

function event(name: string, properties: Record<string, unknown>): SessionStreamEvent {
  return {
    seq: 1,
    session_id: "01HZX6M0P7SE4VJ9Y3X2B8E9QF",
    run_id: "run_1",
    ts: "2026-12-09T12:00:00Z",
    event: name,
    properties,
  } as unknown as SessionStreamEvent;
}

function emptyAcc() {
  return {
    activeTextIndex: null,
    parts: [],
    toolCallIndex: new Map(),
  } as Parameters<typeof applyTurnEvent>[0];
}

describe("applyTurnEvent on an ACP session", () => {
  test("a notice is its own note and ends the streaming text part", () => {
    const acc = emptyAcc();
    applyTurnEvent(acc, event("run.session.assistant_delta", { delta: "Looking" }));
    expect(
      applyTurnEvent(
        acc,
        event("run.session.notice", {
          level: "warning",
          code: "workspace_changed",
          message: "The workspace changed.",
        }),
      ),
    ).toBe(true);
    applyTurnEvent(acc, event("run.session.assistant_delta", { delta: "Done" }));

    expect(acc.parts).toEqual([
      { type: "text", text: "Looking" },
      { type: "text", text: "_Warning: The workspace changed._" },
      { type: "text", text: "Done" },
    ]);
  });

  test("an info notice reads as a note, and an empty one is ignored", () => {
    const acc = emptyAcc();
    applyTurnEvent(
      acc,
      event("run.session.notice", { level: "info", message: "Rejected a write." }),
    );
    expect(applyTurnEvent(acc, event("run.session.notice", {}))).toBe(false);
    expect(acc.parts).toEqual([{ type: "text", text: "_Note: Rejected a write._" }]);
  });
});

describe("createAskFabroAdapter on an ACP run", () => {
  test("a fresh session names no model, so the server puts it on the run's agent", async () => {
    let createBody: { title?: string; model?: string } | null = null;
    const store: Record<string, string> = {};
    const adapter = createAskFabroAdapter({
      runId: "r_acp",
      defaultModel: "claude-haiku-4-5",
      backend: "acp",
      persistedSession: {
        read: (runId) => store[runId] ?? null,
        write: (runId, sessionId) => {
          store[runId] = sessionId;
        },
        clear: (runId) => {
          delete store[runId];
        },
      },
      createSession: async (_runId, body) => {
        createBody = body;
        return { id: "ses_acp" };
      },
      streamSessionTurnImpl: async (args) => {
        args.onEvent(event("run.session.assistant_delta", { delta: "Hi" }));
        return { turnId: "turn_1" };
      },
    });

    type RunArgs = Parameters<typeof adapter.run>[0];
    const result = adapter.run({
      messages: [{ role: "user", content: [{ type: "text", text: "Hello" }] }],
      abortSignal: new AbortController().signal,
      runConfig: {},
      context: { tools: [] } as unknown as RunArgs["context"],
      unstable_getMessage: () => ({}) as never,
    } as unknown as RunArgs);
    if (!(Symbol.asyncIterator in result)) {
      throw new Error("expected async iterator");
    }
    for await (const _ of result) {
      // drain
    }

    expect(createBody).toEqual({ title: "Ask Fabro" });
    expect(store["r_acp"]).toBe("ses_acp");
  });

  test("a session someone else owns is forgotten so the next turn starts the viewer's own", async () => {
    const store: Record<string, string> = { r_acp: "ses_alice" };
    const adapter = createAskFabroAdapter({
      runId: "r_acp",
      backend: "acp",
      persistedSession: {
        read: (runId) => store[runId] ?? null,
        write: (runId, sessionId) => {
          store[runId] = sessionId;
        },
        clear: (runId) => {
          delete store[runId];
        },
      },
      createSession: async () => ({ id: "ses_bob" }),
      streamSessionTurnImpl: async () => {
        throw new ApiError({
          status: 403,
          message:
            "This conversation runs on alice's ACP agent credentials, so only they can continue it. Start your own conversation to ask about this run.",
          requestId: null,
          body: { errors: [{ code: "session_owner_only" }] },
        });
      },
    });

    type RunArgs = Parameters<typeof adapter.run>[0];
    const result = adapter.run({
      messages: [{ role: "user", content: [{ type: "text", text: "Hello" }] }],
      abortSignal: new AbortController().signal,
      runConfig: {},
      context: { tools: [] } as unknown as RunArgs["context"],
      unstable_getMessage: () => ({}) as never,
    } as unknown as RunArgs);
    if (!(Symbol.asyncIterator in result)) {
      throw new Error("expected async iterator");
    }
    let failure: unknown = null;
    try {
      for await (const _ of result) {
        // drain
      }
    } catch (error) {
      failure = error;
    }

    expect(failure).toBeInstanceOf(ApiError);
    expect(store["r_acp"]).toBeUndefined();
  });
});
