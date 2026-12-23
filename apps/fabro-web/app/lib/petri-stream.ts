/**
 * Pure helpers over a Petri run's stream: the `RunStreamItem`s
 * `GET /runs/{id}/events` serves for a run that executes on Petri. Each item
 * is a Petri `RunEvent` (Petri's event contract, passed through as JSON) or a
 * stored platform record (Fabro's own fact about the run), in one envelope
 * keyed by `stream_seq`. The mapping from items to views follows
 * `lib/components/fabro-petri/VIEWS.md`.
 */
import {
  QuestionType,
  ReviewTargetKind,
  StageOutcome,
  StageState,
} from "@qltysh/fabro-api-client";
import type {
  ReviewTarget,
  RunProjection,
  RunStreamItem,
  StageProjection,
} from "@qltysh/fabro-api-client";

import type {
  EdgeSelection,
  HumanInterviewPair,
  HumanResolution,
  InterviewOption,
  ParallelOverview,
  ReducerTranscript,
  StageContextData,
} from "../components/stage-renderers/helpers";
import { principalLabel } from "../components/stage-renderers/helpers";
import { principalDisplay } from "./principal-display";
import type { Stage } from "./stage-sidebar";
import type { RunPhase, RunPhaseKind } from "./run-phases";
import { formatDurationMs } from "./format";
import {
  getArray,
  getBool,
  getNumber,
  getObject,
  getString,
  isRecord,
  type UnknownRecord,
} from "./unknown";

export type PetriStream = ReadonlyArray<RunStreamItem>;

export function isPetriItem(item: RunStreamItem): boolean {
  return item.kind === "petri";
}

export function isPlatformItem(item: RunStreamItem): boolean {
  return item.kind === "platform";
}

/** Whether an SSE frame, parsed, is a run stream item. */
export function isStreamItemPayload(
  payload: unknown,
): payload is RunStreamItem {
  return (
    isRecord(payload) &&
    typeof payload.stream_seq === "number" &&
    (payload.kind === "petri" || payload.kind === "platform")
  );
}

function record(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(item.item, "record");
}

function derived(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(item.item, "derived");
}

/** The stored platform record's `kind`, for a platform item. */
export function platformRecordKind(item: RunStreamItem): string | undefined {
  if (!isPlatformItem(item)) return undefined;
  return getString(record(item), "kind");
}

/**
 * The `<subject>.<verb>` name of a Petri event: the recorded body's `event`
 * tag, or a view event's tag under `derived`.
 */
export function petriEventName(item: RunStreamItem): string | undefined {
  if (!isPetriItem(item)) return undefined;
  return (
    getString(getObject(record(item), "body"), "event") ??
    getString(derived(item), "event")
  );
}

/** The name a listing shows: the Petri event name or the platform kind. */
export function streamItemName(item: RunStreamItem): string {
  return petriEventName(item) ?? platformRecordKind(item) ?? item.kind;
}

/** When the item's record was appended, as an ISO timestamp. */
export function streamItemTs(item: RunStreamItem): string {
  return new Date(item.recorded_at).toISOString();
}

/** Petri's reading of a `step.progress.recorded` payload (`derived.parsed`). */
export function petriParsed(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(derived(item), "parsed");
}

/** The recorded event body of a Petri item (`record.body`). */
export function petriBody(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(record(item), "body");
}

function subject(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(item.item, "subject");
}

function subjectNode(item: RunStreamItem): UnknownRecord | undefined {
  return getObject(subject(item), "node");
}

/**
 * Whether the subject's node is a stage of its own. A lowering node (the
 * `parallel.branch` delegate the fork's execution holds for each branch, a
 * synthetic fan-in placeholder) shares a name with a real stage and is not
 * one.
 */
function isShownNode(node: UnknownRecord | undefined): boolean {
  if (!node) return false;
  const meta = getObject(node, "meta");
  if (getBool(meta, "synthetic") === true) return false;
  return getString(meta, "kind") !== "parallel.branch";
}

/**
 * The stage label (`node@visit`) of a Petri item's subject, or `undefined`
 * for an item with no subject or one whose node is a lowering node.
 */
export function petriStageLabel(item: RunStreamItem): string | undefined {
  const node = subjectNode(item);
  if (!isShownNode(node)) return undefined;
  const name = getString(node, "name");
  if (!name) return undefined;
  const visit = getNumber(subject(item), "visit") ?? 1;
  return `${name}@${visit}`;
}

/** The subject's stage key, `(execution, firing)`, for an item under a firing. */
export function petriStageKey(item: RunStreamItem): string | undefined {
  const firing = getNumber(subject(item), "firing");
  const execution = getNumber(getObject(item.item, "context"), "execution");
  if (firing === undefined || execution === undefined) return undefined;
  return `${execution}:${firing}`;
}

/** The items whose subject is the stage with this label, in stream order. */
export function itemsForStage(
  stream: PetriStream,
  stageLabel: string,
): RunStreamItem[] {
  return stream.filter((item) => petriStageLabel(item) === stageLabel);
}

// ── Questions ───────────────────────────────────────────────────────────

/** Match the pending-question projection's document reference mapping. */
function parseReviewTarget(value: unknown): ReviewTarget | null {
  if (!isRecord(value)) return null;
  if (value.kind != null && value.kind !== ReviewTargetKind.DOCUMENT) return null;
  const label = getString(value, "label")?.trim();
  const url = getString(value, "url")?.trim();
  if (!label || !url) return null;
  // Keep the recorded URL (including query and fragment). The shared
  // question renderer checks URL safety before creating a link.
  return { label, url, kind: ReviewTargetKind.DOCUMENT };
}

function parseOptions(value: unknown): InterviewOption[] {
  if (!Array.isArray(value)) return [];
  const out: InterviewOption[] = [];
  for (const entry of value) {
    const key = getString(entry, "key");
    const label = getString(entry, "label");
    if (!key || !label) continue;
    const option: InterviewOption = { key, label };
    const description = getString(entry, "description");
    const preview = getString(entry, "preview");
    if (description !== undefined) option.description = description;
    if (preview !== undefined) option.preview = preview;
    out.push(option);
  }
  return out;
}

/**
 * Who answered, from the `interview.answered` record's `Principal`: the
 * user's login, or the legacy label for an actor shaped as the old events
 * carried it.
 */
function answeringPrincipalLabel(principal: unknown): string | null {
  if (!isRecord(principal)) return null;
  const kind = getString(principal, "kind");
  if (kind === "user" && getString(principal, "login")) {
    return principalDisplay(principal as unknown as Parameters<typeof principalDisplay>[0]).label;
  }
  return principalLabel(principal);
}

function answerText(answer: UnknownRecord): string {
  const choice = getString(answer, "choice");
  if (choice) return choice;
  const text = getString(answer, "text");
  if (text) return text;
  const choices = getArray(answer, "choices");
  if (choices) return choices.filter((c): c is string => typeof c === "string").join(", ");
  if (getBool(answer, "cancelled") === true) return "";
  if (getBool(answer, "confirmed") !== undefined) {
    return getBool(answer, "confirmed") ? "yes" : "no";
  }
  for (const value of Object.values(answer)) {
    if (typeof value === "string") return value;
  }
  return "";
}

const QUESTION_TYPES: ReadonlySet<string> = new Set(Object.values(QuestionType));

/**
 * Fabro's question type, as the server's `question_type`
 * (`fabro-petri/src/interview.rs`) reads it: the kind the gate names when it
 * is one Fabro knows, else what the shape implies — multiple choice when the
 * question offers options, freeform when it offers none.
 */
export function inferQuestionType(
  kind: string | undefined,
  options: readonly InterviewOption[],
): string {
  if (kind && QUESTION_TYPES.has(kind)) return kind;
  return options.length > 0 ? QuestionType.MULTIPLE_CHOICE : QuestionType.FREEFORM;
}

/**
 * Pair each question a stage asked (`step.progress.recorded` with
 * `derived.parsed.kind === "question"`) with what resolved it: the delivered
 * `control.requested` answer, a `question_expired` reading, or a cancelled
 * answer. The answering principal comes from the `interview.answered`
 * platform record keyed on Petri's question id.
 */
export function parsePetriInterviewPairs(stream: PetriStream): HumanInterviewPair[] {
  const pairs = new Map<string, HumanInterviewPair>();
  const actors = new Map<string, string | null>();
  const askedAt = new Map<string, number>();

  for (const item of stream) {
    if (isPlatformItem(item)) {
      const rec = record(item);
      if (getString(rec, "kind") === "interview.answered") {
        const question = getString(rec, "question");
        if (question) actors.set(question, answeringPrincipalLabel(rec?.principal));
      }
      continue;
    }
    const name = petriEventName(item);
    const parsed = petriParsed(item);
    if (name === "step.progress.recorded" && getString(parsed, "kind") === "question") {
      const question = getObject(parsed, "question");
      const id = getString(question, "id");
      if (!id) continue;
      const timeoutMs = getNumber(question, "timeout_ms");
      const options = parseOptions(question?.options);
      askedAt.set(id, item.recorded_at);
      pairs.set(id, {
        question: {
          ts: streamItemTs(item),
          questionId: id,
          question: getString(question, "text") ?? "",
          questionType: inferQuestionType(getString(question, "kind"), options),
          options,
          allowFreeform: getBool(question, "freeform") === true,
          timeoutSeconds: timeoutMs !== undefined ? Math.round(timeoutMs / 1000) : null,
          contextDisplay: getString(question, "context") ?? null,
          reviewTarget: parseReviewTarget(question?.reference),
        },
        resolution: null,
      });
      continue;
    }
    if (name === "step.progress.recorded" && getString(parsed, "kind") === "question_expired") {
      const expired = getObject(parsed, "expired");
      const id = getString(expired, "question");
      const pair = id ? pairs.get(id) : undefined;
      if (!pair || !id) continue;
      pair.resolution = {
        kind: "timeout",
        ts: streamItemTs(item),
        durationMs: getNumber(expired, "waited_ms") ?? item.recorded_at - (askedAt.get(id) ?? item.recorded_at),
      };
      continue;
    }
    if (name === "control.requested") {
      const d = derived(item);
      const answer = getObject(d, "answer");
      const id = getString(answer, "question");
      const pair = id ? pairs.get(id) : undefined;
      if (!pair || !id || !answer) continue;
      if (getBool(d, "deliverable") === false) continue;
      const durationMs = item.recorded_at - (askedAt.get(id) ?? item.recorded_at);
      const resolution: HumanResolution =
        getBool(answer, "cancelled") === true
          ? {
              kind: "interrupted",
              ts: streamItemTs(item),
              reason: "cancelled",
              durationMs,
              actor: null,
            }
          : {
              kind: "answered",
              ts: streamItemTs(item),
              answer: answerText(answer),
              durationMs,
              actor: null,
            };
      pair.resolution = resolution;
    }
  }

  for (const pair of pairs.values()) {
    const resolution = pair.resolution;
    if (resolution && resolution.kind !== "timeout") {
      resolution.actor = actors.get(pair.question.questionId) ?? null;
    }
  }

  return Array.from(pairs.values()).sort((a, b) => a.question.ts.localeCompare(b.question.ts));
}

// ── Run phases ──────────────────────────────────────────────────────────

const PHASE_LABEL: Record<RunPhaseKind, string> = {
  submitted: "Submitted",
  pending: "Pending",
  runnable: "Runnable",
  initializing: "Initializing",
  bootstrap: "Bootstrap",
};

const TERMINAL_TRANSITIONS: ReadonlySet<string> = new Set(["succeeded", "failed", "dead"]);

/** Whether a platform item is the run's terminal lifecycle record. */
export function isTerminalLifecycleItem(item: RunStreamItem): boolean {
  if (platformRecordKind(item) !== "run.lifecycle") return false;
  const transition = getString(record(item), "transition");
  return transition !== undefined && TERMINAL_TRANSITIONS.has(transition);
}

/**
 * The run's phases before its stages own the timeline, from the platform
 * `run.lifecycle` records.
 */
export function deriveRunPhasesFromStream(
  stream: PetriStream,
  createdAtIso: string,
): RunPhase[] {
  const createdMs = Date.parse(createdAtIso);
  if (Number.isNaN(createdMs)) return [];

  let startRequestedMs: number | null = null;
  let pendingMs: number | null = null;
  let runnableMs: number | null = null;
  let startingMs: number | null = null;
  let runningMs: number | null = null;
  let terminalMs: number | null = null;

  for (const item of stream) {
    if (platformRecordKind(item) !== "run.lifecycle") continue;
    const transition = getString(record(item), "transition");
    const ms = item.recorded_at;
    switch (transition) {
      case "start_requested":
        startRequestedMs ??= ms;
        break;
      case "pending":
        pendingMs ??= ms;
        break;
      case "runnable":
        runnableMs ??= ms;
        break;
      case "starting":
        startingMs ??= ms;
        break;
      case "running":
        runningMs ??= ms;
        break;
      case "succeeded":
      case "failed":
      case "dead":
        terminalMs ??= ms;
        break;
      default:
        break;
    }
  }

  const phases: RunPhase[] = [];
  phases.push({
    kind: "submitted",
    label: PHASE_LABEL.submitted,
    startMs: createdMs,
    endMs: startRequestedMs ?? pendingMs ?? runnableMs ?? startingMs ?? runningMs ?? terminalMs,
  });
  if (pendingMs != null) {
    phases.push({
      kind: "pending",
      label: PHASE_LABEL.pending,
      startMs: pendingMs,
      endMs: runnableMs ?? startingMs ?? runningMs ?? terminalMs,
    });
  }
  if (runnableMs != null) {
    phases.push({
      kind: "runnable",
      label: PHASE_LABEL.runnable,
      startMs: runnableMs,
      endMs: startingMs ?? runningMs ?? terminalMs,
    });
  }
  if (startingMs != null) {
    phases.push({
      kind: "initializing",
      label: PHASE_LABEL.initializing,
      startMs: startingMs,
      endMs: runningMs ?? terminalMs,
    });
  }
  const bootstrap = bootstrapPhaseOf(stream);
  if (bootstrap) phases.push(bootstrap);
  return phases;
}

/** How many of the bootstrap script's last lines the timeline keeps. */
const BOOTSTRAP_TAIL_LINES = 20;

/**
 * The run's bootstrap phase, from the `sandbox.bootstrap.*` records Fabro
 * writes when it prepares a Boat machine with the repository's script: the
 * first script's start, its end, how it ended and the tail of its output.
 */
export function bootstrapPhaseOf(stream: PetriStream): RunPhase | null {
  let startMs: number | null = null;
  let endMs: number | null = null;
  let outcome: RunPhase["outcome"];
  let failure: string | undefined;
  let output = "";
  for (const item of stream) {
    const kind = platformRecordKind(item);
    if (kind === "sandbox.bootstrap.started") {
      startMs ??= item.recorded_at;
    } else if (kind === "sandbox.bootstrap.output" && startMs != null && endMs == null) {
      output += getString(record(item), "chunk") ?? "";
    } else if (kind === "sandbox.bootstrap.finished" && startMs != null && endMs == null) {
      const rec = record(item);
      endMs = item.recorded_at;
      failure = getString(rec, "failure");
      outcome = failure ? "failed" : rec?.skipped === true ? "skipped" : "succeeded";
    }
  }
  if (startMs == null) return null;
  const tail = output.replace(/\n$/, "").split("\n").slice(-BOOTSTRAP_TAIL_LINES).join("\n");
  const phase: RunPhase = {
    kind: "bootstrap",
    label: PHASE_LABEL.bootstrap,
    startMs,
    endMs,
  };
  if (outcome) phase.outcome = outcome;
  const shown = failure ?? tail;
  if (shown) phase.output = shown;
  return phase;
}

// ── Debug rows ──────────────────────────────────────────────────────────

/** A stream item as the events listing and the stage debug tab show it. */
export interface DebugRow {
  /** The `stream_seq`: the row's key and the cursor. */
  seq: number;
  /** The `<subject>.<verb>` name or the platform record kind. */
  event: string;
  ts: string;
  category: "petri" | "platform";
  stageLabel: string | null;
  /** The raw item, for the details panel. */
  item: RunStreamItem;
}

export function debugRowsFromStream(stream: PetriStream): DebugRow[] {
  return stream.map((item) => ({
    seq: item.stream_seq,
    event: streamItemName(item),
    ts: streamItemTs(item),
    category: isPlatformItem(item) ? "platform" : "petri",
    stageLabel: petriStageLabel(item) ?? null,
    item,
  }));
}

/** The text a search box matches a row against. */
export function debugRowSearchText(row: DebugRow): string {
  const body = isPlatformItem(row.item)
    ? record(row.item)
    : { ...(petriBody(row.item) ?? {}), derived: derived(row.item) ?? {} };
  return `${row.event} ${row.stageLabel ?? ""} ${JSON.stringify(body ?? {})}`.toLowerCase();
}

// ── Stage renderers ─────────────────────────────────────────────────────

/**
 * The edge a stage's firing took, from its `route.applied` record:
 * `derived.target` is the node Petri resolved.
 */
export function findPetriEdgeForStage(
  stream: PetriStream,
  stageLabel: string,
): EdgeSelection | null {
  let latest: EdgeSelection | null = null;
  for (const item of stream) {
    if (petriEventName(item) !== "route.applied") continue;
    if (petriStageLabel(item) !== stageLabel) continue;
    const target = getString(getObject(derived(item), "target"), "name");
    if (!target) continue;
    const edge = selectedEdgeMetadata(item);
    const condition = matchedCondition(item) ?? null;
    let reason: EdgeSelection["reason"] = "unknown";
    if (condition) {
      reason = "condition";
    } else if (
      edge &&
      getString(getObject(subjectNode(item), "meta"), "kind") === "conditional" &&
      (edge.condition === undefined || edge.condition === "")
    ) {
      // Other handlers can select a conditionless edge by preferred label or
      // suggested target. Only a conditional stage establishes this fallback.
      reason = "unconditional";
    }
    latest = {
      fromNode: getString(subjectNode(item), "name") ?? stageLabel,
      toNode: target,
      reason,
      condition,
    };
  }
  return latest;
}

const STAGE_OUTCOMES: ReadonlySet<string> = new Set(Object.values(StageOutcome));

/** The fork's branches as the projection carries them (`parallel_results`). */
export function parallelOverviewFromProjection(
  stage: StageProjection | undefined,
): ParallelOverview {
  const results = (stage?.parallel_results ?? [])
    .map((result) => {
      const status = STAGE_OUTCOMES.has(result.status) ? (result.status as StageOutcome) : null;
      if (!status) return null;
      return {
        id: result.id,
        index: result.index ?? null,
        itemLabel: result.item_label ?? null,
        status,
      };
    })
    .filter((r): r is NonNullable<typeof r> => r != null);
  return { branchCount: results.length > 0 ? results.length : null, results };
}

/** The fan-in's reducer prompt and response, from the projection. */
export function reducerTranscriptFromProjection(
  stage: StageProjection | undefined,
): ReducerTranscript | null {
  if (!stage?.prompt && !stage?.response) return null;
  const tokens = stage.usage?.tokens;
  return {
    prompt: stage.prompt ?? "",
    response: stage.response ?? "",
    model: stage.provider_used?.model ?? stage.model?.model_id ?? null,
    inputTokens: tokens?.input ?? 0,
    outputTokens: tokens?.output ?? 0,
  };
}

// The command step's own bookkeeping (`command.output`, `failure_class`)
// joins the engine keys the Context tab hides.
const ENGINE_CONTEXT_KEYS = new Set([
  "last_stage",
  "last_response",
  "command.output",
  "failure_class",
]);
const ENGINE_CONTEXT_PREFIXES = ["response.", "internal.", "current.", "human.gate.", "parallel."];

function isEngineContextKey(key: string): boolean {
  if (ENGINE_CONTEXT_KEYS.has(key)) return true;
  return ENGINE_CONTEXT_PREFIXES.some((prefix) => key.startsWith(prefix));
}

/**
 * The workflow's deliberate outputs from the stage's final `step.finished`:
 * its `outcome.context_updates` minus the engine's keys.
 */
export function extractPetriStageContext(items: PetriStream): StageContextData | null {
  let latest: StageContextData | null = null;
  for (const item of items) {
    if (petriEventName(item) !== "step.finished") continue;
    if (getBool(derived(item), "final") === false) continue;
    const outcome = getObject(petriBody(item), "outcome");
    const rawUpdates = getObject(outcome, "context_updates") ?? {};
    const updates: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(rawUpdates)) {
      if (!isEngineContextKey(key)) updates[key] = value;
    }
    if (Object.keys(updates).length === 0) {
      latest = null;
      continue;
    }
    latest = { routing: { preferredLabel: null, suggestedNextIds: [] }, updates };
  }
  return latest;
}

/** A Pebble `CodingAgentEvent` envelope a stage's step recorded. */
export interface PetriAgentEnvelope {
  ts: string;
  streamSeq: number;
  /** The Pebble variant name, e.g. `AssistantMessage`. */
  variant: string;
  /** The variant's fields. */
  payload: UnknownRecord;
  sessionId: string | null;
  parentSessionId: string | null;
}

/**
 * The backend envelopes among a stage's items: a `step.progress.recorded`
 * whose custom payload carries a string `kind` (the backend) and an `event`
 * object, Pebble's `CodingAgentEvent` as recorded: `{seq, stream_id,
 * session_id, parent_session_id?, timestamp, event: {Variant: {...}}}`.
 */
export function agentEnvelopesOf(items: PetriStream): PetriAgentEnvelope[] {
  const out: PetriAgentEnvelope[] = [];
  for (const item of items) {
    if (petriEventName(item) !== "step.progress.recorded") continue;
    const custom = getObject(getObject(petriBody(item), "ev"), "custom");
    const envelope = getObject(custom, "event");
    const kind = getString(custom, "kind");
    if (!custom || !envelope || !kind) continue;
    // ACP's envelopes carry the agent's JSON-RPC notification, not a Pebble
    // event: `acpTranscriptOf` reads them.
    if (kind === ACP_ENVELOPE_KIND) continue;
    const event = getObject(envelope, "event");
    if (!event) continue;
    let variant: string | null = null;
    let payload: UnknownRecord = {};
    for (const [key, value] of Object.entries(event)) {
      variant = key;
      payload = isRecord(value) ? value : {};
      break;
    }
    if (!variant) continue;
    out.push({
      ts: getString(envelope, "timestamp") ?? streamItemTs(item),
      streamSeq: item.stream_seq,
      variant,
      payload,
      sessionId: getString(envelope, "session_id") ?? null,
      parentSessionId: getString(envelope, "parent_session_id") ?? null,
    });
  }
  return out;
}

// ── ACP transcript ──────────────────────────────────────────────────────

/** The custom event kind Petri records an ACP agent's notifications under. */
export const ACP_ENVELOPE_KIND = "acp";

/** The custom event kind an agent step reports a host's interrupt under. */
export const AGENT_INTERRUPTED_EVENT = "attractor.turn.interrupted";

/**
 * The `session/update` kinds that are not part of the conversation: account,
 * quota and session bookkeeping, the agent's slash commands, and context
 * usage (which the projection folds into the stage's usage). The transcript
 * skips them, as it skips any kind it does not know.
 */
export const ACP_NON_TRANSCRIPT_UPDATES: ReadonlySet<string> = new Set([
  "auth/status_update",
  "_auth/status_update",
  "quota/status_update",
  "session_info_update",
  "available_commands_update",
  "current_mode_update",
  "usage_update",
]);

/** An ACP tool call's lifecycle, as `tool_call` and its updates report it. */
export type AcpToolStatus = "pending" | "in_progress" | "completed" | "failed";

const ACP_TOOL_STATUSES: ReadonlySet<string> = new Set<AcpToolStatus>([
  "pending",
  "in_progress",
  "completed",
  "failed",
]);

/** Whether an ACP tool call has not finished yet. */
export function isAcpToolInFlight(status: AcpToolStatus): boolean {
  return status === "pending" || status === "in_progress";
}

/**
 * One tool call of an ACP session: its `tool_call` merged with every
 * `tool_call_update` that names the same `toolCallId`. The call opens with
 * `rawInput: {}` and `status: "pending"`; its updates bring the input, the
 * status and the output.
 */
export interface AcpToolCall {
  toolCallId: string;
  /** `_meta.claudeCode.toolName`, else `name`, else the title. */
  toolName: string;
  /** The agent's own one-line description, e.g. `` `cargo test` ``. */
  title: string | null;
  /** ACP's tool kind: `read`, `edit`, `execute`, `search`, `fetch`, … */
  toolKind: string | null;
  status: AcpToolStatus;
  /** The last non-empty `rawInput`, or `{}` while none has arrived. */
  rawInput: unknown;
  /** The call's output: its text and diff content, else its `rawOutput`. */
  output: string;
  /** The paths the call reports touching. */
  locations: string[];
  /** When the call was first seen. */
  startTs: string;
  /** When the call first reported `completed` or `failed`. */
  endTs: string | null;
}

/** One entry of an ACP stage's transcript, in the order it happened. */
export type AcpTranscriptEntry =
  | {
      kind: "message";
      /** The first chunk's time. */
      startTs: string;
      /** The last chunk's time: when the message finished arriving. */
      ts: string;
      text: string;
      messageId: string | null;
    }
  | { kind: "thought"; startTs: string; ts: string; text: string }
  | { kind: "tool"; call: AcpToolCall }
  | { kind: "interrupt"; ts: string };

/** What a stage's ACP session said, normalized for the stage views. */
export interface AcpTranscript {
  entries: AcpTranscriptEntry[];
  /** The calls still pending or in progress, in the order they started. */
  pendingTools: AcpToolCall[];
  /** Whether any `agent_message_chunk` carried text. */
  sawMessage: boolean;
}

/** A text segment under construction: its chunks join once, at the end. */
interface SegmentBuilder {
  kind: "message" | "thought";
  startTs: string;
  ts: string;
  parts: string[];
  messageId: string | null;
}

interface ToolBuilder {
  call: AcpToolCall;
  metaName: string | null;
  name: string | null;
  contentText: string | null;
  rawOutputText: string | null;
}

type EntryBuilder =
  | { kind: "segment"; segment: SegmentBuilder }
  | { kind: "tool"; tool: ToolBuilder }
  | { kind: "interrupt"; ts: string };

function isEmptyInput(value: unknown): boolean {
  if (value == null) return true;
  if (typeof value === "string") return value.length === 0;
  if (Array.isArray(value)) return value.length === 0;
  return isRecord(value) && Object.keys(value).length === 0;
}

function stringifyOutput(value: unknown): string | null {
  if (value == null) return null;
  if (typeof value === "string") return value || null;
  if (isEmptyInput(value)) return null;
  return JSON.stringify(value, null, 2);
}

function diffText(path: string, oldText: string | undefined, newText: string): string {
  const lines = [`--- ${path}`, `+++ ${path}`];
  if (oldText) for (const line of oldText.split("\n")) lines.push(`-${line}`);
  for (const line of newText.split("\n")) lines.push(`+${line}`);
  return lines.join("\n");
}

/**
 * The text of an ACP tool call's `content` collection: its text blocks, its
 * diffs as `---`/`+++` hunks, and a marker for an embedded terminal.
 */
function toolContentText(content: unknown[]): string {
  const parts: string[] = [];
  for (const entry of content) {
    if (!isRecord(entry)) continue;
    switch (getString(entry, "type")) {
      case "content": {
        const block = getObject(entry, "content");
        const text = getString(block, "text");
        if (getString(block, "type") === "text" && text) parts.push(text);
        break;
      }
      case "diff": {
        const path = getString(entry, "path") ?? "";
        const newText = typeof entry.newText === "string" ? entry.newText : "";
        parts.push(diffText(path, getString(entry, "oldText"), newText));
        break;
      }
      case "terminal": {
        const id = getString(entry, "terminalId");
        if (id) parts.push(`[terminal ${id}]`);
        break;
      }
      default:
        break;
    }
  }
  return parts.join("\n\n");
}

function mergeToolUpdate(tool: ToolBuilder, update: UnknownRecord, ts: string): void {
  const { call } = tool;
  const metaName = getString(getObject(getObject(update, "_meta"), "claudeCode"), "toolName");
  if (metaName) tool.metaName = metaName;
  const name = getString(update, "name");
  if (name) tool.name = name;
  const title = getString(update, "title");
  if (title) call.title = title;
  const toolKind = getString(update, "kind");
  if (toolKind) call.toolKind = toolKind;
  const status = getString(update, "status");
  if (status && ACP_TOOL_STATUSES.has(status)) {
    call.status = status as AcpToolStatus;
    if (!isAcpToolInFlight(call.status) && call.endTs === null) call.endTs = ts;
  }
  // The opening `tool_call` carries `rawInput: {}`: an empty input never
  // replaces one an update already brought.
  if ("rawInput" in update && !isEmptyInput(update.rawInput)) call.rawInput = update.rawInput;
  // ACP replaces the content collection on each update that carries one.
  const content = getArray(update, "content");
  if (content) tool.contentText = toolContentText(content) || null;
  if ("rawOutput" in update) {
    tool.rawOutputText = stringifyOutput(update.rawOutput) ?? tool.rawOutputText;
  }
  const locations = getArray(update, "locations");
  if (locations) {
    call.locations = locations
      .map((location) => getString(location, "path"))
      .filter((path): path is string => Boolean(path));
  }
}

function finishTool(tool: ToolBuilder): AcpToolCall {
  const { call } = tool;
  call.toolName = tool.metaName ?? tool.name ?? call.title ?? "tool";
  call.output = tool.contentText ?? tool.rawOutputText ?? "";
  return call;
}

/** An ACP envelope's recorded exchange, or `undefined` for any other item. */
function acpExchangeOf(item: RunStreamItem): UnknownRecord | undefined {
  if (petriEventName(item) !== "step.progress.recorded") return undefined;
  const custom = getObject(getObject(petriBody(item), "ev"), "custom");
  if (getString(custom, "kind") !== ACP_ENVELOPE_KIND) return undefined;
  return getObject(custom, "event");
}

/** The `attractor.acp.model` progress kind: the model an ACP session was selected on. */
export const ACP_MODEL_EVENT = "attractor.acp.model";

/** A name an ACP agent gives for its model, when it is one: not blank, not `default`. */
function acpModelName(value: string | undefined): string | undefined {
  const name = value?.trim();
  if (!name || name.toLowerCase() === "default") return undefined;
  return name;
}

/**
 * The model names a stage's ACP session was selected on or reported
 * (`attractor.acp.model`, and a `usage_update`'s `_meta["_claude/model"]` or
 * `_meta.model`). A stage's ACP identity names either one of these or the
 * agent's program: this is how the two are told apart.
 */
export function acpModelNamesOf(items: PetriStream): Set<string> {
  const names = new Set<string>();
  for (const item of items) {
    if (petriEventName(item) !== "step.progress.recorded") continue;
    const custom = getObject(getObject(petriBody(item), "ev"), "custom");
    let name: string | undefined;
    if (getString(custom, "kind") === ACP_MODEL_EVENT) {
      name = acpModelName(getString(custom, "model"));
    } else {
      const update = getObject(acpExchangeOf(item), "update");
      if (getString(update, "sessionUpdate") !== "usage_update") continue;
      const meta = getObject(update, "_meta");
      name = acpModelName(getString(meta, "_claude/model") ?? getString(meta, "model"));
    }
    if (name) names.add(name);
  }
  return names;
}

function isAcpInterrupt(item: RunStreamItem): boolean {
  if (petriEventName(item) !== "step.progress.recorded") return false;
  const custom = getObject(getObject(petriBody(item), "ev"), "custom");
  return (
    getString(custom, "kind") === AGENT_INTERRUPTED_EVENT &&
    getString(custom, "backend") === ACP_ENVELOPE_KIND
  );
}

/**
 * The transcript of a stage's ACP session, from the `kind: "acp"` envelopes
 * Petri records with `step.progress.recorded` (`{kind, node, firing,
 * attempt, scope, event}`, `event` being `{method: "session/update", update,
 * session_id, seq, tool_call_id?}`). `null` when the stage recorded none.
 *
 * - Consecutive `agent_message_chunk` text joins into one message. A new
 *   message starts when the `messageId` changes, or after a tool call, a
 *   thought or an interrupt came between two chunks.
 * - Consecutive `agent_thought_chunk` text joins into one thought the same way.
 * - `tool_call` and every `tool_call_update` merge by `toolCallId` into one
 *   call, placed where it was first seen.
 * - Every other update (`ACP_NON_TRANSCRIPT_UPDATES`, plans, the agent's echo
 *   of the prompt) and every other method is not part of the transcript.
 *
 * One pass, linear in the number of items: a long session records thousands
 * of chunks, and chunks collect in arrays that join once per segment.
 */
export function acpTranscriptOf(items: PetriStream): AcpTranscript | null {
  const builders: EntryBuilder[] = [];
  const tools = new Map<string, ToolBuilder>();
  let open: SegmentBuilder | null = null;
  let sawEnvelope = false;
  let sawMessage = false;

  for (const item of items) {
    if (isAcpInterrupt(item)) {
      open = null;
      builders.push({ kind: "interrupt", ts: streamItemTs(item) });
      continue;
    }
    const exchange = acpExchangeOf(item);
    if (!exchange) continue;
    sawEnvelope = true;
    if (getString(exchange, "method") !== "session/update") continue;
    const update = getObject(exchange, "update");
    const kind = getString(update, "sessionUpdate");
    if (!update || !kind) continue;
    const ts = streamItemTs(item);

    switch (kind) {
      case "agent_message_chunk":
      case "agent_thought_chunk": {
        const content = getObject(update, "content");
        if (getString(content, "type") !== "text") break;
        const text = typeof content?.text === "string" ? content.text : "";
        if (!text) break;
        const segmentKind = kind === "agent_message_chunk" ? "message" : "thought";
        if (segmentKind === "message") sawMessage = true;
        const messageId = getString(update, "messageId") ?? null;
        const continues =
          open !== null &&
          open.kind === segmentKind &&
          (messageId === null || open.messageId === null || open.messageId === messageId);
        if (open !== null && continues) {
          open.parts.push(text);
          open.ts = ts;
          open.messageId ??= messageId;
        } else {
          open = { kind: segmentKind, startTs: ts, ts, parts: [text], messageId };
          builders.push({ kind: "segment", segment: open });
        }
        break;
      }
      case "tool_call":
      case "tool_call_update": {
        open = null;
        const id = getString(update, "toolCallId") ?? getString(exchange, "tool_call_id");
        if (!id) break;
        let tool = tools.get(id);
        if (!tool) {
          tool = {
            call: {
              toolCallId: id,
              toolName: "",
              title: null,
              toolKind: null,
              status: "pending",
              rawInput: {},
              output: "",
              locations: [],
              startTs: ts,
              endTs: null,
            },
            metaName: null,
            name: null,
            contentText: null,
            rawOutputText: null,
          };
          tools.set(id, tool);
          builders.push({ kind: "tool", tool });
        }
        mergeToolUpdate(tool, update, ts);
        break;
      }
      default:
        break;
    }
  }

  if (!sawEnvelope) return null;

  const entries: AcpTranscriptEntry[] = [];
  const pendingTools: AcpToolCall[] = [];
  for (const builder of builders) {
    switch (builder.kind) {
      case "segment": {
        const { segment } = builder;
        const text = segment.parts.join("");
        if (segment.kind === "message") {
          entries.push({
            kind: "message",
            startTs: segment.startTs,
            ts: segment.ts,
            text,
            messageId: segment.messageId,
          });
        } else {
          entries.push({ kind: "thought", startTs: segment.startTs, ts: segment.ts, text });
        }
        break;
      }
      case "tool": {
        const call = finishTool(builder.tool);
        entries.push({ kind: "tool", call });
        if (isAcpToolInFlight(call.status)) pendingTools.push(call);
        break;
      }
      case "interrupt":
        entries.push({ kind: "interrupt", ts: builder.ts });
        break;
    }
  }
  return { entries, pendingTools, sawMessage };
}

// ── Step logs ───────────────────────────────────────────────────────────

/**
 * One line a step wrote, from a `step.progress.recorded` whose event is a
 * `StepEvent::Log` (`ev.log = {stream, line}`): a command's or a container's
 * stdout and stderr, an ACP agent's stderr.
 */
export interface StepLogLine {
  /** The `stream_seq`: the line's key and its order. */
  seq: number;
  /** When the line was recorded, as epoch milliseconds. */
  recordedAt: number;
  /** The stage label (`node@visit`), or the node's name for a lowering node. */
  stageLabel: string | null;
  stream: "stdout" | "stderr";
  line: string;
  /** The line's place in its item, when one item holds several lines. */
  part?: number;
}

/** The stage label the log gives a sandbox's bootstrap script. */
export const BOOTSTRAP_LOG_LABEL = "bootstrap";

/**
 * The step log lines of a run's stream, in stream order, with the lines of
 * the sandbox's bootstrap script (`sandbox.bootstrap.output`).
 */
export function stepLogLinesOf(stream: PetriStream): StepLogLine[] {
  const out: StepLogLine[] = [];
  for (const item of stream) {
    if (platformRecordKind(item) === "sandbox.bootstrap.output") {
      const chunk = getString(record(item), "chunk");
      if (!chunk) continue;
      chunk
        .replace(/\n$/, "")
        .split("\n")
        .forEach((line, part) => {
          out.push({
            seq: item.stream_seq,
            recordedAt: item.recorded_at,
            stageLabel: BOOTSTRAP_LOG_LABEL,
            stream: "stdout",
            line,
            part,
          });
        });
      continue;
    }
    if (petriEventName(item) !== "step.progress.recorded") continue;
    const log = getObject(getObject(petriBody(item), "ev"), "log");
    if (!log) continue;
    const line = typeof log.line === "string" ? log.line : null;
    if (line === null) continue;
    out.push({
      seq: item.stream_seq,
      recordedAt: item.recorded_at,
      stageLabel: petriStageLabel(item) ?? getString(subjectNode(item), "name") ?? null,
      stream: getString(log, "stream") === "stderr" ? "stderr" : "stdout",
      line,
    });
  }
  return out;
}

/** An MCP server an ACP agent stage was offered, or one it was not. */
export interface StageMcpServer {
  name: string;
  /** `http`, `sse`, `stdio`, or for Fabro's own tools the mode tried. */
  transport: string;
  /** Why it was not offered; absent for an offered server. */
  reason?: string;
}

/** Which MCP servers an ACP agent stage's session was offered. */
export interface StageMcpReport {
  offered: StageMcpServer[];
  dropped: StageMcpServer[];
}

/** The custom event kind Petri's ACP agent steps report MCP servers under. */
export const ACP_MCP_EVENT = "attractor.acp.mcp";

function mcpServersOf(value: unknown, withReason: boolean): StageMcpServer[] {
  if (!Array.isArray(value)) return [];
  const out: StageMcpServer[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) continue;
    const name = getString(entry, "name");
    if (!name) continue;
    const server: StageMcpServer = { name, transport: getString(entry, "transport") ?? "" };
    if (withReason) server.reason = getString(entry, "reason") ?? "";
    out.push(server);
  }
  return out;
}

/**
 * The MCP servers a stage's latest ACP session was offered and the ones it
 * was not, from the `attractor.acp.mcp` event Petri records with
 * `step.progress.recorded` (`{kind, node, firing, attempt, offered, dropped}`,
 * names and transports only). `null` when the stage recorded none: a native
 * stage, or an ACP stage offered nothing.
 */
export function mcpReportOf(items: PetriStream): StageMcpReport | null {
  let latest: StageMcpReport | null = null;
  for (const item of items) {
    if (petriEventName(item) !== "step.progress.recorded") continue;
    const custom = getObject(getObject(petriBody(item), "ev"), "custom");
    if (getString(custom, "kind") !== ACP_MCP_EVENT || !custom) continue;
    latest = {
      offered: mcpServersOf(custom.offered, false),
      dropped: mcpServersOf(custom.dropped, true),
    };
  }
  return latest;
}

/**
 * The condition a `route.applied` item's edge matched, as written: the
 * record's `edge` keys the subject node's `meta.edges`, whose entry carries
 * the edge's `condition` when it has one (EVENTS.md "Source metadata").
 */
export function matchedCondition(item: RunStreamItem): string | undefined {
  const condition = getString(selectedEdgeMetadata(item), "condition");
  return condition?.trim() ? condition : undefined;
}

/** Missing or inconsistent metadata does not establish an unconditional edge. */
function selectedEdgeMetadata(item: RunStreamItem): UnknownRecord | undefined {
  const body = petriBody(item);
  if (getString(body, "kind") !== "edge") return undefined;
  const edge = getNumber(body, "edge");
  if (edge === undefined || !Number.isSafeInteger(edge) || edge < 0) return undefined;
  const edges = getObject(getObject(subjectNode(item), "meta"), "edges");
  const selected = getObject(edges, String(edge));
  const target = getString(getObject(derived(item), "target"), "name");
  return target && getString(selected, "to") === target ? selected : undefined;
}

/**
 * A command stage's script: the text the step runs rides on the node's
 * `meta.script`, on every event of the stage (EVENTS.md "Source metadata").
 */
export function commandScriptOf(items: PetriStream): string | null {
  for (const item of items) {
    const script = getString(getObject(subjectNode(item), "meta"), "script");
    if (script) return script;
  }
  return null;
}

/**
 * What a command's output capture did not keep, from the final
 * `step.finished` metrics: `output.dropped_bytes` and
 * `output.truncated_lines` count what the caps cut; `output.incomplete`
 * says the capture ended on silence, so the tail may be missing by an
 * amount nobody counted. Absent when the output is whole.
 */
export interface CommandOutputLoss {
  droppedBytes: number;
  truncatedLines: number;
  incomplete: boolean;
}

/**
 * The exit code, duration and output loss of the stage's final
 * `step.finished`: the command step's output carries `exit_status`, its
 * metrics the duration and the loss counters under `custom`.
 */
export function commandOutcomeOf(items: PetriStream): {
  exitCode: number | null;
  durationMs: number;
  outputLoss: CommandOutputLoss | null;
} {
  let exitCode: number | null = null;
  let durationMs = 0;
  let outputLoss: CommandOutputLoss | null = null;
  for (const item of items) {
    if (petriEventName(item) !== "step.finished") continue;
    const outcome = getObject(petriBody(item), "outcome");
    const output = getObject(outcome, "output");
    const metrics = getObject(outcome, "metrics");
    exitCode =
      getNumber(output, "exit_status") ?? getNumber(metrics, "exit_code") ?? exitCode;
    durationMs = getNumber(metrics, "duration_ms") ?? durationMs;
    const custom = getObject(metrics, "custom");
    const droppedBytes = getNumber(custom, "output.dropped_bytes") ?? 0;
    const truncatedLines = getNumber(custom, "output.truncated_lines") ?? 0;
    const incomplete = getBool(custom, "output.incomplete") === true;
    outputLoss =
      droppedBytes > 0 || truncatedLines > 0 || incomplete
        ? { droppedBytes, truncatedLines, incomplete }
        : null;
  }
  return { exitCode, durationMs, outputLoss };
}

/** The one-line note the stage view shows beside output that is not whole. */
export function outputLossNote(loss: CommandOutputLoss | null): string | null {
  if (!loss) return null;
  const parts: string[] = [];
  if (loss.droppedBytes > 0) {
    parts.push(`${loss.droppedBytes.toLocaleString()} bytes dropped`);
  }
  if (loss.truncatedLines > 0) {
    parts.push(`${loss.truncatedLines} ${loss.truncatedLines === 1 ? "line" : "lines"} cut`);
  }
  const counted = parts.length > 0 ? `Output truncated: ${parts.join(", ")}` : null;
  if (!loss.incomplete) return counted;
  const tail = "the capture ended on silence, so the tail may be missing";
  return counted ? `${counted}; ${tail}` : `Output may be incomplete: ${tail}`;
}

// ── Stages from the projection ──────────────────────────────────────────

const STAGE_STATES: ReadonlySet<string> = new Set(Object.values(StageState));

/**
 * The sidebar stages a projection describes, sorted by their first event.
 * The API serves the same rows through `/runs/{id}/stages`; this derivation
 * lets a view (and a test) build them from the projection alone.
 */
export function stagesFromProjection(projection: RunProjection): Stage[] {
  const stages: Stage[] = [];
  for (const [id, stage] of Object.entries(projection.stages ?? {})) {
    const at = id.lastIndexOf("@");
    const name = at > 0 ? id.slice(0, at) : id;
    const visit = at > 0 ? Number.parseInt(id.slice(at + 1), 10) || 1 : 1;
    const branch = stage.parallel_branch_id ?? null;
    const branchAt = branch ? branch.lastIndexOf(":") : -1;
    const status = STAGE_STATES.has(stage.state) ? stage.state : StageState.PENDING;
    stages.push({
      id,
      name,
      handler: (stage as { handler?: Stage["handler"] }).handler ?? "agent",
      nodeId: name,
      visit,
      graphVisit: (stage as { graph_visit?: number | null }).graph_visit ?? null,
      resumedFromStageId: null,
      parallelGroupId: branch && branchAt > 0 ? branch.slice(0, branchAt) : null,
      parallelBranchIndex:
        branch && branchAt > 0 ? Number.parseInt(branch.slice(branchAt + 1), 10) : null,
      status,
      duration:
        stage.timing?.wall_time_ms != null ? formatDurationMs(stage.timing.wall_time_ms) : "--",
      startedAt: stage.started_at ?? null,
      providerUsed: stage.provider_used ?? null,
      usage: stage.usage,
      firstEventSeq: stage.first_event_seq,
    } as Stage & { firstEventSeq: number });
  }
  // Stages list in the order they started. The branches of one fork start
  // concurrently, so among themselves they list by branch index, anchored
  // at the first of them to start.
  const seqOf = (stage: Stage) => (stage as Stage & { firstEventSeq?: number }).firstEventSeq ?? 0;
  const groupAnchor = new Map<string, number>();
  for (const stage of stages) {
    if (stage.parallelGroupId == null) continue;
    const anchor = groupAnchor.get(stage.parallelGroupId);
    if (anchor == null || seqOf(stage) < anchor) groupAnchor.set(stage.parallelGroupId, seqOf(stage));
  }
  const sortKey = (stage: Stage): [number, number] =>
    stage.parallelGroupId == null
      ? [seqOf(stage), -1]
      : [groupAnchor.get(stage.parallelGroupId) ?? seqOf(stage), stage.parallelBranchIndex ?? -1];
  stages.sort((a, b) => {
    const [aSeq, aIndex] = sortKey(a);
    const [bSeq, bIndex] = sortKey(b);
    return aSeq - bSeq || aIndex - bIndex;
  });
  return stages.map(({ firstEventSeq: _, ...stage }: Stage & { firstEventSeq?: number }) => stage);
}
