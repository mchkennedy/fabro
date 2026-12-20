import { describe, expect, test } from "bun:test";
import type { StageState } from "@qltysh/fabro-api-client";

import {
  aggregateGraphNodeStatus,
  deriveStageGroups,
  rollupStageGroups,
  type Stage,
} from "../lib/stage-sidebar";
import { makeStage as baseMakeStage } from "../lib/test-utils";
import {
  clusterGroupPrefix,
  executedGraphIds,
  graphVisualFor,
  parseEdgeTitle,
  planGraphNode,
  sanitizeClusterName,
} from "./use-annotated-run-graph-svg";

function makeStage(nodeId: string, visit: number, status: StageState, minute = 0): Stage {
  return baseMakeStage({
    id: `${nodeId}@${visit}`,
    name: nodeId,
    nodeId,
    visit,
    status,
    startedAt: new Date(Date.UTC(2026, 11, 21, 12, minute)).toISOString(),
  });
}

const NODES = [
  "start",
  "spec.draft",
  "spec.gate",
  "implement.plan",
  "implement.checks.verify",
  "implement.checks.fixup",
  "exit",
];
const hierarchy = deriveStageGroups(NODES);

function plan(dotId: string, stages: Stage[], terminalOutcome: "succeeded" | "failed" | "dead" | null = null) {
  const stageById = new Map(stages.map((s) => [s.id, s]));
  return planGraphNode({
    dotId,
    aggregated: aggregateGraphNodeStatus(stages),
    stageById,
    groups: hierarchy.groups,
    rollups: rollupStageGroups(hierarchy, stages, { runOutcome: "active" }),
    terminalOutcome,
  });
}

describe("graphVisualFor", () => {
  test("follows the consistency matrix", () => {
    expect(graphVisualFor("awaiting_input")).toBe("awaiting");
    expect(graphVisualFor("running")).toBe("running");
    expect(graphVisualFor("retrying")).toBe("running");
    expect(graphVisualFor("failed")).toBe("failed");
    expect(graphVisualFor("succeeded")).toBe("completed");
    expect(graphVisualFor("partially_succeeded")).toBe("completed");
    expect(graphVisualFor("pending")).toBeNull();
    expect(graphVisualFor("skipped")).toBeNull();
    expect(graphVisualFor("cancelled")).toBeNull();
    expect(graphVisualFor(undefined)).toBeNull();
  });
});

describe("planGraphNode", () => {
  test("a leaf awaiting input is styled as a static gate and opens its latest visit", () => {
    const result = plan("spec.gate", [makeStage("spec.draft", 1, "succeeded"), makeStage("spec.gate", 1, "awaiting_input", 1)]);
    expect(result).toMatchObject({ kind: "stage", stageId: "spec.gate@1", visual: "awaiting" });
  });

  test("a collapsed group highlights its inner awaiting stage", () => {
    const stages = [makeStage("spec.draft", 1, "succeeded"), makeStage("spec.gate", 1, "awaiting_input", 1)];
    expect(plan("spec", stages)).toEqual({ kind: "group", prefix: "spec", visual: "awaiting" });
  });

  test("a collapsed group pulses while a fixup runs after a failed verify", () => {
    const stages = [
      makeStage("implement.plan", 1, "succeeded", 0),
      makeStage("implement.checks.verify", 1, "failed", 1),
      makeStage("implement.checks.fixup", 1, "running", 2),
    ];
    expect(plan("implement", stages)).toEqual({ kind: "group", prefix: "implement", visual: "running" });
    expect(plan("implement.checks", stages)).toEqual({
      kind: "group",
      prefix: "implement.checks",
      visual: "running",
    });
  });

  test("an unstarted collapsed group gets no status styling", () => {
    expect(plan("implement", [makeStage("spec.draft", 1, "running")])).toEqual({
      kind: "group",
      prefix: "implement",
      visual: null,
    });
  });

  test("exit follows the run's terminal outcome; unknown nodes stay plain", () => {
    expect(plan("exit", [], "succeeded")).toEqual({ kind: "exit", visual: "completed" });
    expect(plan("exit", [], "dead")).toEqual({ kind: "exit", visual: "failed" });
    expect(plan("exit", [])).toEqual({ kind: "plain" });
    expect(plan("start", [])).toEqual({ kind: "plain" });
  });
});

describe("clusterGroupPrefix", () => {
  test("matches the cluster id attribute exactly", () => {
    expect(clusterGroupPrefix({ id: "cluster_implement.checks", title: null }, hierarchy.groups)).toBe(
      "implement.checks",
    );
  });

  test("falls back to the sanitized subgraph name in the title", () => {
    expect(sanitizeClusterName("implement.checks")).toBe("implement_checks");
    expect(clusterGroupPrefix({ id: "a_1", title: "cluster_implement_checks" }, hierarchy.groups)).toBe(
      "implement.checks",
    );
  });

  test("ignores clusters that are not subworkflow groups", () => {
    expect(clusterGroupPrefix({ id: "cluster_other", title: "cluster_other" }, hierarchy.groups)).toBeNull();
    expect(clusterGroupPrefix({ id: "graph0", title: "G" }, hierarchy.groups)).toBeNull();
  });
});

describe("edges", () => {
  test("parseEdgeTitle splits directed, undirected and ported edges", () => {
    expect(parseEdgeTitle("implement->review")).toEqual(["implement", "review"]);
    expect(parseEdgeTitle("a--b")).toEqual(["a", "b"]);
    expect(parseEdgeTitle("apply-changes:s->verify:n")).toEqual(["apply-changes", "verify"]);
    expect(parseEdgeTitle("not an edge")).toBeNull();
  });

  test("executed ids cover stages, started groups, start and a finished exit", () => {
    const stages = [makeStage("spec.draft", 1, "succeeded"), makeStage("spec.gate", 1, "running", 1)];
    const rollups = rollupStageGroups(hierarchy, stages, { runOutcome: "active" });
    const running = executedGraphIds({ stages, rollups, terminalOutcome: null });
    expect([...running].sort()).toEqual(["spec", "spec.draft", "spec.gate", "start"]);
    expect(executedGraphIds({ stages, rollups, terminalOutcome: "succeeded" }).has("exit")).toBe(true);
    expect(executedGraphIds({ stages: [], rollups: new Map(), terminalOutcome: null }).size).toBe(0);
  });
});
