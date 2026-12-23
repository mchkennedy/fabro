import { describe, expect, test } from "bun:test";

import { loadPetriFixture } from "./petri-fixtures";
import type { RunStreamItem } from "@qltysh/fabro-api-client";

import { makePebbleItem, makePetriItem } from "./test-utils";
import type { UnknownRecord } from "./unknown";
import {
  BOOTSTRAP_LOG_LABEL,
  acpModelNamesOf,
  acpTranscriptOf,
  agentEnvelopesOf,
  commandOutcomeOf,
  commandScriptOf,
  debugRowsFromStream,
  debugRowSearchText,
  deriveRunPhasesFromStream,
  extractPetriStageContext,
  findPetriEdgeForStage,
  inferQuestionType,
  isStreamItemPayload,
  isTerminalLifecycleItem,
  itemsForStage,
  parallelOverviewFromProjection,
  matchedCondition,
  mcpReportOf,
  outputLossNote,
  parsePetriInterviewPairs,
  petriEventName,
  petriStageLabel,
  platformRecordKind,
  reducerTranscriptFromProjection,
  stagesFromProjection,
  stepLogLinesOf,
  streamItemName,
} from "./petri-stream";

const hello = loadPetriFixture("hello");
const command = loadPetriFixture("command");
const parallel = loadPetriFixture("parallel");
const gate = loadPetriFixture("gate");

describe("stream items", () => {
  test("a fixture run executes on Petri and its stream is dense", () => {
    for (const fixture of [hello, command, parallel, gate]) {
      const seqs = fixture.stream.map((item) => item.stream_seq);
      expect(seqs).toEqual(seqs.map((_, index) => index + 1));
      for (const item of fixture.stream) {
        expect(isStreamItemPayload(item)).toBe(true);
        expect(item.run_id).toBe(fixture.run_id);
      }
    }
    expect(isStreamItemPayload({ event: "run.completed", seq: 3 })).toBe(false);
  });

  test("a Petri item is named by its recorded event and a platform item by its kind", () => {
    const names = command.stream.map(streamItemName);
    expect(names[0]).toBe("run.created");
    expect(names).toContain("run.started");
    expect(names).toContain("visit.started");
    expect(names).toContain("step.finished");
    expect(names[names.length - 2]).toBe("run.finished");
    expect(names[names.length - 1]).toBe("run.lifecycle");
    const created = command.stream[0];
    expect(platformRecordKind(created)).toBe("run.created");
    expect(petriEventName(created)).toBeUndefined();
  });

  test("the stage label is the subject's node@visit and skips the fork's delegates", () => {
    const labels = new Set(
      parallel.stream.map(petriStageLabel).filter((label): label is string => label != null),
    );
    expect(labels).toEqual(new Set(["start@1", "fork@1", "a@1", "b@1", "merge@1", "exit@1"]));
    // The parent execution holds a `parallel.branch` delegate named after
    // each branch; only the child execution's own node is the stage.
    const starts = parallel.stream.filter(
      (item) => petriEventName(item) === "visit.started" && petriStageLabel(item) === "a@1",
    );
    expect(starts).toHaveLength(1);
    expect(itemsForStage(command.stream, "say@1").map(petriEventName)).toEqual([
      "visit.started",
      "wait.state.changed",
      "admission.decided",
      "step.started",
      "wait.state.changed",
      "step.progress.recorded",
      // The command's log line, then the checkpoint hook's note.
      "step.progress.recorded",
      "step.finished",
      "visit.completed",
      "routing.resolved",
      "route.applied",
      "token.emitted",
    ]);
  });
});

describe("questions", () => {
  test("a gate's question pairs with its delivered answer and the answering principal", () => {
    const pairs = parsePetriInterviewPairs(itemsForStage(gate.stream, "gate@1").concat(
      gate.stream.filter((item) => platformRecordKind(item) === "interview.answered"),
    ));
    expect(pairs).toHaveLength(1);
    const [pair] = pairs;
    expect(pair.question.questionId).toBe("gate#2");
    expect(pair.question.question).toBe("Go?");
    expect(pair.question.questionType).toBe("yes_no");
    expect(pair.question.options.map((option) => option.key)).toEqual(["Y", "N"]);
    expect(pair.question.allowFreeform).toBe(false);
    expect(pair.resolution).toMatchObject({ kind: "answered", answer: "N", actor: "dev" });
    expect(pair.resolution?.kind === "answered" && pair.resolution.durationMs).toBeGreaterThan(0);
  });

  test("a run without a gate asks nothing", () => {
    expect(parsePetriInterviewPairs(command.stream)).toEqual([]);
  });

  function question(reference: unknown, id = "review#1", seq = 1): RunStreamItem {
    return {
      run_id: "run-review",
      stream_seq: seq,
      kind: "petri",
      id: `execution 0/${seq}/0`,
      recorded_at: 1_000 * seq,
      item: {
        record: { body: { event: "step.progress.recorded" } },
        derived: {
          parsed: {
            kind: "question",
            question: { id, text: "Review the document.", reference },
          },
        },
      },
    };
  }

  const reference = {
    label: "Design review",
    url: "https://example.com/review/%2Fdraft?revision=one&token=a%2Bb#feedback",
    kind: "document",
  };

  test("each question keeps its original review target through answer and replay", () => {
    const asked = question(reference);
    const answered: RunStreamItem = {
      ...asked,
      stream_seq: 2,
      id: "execution 0/2/0",
      recorded_at: 2_000,
      item: {
        record: { body: { event: "control.requested" } },
        derived: { deliverable: true, answer: { question: "review#1", choice: "Y" } },
      },
    };
    const nextReference = { ...reference, label: "Revised design", url: "https://example.com/next" };
    const stream = [asked, answered, question(nextReference, "review#2", 3)];
    const pending = parsePetriInterviewPairs([asked]);
    expect(pending[0].question.reviewTarget).toEqual(reference);
    expect(pending[0].resolution).toBeNull();

    const pairs = parsePetriInterviewPairs(stream);
    expect(pairs.map((pair) => pair.question.reviewTarget)).toEqual([reference, nextReference]);
    expect(pairs[0].resolution).toMatchObject({ kind: "answered", answer: "Y" });
    expect(pairs[1].resolution).toBeNull();
    // A fresh page reads serialized events, with no live question or context cache.
    expect(parsePetriInterviewPairs(JSON.parse(JSON.stringify(stream)))).toEqual(pairs);
  });

  test.each([undefined, null])("a reference with kind %p is a document, like the pending projection", (kind) => {
    const [pair] = parsePetriInterviewPairs([question({ ...reference, kind })]);
    expect(pair.question.reviewTarget).toEqual(reference);
  });

  test.each([
    undefined,
    null,
    "https://example.com/review",
    [],
    {},
    { ...reference, kind: "pull_request" },
    { ...reference, kind: "" },
    { ...reference, kind: 42 },
    { ...reference, label: 42 },
    { ...reference, label: "  " },
    { ...reference, url: 42 },
    { ...reference, url: "  " },
  ].map((value) => [value]))("a missing or malformed reference falls back to question text: %p", (value) => {
    const [pair] = parsePetriInterviewPairs([question(value)]);
    expect(pair.question.reviewTarget).toBeNull();
    expect(pair.question.question).toBe("Review the document.");
  });

  function shapedQuestion(shape: UnknownRecord, seq = 1): RunStreamItem {
    return {
      run_id: "run-shape",
      stream_seq: seq,
      kind: "petri",
      id: `execution 0/${seq}/0`,
      recorded_at: 1_000 * seq,
      item: {
        record: { body: { event: "step.progress.recorded" } },
        derived: {
          parsed: { kind: "question", question: { id: `q#${seq}`, text: "Pick one", ...shape } },
        },
      },
    };
  }

  const OPTIONS = [
    { key: "A", label: "Approve" },
    { key: "R", label: "Revise" },
  ];

  test.each([null, undefined])(
    "a question with kind %p and options is multiple choice, as the server reads it",
    (kind) => {
      const [pair] = parsePetriInterviewPairs([shapedQuestion({ kind, options: OPTIONS })]);
      expect(pair.question.questionType).toBe("multiple_choice");
      expect(pair.question.options.map((option) => option.key)).toEqual(["A", "R"]);
    },
  );

  test.each([null, undefined])("a question with kind %p and no options is freeform", (kind) => {
    const [noOptions] = parsePetriInterviewPairs([shapedQuestion({ kind })]);
    expect(noOptions.question.questionType).toBe("freeform");
    const [emptyOptions] = parsePetriInterviewPairs([shapedQuestion({ kind, options: [] })]);
    expect(emptyOptions.question.questionType).toBe("freeform");
  });

  test("options that do not parse leave a question freeform", () => {
    const [pair] = parsePetriInterviewPairs([
      shapedQuestion({ options: [{ key: "A" }, { label: "no key" }] }),
    ]);
    expect(pair.question.options).toEqual([]);
    expect(pair.question.questionType).toBe("freeform");
  });

  test("a kind the gate names wins over the shape", () => {
    const [pair] = parsePetriInterviewPairs([
      shapedQuestion({ kind: "multi_select", options: OPTIONS }),
    ]);
    expect(pair.question.questionType).toBe("multi_select");
    const [freeform] = parsePetriInterviewPairs([shapedQuestion({ kind: "freeform", options: OPTIONS })]);
    expect(freeform.question.questionType).toBe("freeform");
  });

  test("inferQuestionType falls back on the shape for a kind Fabro does not know", () => {
    expect(inferQuestionType("bogus", OPTIONS)).toBe("multiple_choice");
    expect(inferQuestionType("bogus", [])).toBe("freeform");
    expect(inferQuestionType(undefined, [])).toBe("freeform");
    expect(inferQuestionType("yes_no", [])).toBe("yes_no");
  });
});

describe("run phases", () => {
  test("the phases come from the platform lifecycle records", () => {
    const createdAt = parallel.projection.status_updated_at;
    const created = parallel.stream[0];
    const phases = deriveRunPhasesFromStream(
      parallel.stream,
      new Date(created.recorded_at).toISOString(),
    );
    expect(phases.map((phase) => phase.kind)).toEqual(["submitted", "runnable", "initializing"]);
    for (const phase of phases) {
      expect(phase.endMs).not.toBeNull();
      expect(phase.startMs).toBeLessThanOrEqual(phase.endMs!);
    }
    expect(createdAt).toBeDefined();
    const terminal = parallel.stream.filter(isTerminalLifecycleItem);
    expect(terminal).toHaveLength(1);
    expect(terminal[0]).toBe(parallel.stream[parallel.stream.length - 1]);
  });
});

function platformItem(seq: number, recordedAt: number, record: UnknownRecord): RunStreamItem {
  return {
    run_id: "run", stream_seq: seq, kind: "platform", id: String(seq), recorded_at: recordedAt,
    item: { seq, recorded_at: recordedAt, record, position: { execution: 0, firing: 1 } },
  };
}

const WORKSPACE = "ws-1";

function bootstrapStream(finished: UnknownRecord | null): RunStreamItem[] {
  const items = [
    platformItem(1, 1_000, { kind: "run.lifecycle", transition: "starting" }),
    platformItem(2, 2_000, {
      kind: "sandbox.bootstrap.started",
      workspace: WORKSPACE,
      path: ".fabro/sandbox/bootstrap.sh",
      script_sha: "a".repeat(64),
    }),
    platformItem(3, 3_000, { kind: "sandbox.bootstrap.output", workspace: WORKSPACE, chunk: "installing rust\ninstalling node\n" }),
    platformItem(4, 4_000, { kind: "sandbox.bootstrap.output", workspace: WORKSPACE, chunk: "done\n" }),
  ];
  if (finished) {
    items.push(platformItem(5, 9_000, { kind: "sandbox.bootstrap.finished", workspace: WORKSPACE, ...finished }));
  }
  return items;
}

describe("sandbox bootstrap", () => {
  test("the bootstrap is a phase after the run starts, with its duration and output", () => {
    const phases = deriveRunPhasesFromStream(
      bootstrapStream({ exit_code: 0, duration_ms: 7_000, skipped: false, timed_out: false }),
      new Date(0).toISOString(),
    );
    expect(phases.map((phase) => phase.kind)).toEqual(["submitted", "initializing", "bootstrap"]);
    const bootstrap = phases[2];
    expect(bootstrap.label).toBe("Bootstrap");
    expect(bootstrap.startMs).toBe(2_000);
    expect(bootstrap.endMs).toBe(9_000);
    expect(bootstrap.outcome).toBe("succeeded");
    expect(bootstrap.output).toBe("installing rust\ninstalling node\ndone");
  });

  test("a running bootstrap is open and shows the output so far", () => {
    const [bootstrap] = deriveRunPhasesFromStream(bootstrapStream(null), new Date(0).toISOString())
      .filter((phase) => phase.kind === "bootstrap");
    expect(bootstrap.endMs).toBeNull();
    expect(bootstrap.outcome).toBeUndefined();
    expect(bootstrap.output).toContain("done");
  });

  test("a failed bootstrap shows its failure", () => {
    const [bootstrap] = deriveRunPhasesFromStream(
      bootstrapStream({ exit_code: 2, duration_ms: 7_000, skipped: false, timed_out: false, failure: "bootstrap.sh exited with 2: done" }),
      new Date(0).toISOString(),
    ).filter((phase) => phase.kind === "bootstrap");
    expect(bootstrap.outcome).toBe("failed");
    expect(bootstrap.output).toBe("bootstrap.sh exited with 2: done");
  });

  test("a skipped bootstrap says so", () => {
    const stream = [
      platformItem(1, 1_000, { kind: "sandbox.bootstrap.started", workspace: WORKSPACE, path: "p", script_sha: "b".repeat(64) }),
      platformItem(2, 1_010, { kind: "sandbox.bootstrap.finished", workspace: WORKSPACE, duration_ms: 0, skipped: true, timed_out: false }),
    ];
    const [bootstrap] = deriveRunPhasesFromStream(stream, new Date(0).toISOString())
      .filter((phase) => phase.kind === "bootstrap");
    expect(bootstrap.outcome).toBe("skipped");
    expect(bootstrap.output).toBeUndefined();
  });

  test("a run with no script has no bootstrap phase", () => {
    const phases = deriveRunPhasesFromStream(parallel.stream, new Date(parallel.stream[0].recorded_at).toISOString());
    expect(phases.some((phase) => phase.kind === "bootstrap")).toBe(false);
  });

  test("the script's output is in the log, one line per row, under the bootstrap label", () => {
    const lines = stepLogLinesOf(bootstrapStream(null));
    expect(lines.map((line) => line.line)).toEqual(["installing rust", "installing node", "done"]);
    expect(lines.every((line) => line.stageLabel === BOOTSTRAP_LOG_LABEL)).toBe(true);
    expect(lines.map((line) => `${line.seq}:${line.part}`)).toEqual(["3:0", "3:1", "4:0"]);
  });
});

describe("platform records", () => {
  test("artifact size notices remain readable and searchable in persisted events", () => {
    const record = {
      kind: "run.notice",
      level: "warn",
      code: "artifact_size_limit_exceeded",
      message: 'Skipped artifact "assets/report.bin": 10485761 bytes exceeds the 10 MiB limit (10485760 bytes).',
    };
    const item: RunStreamItem = {
      run_id: "run", stream_seq: 1, kind: "platform", id: "1", recorded_at: 0,
      item: { seq: 1, recorded_at: 0, record, position: { execution: 0, firing: 1 } },
    };
    const [row] = debugRowsFromStream([item]);
    expect(row.event).toBe("run.notice");
    expect(row.item.item.record).toEqual(record);
    expect(debugRowSearchText(row)).toContain("assets/report.bin");
    expect(debugRowSearchText(row)).toContain("10 mib limit");
  });

  test("the debug rows name every item and carry its stage", () => {
    const rows = debugRowsFromStream(parallel.stream);
    expect(rows).toHaveLength(parallel.stream.length);
    const notice = rows.find((row) => row.event === "run.notice");
    expect(notice?.category).toBe("platform");
    const started = rows.find((row) => row.event === "visit.started" && row.stageLabel === "b@1");
    expect(started?.category).toBe("petri");
    expect(rows.every((row) => !Number.isNaN(Date.parse(row.ts)))).toBe(true);
  });
});

describe("stage renderers", () => {
  test("the fork's branches and results come from the projection", () => {
    const fork = parallel.projection.stages["fork@1"];
    const overview = parallelOverviewFromProjection(fork);
    expect(overview.branchCount).toBe(2);
    expect(overview.results.map((result) => [result.id, result.index, result.status])).toEqual([
      ["a", 0, "succeeded"],
      ["b", 1, "succeeded"],
    ]);
    const stages = stagesFromProjection(parallel.projection);
    const branches = stages.filter((stage) => stage.parallelGroupId === "fork@1");
    expect(branches.map((stage) => [stage.id, stage.parallelBranchIndex])).toEqual([
      ["a@1", 0],
      ["b@1", 1],
    ]);
    expect(stages.map((stage) => stage.id)).toEqual([
      "start@1",
      "fork@1",
      "a@1",
      "b@1",
      "merge@1",
      "exit@1",
    ]);
  });

  test("the fan-in with no reducer has no transcript", () => {
    expect(reducerTranscriptFromProjection(parallel.projection.stages["merge@1"])).toBeNull();
    const greet = reducerTranscriptFromProjection(hello.projection.stages["greet@1"]);
    expect(greet?.response).toBe("A haiku, added.");
  });

  test("the edge a stage took is its route.applied target", () => {
    expect(findPetriEdgeForStage(gate.stream, "gate@1")).toEqual({
      fromNode: "gate",
      toNode: "no",
      reason: "unknown",
      condition: null,
    });
    expect(findPetriEdgeForStage(gate.stream, "exit@1")).toBeNull();
  });

  test("a command stage's outcome is read from its final step.finished", () => {
    const say = itemsForStage(command.stream, "say@1");
    expect(commandOutcomeOf(say).exitCode).toBe(0);
    expect(commandOutcomeOf(say).outputLoss).toBeNull();
    expect(extractPetriStageContext(say)).toBeNull();
  });

  test("an agent stage's projection lists the tools its session was offered", () => {
    const names = (hello.projection.stages["greet@1"]?.agent_tools ?? []).map((tool) => tool.name);
    expect(names).toContain("read_file");
    expect(names).toContain("shell");
    expect(names).toContain("request_user_input");
    expect(hello.projection.stages["start@1"]?.agent_tools ?? []).toEqual([]);
  });

  test("a command stage's script rides on its node's meta", () => {
    const say = itemsForStage(command.stream, "say@1");
    expect(commandScriptOf(say)).toBe("echo hello from petri");
    expect(commandScriptOf(itemsForStage(command.stream, "start@1"))).toBeNull();
  });

  test("the condition an edge matched is read from the node's edge table", () => {
    const applied = (edge: number): RunStreamItem => ({
      run_id: "run",
      stream_seq: 9,
      kind: "petri",
      id: "9",
      recorded_at: 1_789_706_579_000,
      item: {
        id: { log: "execution", execution: 0, seq: 9, index: 0 },
        origin: "core",
        context: { invocation: 0, execution: 0 },
        subject: {
          node: {
            id: 2,
            name: "build",
            kind: "attractor/command",
            meta: {
              kind: "command",
              edges: {
                "0": { to: "ok", label: null, condition: "outcome=succeeded" },
                "1": { to: "bad", label: null },
              },
            },
          },
          firing: 2,
          visit: 1,
          attempt: 1,
          generation: 0,
          branch: { role: "none" },
        },
        record: {
          seq: 9,
          body: { event: "route.applied", kind: "edge", firing: 2, group: 0, edge },
        },
        derived: { target: { name: edge === 0 ? "ok" : "bad" }, transition: "Continue", back: false },
      },
    });
    expect(matchedCondition(applied(0))).toBe("outcome=succeeded");
    expect(matchedCondition(applied(1))).toBeUndefined();
    expect(findPetriEdgeForStage([applied(0)], "build@1")).toEqual({
      fromNode: "build",
      toNode: "ok",
      reason: "condition",
      condition: "outcome=succeeded",
    });
  });

  test("a command's output loss is read from its metrics and worded for the view", () => {
    const finished = (custom: Record<string, unknown>): RunStreamItem => ({
      run_id: "run",
      stream_seq: 5,
      kind: "petri",
      id: "5",
      recorded_at: 1_789_706_579_000,
      item: {
        id: { log: "execution", execution: 0, seq: 5, index: 0 },
        origin: "external",
        context: { invocation: 0, execution: 0 },
        subject: { node: { id: 2, name: "say", kind: "attractor/command", meta: { kind: "command" } }, firing: 2, visit: 1, attempt: 1, generation: 0, branch: { role: "none" } },
        record: {
          seq: 5,
          body: {
            event: "step.finished",
            firing: 2,
            attempt: 1,
            outcome: {
              status: "success",
              output: { stdout: "x", exit_status: 0 },
              metrics: { duration_ms: 3, exit_code: 0, custom },
            },
          },
        },
        derived: { final: true, exhausted: false },
      },
    });
    expect(commandOutcomeOf([finished({})]).outputLoss).toBeNull();
    const cut = commandOutcomeOf([
      finished({ "output.dropped_bytes": 2048, "output.truncated_lines": 1 }),
    ]).outputLoss;
    expect(cut).toEqual({ droppedBytes: 2048, truncatedLines: 1, incomplete: false });
    expect(outputLossNote(cut)).toBe("Output truncated: 2,048 bytes dropped, 1 line cut");
    const silent = commandOutcomeOf([finished({ "output.incomplete": true })]).outputLoss;
    expect(outputLossNote(silent)).toBe(
      "Output may be incomplete: the capture ended on silence, so the tail may be missing",
    );
    expect(outputLossNote(null)).toBeNull();
  });

  test("an agent stage's Pebble envelopes are read with their variant and session", () => {
    const envelopes = agentEnvelopesOf(itemsForStage(hello.stream, "greet@1"));
    expect(envelopes.length).toBeGreaterThan(0);
    expect(envelopes[0].variant).toBe("SessionStarted");
    expect(envelopes[0].payload).toEqual({ provider: "openai", model: "gpt-5.4" });
    expect(envelopes.every((envelope) => envelope.sessionId?.startsWith("ses_"))).toBe(true);
    const message = envelopes.find((envelope) => envelope.variant === "AssistantMessage");
    expect(message?.payload.text).toBe("A haiku, added.");
    expect(agentEnvelopesOf(itemsForStage(command.stream, "say@1"))).toEqual([]);
  });

  test("an ACP stage's MCP servers are read from its latest report", () => {
    const report = (
      seq: number,
      custom: Record<string, unknown>,
    ): RunStreamItem => ({
      run_id: "run",
      stream_seq: seq,
      kind: "petri",
      id: String(seq),
      recorded_at: 1_789_706_579_000,
      item: {
        id: { log: "execution", execution: 0, seq, index: 0 },
        origin: "external",
        context: { invocation: 0, execution: 0 },
        subject: { node: { id: 2, name: "work", kind: "attractor/agent", meta: { kind: "agent" } }, firing: 2, visit: 1, attempt: 1, generation: 0, branch: { role: "none" } },
        record: {
          seq,
          body: { event: "step.progress.recorded", firing: 2, attempt: 1, ev: { custom } },
        },
        derived: {},
      },
    });
    const first = report(4, {
      kind: "attractor.acp.mcp",
      node: "work",
      offered: [],
      dropped: [{ name: "fabro", transport: "http", reason: "the agent does not advertise HTTP MCP support" }],
    });
    const retried = report(9, {
      kind: "attractor.acp.mcp",
      node: "work",
      offered: [{ name: "fabro", transport: "stdio" }, { name: "docs", transport: "http" }],
      dropped: [],
    });
    expect(mcpReportOf([first])).toEqual({
      offered: [],
      dropped: [{ name: "fabro", transport: "http", reason: "the agent does not advertise HTTP MCP support" }],
    });
    expect(mcpReportOf([first, retried])).toEqual({
      offered: [{ name: "fabro", transport: "stdio" }, { name: "docs", transport: "http" }],
      dropped: [],
    });
    expect(mcpReportOf(itemsForStage(hello.stream, "greet@1"))).toBeNull();
  });
});

// ── ACP transcript ──────────────────────────────────────────────────────

const ACP_STAGE = { name: "implement", visit: 1 };
let acpSeq = 0;

/** One `kind: "acp"` envelope the `implement@1` stage recorded. */
function acp(update: UnknownRecord, opts: { method?: string; at?: number } = {}): RunStreamItem {
  acpSeq += 1;
  const seq = acpSeq;
  const event: UnknownRecord =
    opts.method && opts.method !== "session/update"
      ? { method: opts.method, params: update, session_id: "ses-1", seq }
      : { method: "session/update", update, session_id: "ses-1", seq };
  const toolCallId = typeof update.toolCallId === "string" ? update.toolCallId : undefined;
  if (toolCallId) event.tool_call_id = toolCallId;
  return makePetriItem(
    seq,
    {
      event: "step.progress.recorded",
      firing: 1,
      ev: {
        custom: { kind: "acp", node: "implement", firing: 1, attempt: 1, scope: "s", event },
      },
    },
    { stage: ACP_STAGE, recorded_at: opts.at ?? Date.parse("2026-04-09T12:00:00Z") + seq * 1000 },
  );
}

function chunk(text: string, messageId?: string): RunStreamItem {
  return acp({
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text },
    ...(messageId ? { messageId } : {}),
  });
}

function thought(text: string): RunStreamItem {
  return acp({ sessionUpdate: "agent_thought_chunk", content: { type: "text", text } });
}

function toolCall(id: string, extra: UnknownRecord = {}): RunStreamItem {
  return acp({
    sessionUpdate: "tool_call",
    toolCallId: id,
    title: "Terminal",
    kind: "execute",
    status: "pending",
    rawInput: {},
    _meta: { claudeCode: { toolName: "Bash" } },
    ...extra,
  });
}

function toolUpdate(id: string, extra: UnknownRecord): RunStreamItem {
  return acp({ sessionUpdate: "tool_call_update", toolCallId: id, ...extra });
}

describe("acpModelNamesOf", () => {
  test("collects the selected and reported models, never the default alias", () => {
    const selected = (model: string) =>
      makePetriItem(900, {
        event: "step.progress.recorded",
        firing: 1,
        ev: { custom: { kind: "attractor.acp.model", model, reasoning_effort: "high" } },
      }, { stage: ACP_STAGE });
    const names = acpModelNamesOf([
      selected("default"),
      selected("opus"),
      acp({ sessionUpdate: "usage_update", used: 1, size: 10, _meta: { "_claude/model": "claude-sonnet-5-5" } }),
      acp({ sessionUpdate: "usage_update", used: 1, size: 10, _meta: { model: " Default " } }),
      chunk("hi"),
    ]);
    expect([...names].sort()).toEqual(["claude-sonnet-5-5", "opus"]);
    expect(acpModelNamesOf([])).toEqual(new Set());
  });
});

describe("acpTranscriptOf", () => {
  test("a stage with no ACP envelopes has no transcript", () => {
    expect(acpTranscriptOf([])).toBeNull();
    expect(
      acpTranscriptOf([makePebbleItem(1, "2026-04-09T12:00:00Z", ACP_STAGE, "AssistantMessage", { text: "hi" })]),
    ).toBeNull();
  });

  test("coalesces consecutive message chunks into one message", () => {
    const transcript = acpTranscriptOf([chunk("Hello"), chunk(", "), chunk("world.")]);
    expect(transcript?.sawMessage).toBe(true);
    expect(transcript?.entries).toEqual([
      expect.objectContaining({ kind: "message", text: "Hello, world." }),
    ]);
  });

  test("a message spans its first to its last chunk", () => {
    const first = chunk("a");
    const last = chunk("b");
    const [entry] = acpTranscriptOf([first, last])!.entries;
    expect(entry).toMatchObject({
      startTs: new Date(first.recorded_at).toISOString(),
      ts: new Date(last.recorded_at).toISOString(),
    });
  });

  test("a new messageId starts a new message", () => {
    const transcript = acpTranscriptOf([
      chunk("First paragraph.", "m1"),
      chunk(" More.", "m1"),
      chunk("Second message.", "m2"),
    ]);
    expect(transcript?.entries.map((entry) => entry.kind === "message" && entry.text)).toEqual([
      "First paragraph. More.",
      "Second message.",
    ]);
  });

  test("a tool call between chunks splits the message, and the call lands between them", () => {
    const transcript = acpTranscriptOf([
      chunk("Let me check."),
      toolCall("t1"),
      toolUpdate("t1", { status: "completed" }),
      chunk("The build passes."),
    ]);
    expect(transcript?.entries.map((entry) => entry.kind)).toEqual(["message", "tool", "message"]);
    const texts = transcript?.entries.flatMap((entry) => (entry.kind === "message" ? [entry.text] : []));
    expect(texts).toEqual(["Let me check.", "The build passes."]);
  });

  test("a tool update alone between chunks also splits the message", () => {
    const transcript = acpTranscriptOf([
      toolCall("t1", { status: "in_progress" }),
      chunk("While it runs"),
      toolUpdate("t1", { status: "completed" }),
      chunk("it finished."),
    ]);
    expect(transcript?.entries.map((entry) => entry.kind)).toEqual(["tool", "message", "message"]);
  });

  test("thought chunks coalesce into a thought of their own", () => {
    const transcript = acpTranscriptOf([
      thought("I should "),
      thought("read the file."),
      chunk("Reading it now."),
      thought("Done."),
    ]);
    expect(transcript?.entries).toEqual([
      expect.objectContaining({ kind: "thought", text: "I should read the file." }),
      expect.objectContaining({ kind: "message", text: "Reading it now." }),
      expect.objectContaining({ kind: "thought", text: "Done." }),
    ]);
    expect(acpTranscriptOf([thought("only thinking")])?.sawMessage).toBe(false);
  });

  test("merges tool_call and tool_call_update by toolCallId", () => {
    const transcript = acpTranscriptOf([
      toolCall("t1", { title: "`cargo test`" }),
      toolUpdate("t1", {
        status: "in_progress",
        rawInput: { command: "cargo test", description: "Run tests" },
      }),
      // An update that repeats the empty opening input does not erase it.
      toolUpdate("t1", { rawInput: {} }),
      toolUpdate("t1", {
        status: "completed",
        content: [{ type: "content", content: { type: "text", text: "test result: ok" } }],
        locations: [{ path: "/repo/src/lib.rs", line: 3 }],
      }),
    ]);
    expect(transcript?.entries).toHaveLength(1);
    const [entry] = transcript!.entries;
    expect(entry.kind).toBe("tool");
    if (entry.kind !== "tool") return;
    expect(entry.call).toMatchObject({
      toolCallId: "t1",
      toolName: "Bash",
      title: "`cargo test`",
      toolKind: "execute",
      status: "completed",
      rawInput: { command: "cargo test", description: "Run tests" },
      output: "test result: ok",
      locations: ["/repo/src/lib.rs"],
    });
    expect(entry.call.endTs).not.toBeNull();
    expect(transcript?.pendingTools).toEqual([]);
  });

  test("names a tool by _meta.claudeCode.toolName, then name, then title", () => {
    const transcript = acpTranscriptOf([
      toolCall("meta"),
      acp({ sessionUpdate: "tool_call", toolCallId: "named", name: "read_file", title: "Read x" }),
      acp({ sessionUpdate: "tool_call", toolCallId: "titled", title: "Read /tmp/x" }),
      acp({ sessionUpdate: "tool_call", toolCallId: "bare" }),
    ]);
    const names = transcript?.entries.map((entry) => entry.kind === "tool" && entry.call.toolName);
    expect(names).toEqual(["Bash", "read_file", "Read /tmp/x", "tool"]);
  });

  test("a failed call keeps its error output; diffs and rawOutput read as text", () => {
    const transcript = acpTranscriptOf([
      toolCall("fail"),
      toolUpdate("fail", { status: "failed", rawOutput: "permission denied" }),
      toolCall("edit", { kind: "edit", _meta: { claudeCode: { toolName: "Edit" } } }),
      toolUpdate("edit", {
        status: "completed",
        content: [{ type: "diff", path: "a.txt", oldText: "old", newText: "new" }],
      }),
    ]);
    const calls = transcript!.entries.flatMap((entry) => (entry.kind === "tool" ? [entry.call] : []));
    expect(calls[0]).toMatchObject({ status: "failed", output: "permission denied" });
    expect(calls[1].output).toBe("--- a.txt\n+++ a.txt\n-old\n+new");
  });

  test("calls still pending or in progress are the live tools, in start order", () => {
    const transcript = acpTranscriptOf([
      toolCall("t1"),
      toolCall("t2"),
      toolUpdate("t2", { status: "in_progress", rawInput: { file_path: "/tmp/x" } }),
      toolCall("t3"),
      toolUpdate("t3", { status: "completed" }),
    ]);
    expect(transcript?.pendingTools.map((call) => [call.toolCallId, call.status])).toEqual([
      ["t1", "pending"],
      ["t2", "in_progress"],
    ]);
  });

  test("an update for a call never opened still makes a call", () => {
    const transcript = acpTranscriptOf([toolUpdate("late", { status: "completed", title: "Late" })]);
    expect(transcript?.entries).toEqual([
      { kind: "tool", call: expect.objectContaining({ toolCallId: "late", status: "completed" }) },
    ]);
  });

  test("ignores non-transcript notifications without splitting a message", () => {
    const transcript = acpTranscriptOf([
      chunk("Hello "),
      acp({ sessionUpdate: "usage_update", used: 1000, size: 200000 }),
      acp({ sessionUpdate: "session_info_update", title: "Session" }),
      acp({ sessionUpdate: "available_commands_update", availableCommands: [] }),
      acp({ sessionUpdate: "auth/status_update" }),
      acp({ sessionUpdate: "quota/status_update" }),
      acp({ status: "ok" }, { method: "_auth/status_update" }),
      acp({ status: "ok" }, { method: "quota/status_update" }),
      acp({ sessionUpdate: "plan", entries: [] }),
      acp({ sessionUpdate: "agent_message_chunk", content: { type: "image", data: "…" } }),
      chunk("world"),
    ]);
    expect(transcript?.entries).toEqual([
      expect.objectContaining({ kind: "message", text: "Hello world" }),
    ]);
  });

  test("an ACP interrupt ends the message and stands in the transcript", () => {
    const interrupted = makePetriItem(
      90,
      {
        event: "step.progress.recorded",
        ev: { custom: { kind: "attractor.turn.interrupted", backend: "acp", session: "ses-1" } },
      },
      { stage: ACP_STAGE },
    );
    const transcript = acpTranscriptOf([chunk("Working on"), interrupted, chunk("Steered.")]);
    expect(transcript?.entries.map((entry) => entry.kind)).toEqual(["message", "interrupt", "message"]);
  });

  test("Pebble envelopes are not read as ACP, nor ACP envelopes as Pebble", () => {
    const items = [chunk("acp text")];
    expect(agentEnvelopesOf(items)).toEqual([]);
  });

  test("coalesces thousands of chunks in linear time", () => {
    const items: RunStreamItem[] = [];
    for (let i = 0; i < 4_000; i += 1) {
      items.push(chunk(`w${i} `, `m${Math.floor(i / 1_000)}`));
      if (i % 500 === 499) {
        items.push(toolCall(`t${i}`));
        items.push(toolUpdate(`t${i}`, { status: "completed" }));
      }
    }
    const started = performance.now();
    const transcript = acpTranscriptOf(items);
    const elapsed = performance.now() - started;
    const messages = transcript!.entries.filter((entry) => entry.kind === "message");
    // Tool boundaries after chunks 499, 999, …, 3499 split the text seven
    // times (the one after 3999 ends it); every messageId change lands on one.
    expect(messages).toHaveLength(8);
    expect(transcript!.entries.filter((entry) => entry.kind === "tool")).toHaveLength(8);
    const joined = messages.map((entry) => (entry.kind === "message" ? entry.text : "")).join("");
    expect(joined.startsWith("w0 w1 ")).toBe(true);
    expect(joined.endsWith("w3999 ")).toBe(true);
    expect(joined.split(" ").filter(Boolean)).toHaveLength(4_000);
    expect(elapsed).toBeLessThan(500);
  });
});

// ── Step logs ───────────────────────────────────────────────────────────

describe("stepLogLinesOf", () => {
  test("reads each StepEvent::Log line with its stage and stream", () => {
    const stream = [
      makePetriItem(
        1,
        { event: "step.progress.recorded", ev: { log: { stream: "stdout", line: "Compiling fabro" } } },
        { stage: { name: "build", visit: 2, kind: "command" } },
      ),
      chunk("not a log"),
      makePetriItem(
        3,
        { event: "step.progress.recorded", ev: { log: { stream: "stderr", line: "warning: unused" } } },
        { stage: { name: "implement" } },
      ),
      makePetriItem(4, { event: "step.progress.recorded", ev: { log: { stream: "stdout", line: "" } } }),
    ];
    expect(stepLogLinesOf(stream)).toEqual([
      {
        seq: 1,
        recordedAt: stream[0].recorded_at,
        stageLabel: "build@2",
        stream: "stdout",
        line: "Compiling fabro",
      },
      {
        seq: 3,
        recordedAt: stream[2].recorded_at,
        stageLabel: "implement@1",
        stream: "stderr",
        line: "warning: unused",
      },
      { seq: 4, recordedAt: stream[3].recorded_at, stageLabel: null, stream: "stdout", line: "" },
    ]);
  });
});
