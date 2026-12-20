import { describe, expect, test } from "bun:test";
import type { PaginatedRunStageList, StageHandler, StageState } from "@qltysh/fabro-api-client";

import type { Stage } from "../components/stage-sidebar";
import {
  ACTIVE_STAGE_STATES,
  IN_FLIGHT_STAGE_STATES,
  SPINNING_STAGE_STATES,
  aggregateGraphNodeStatus,
  collapseGroupPrefix,
  deriveStageGroups,
  expandGroupPrefix,
  formatGroupSummary,
  formatStageLabel,
  graphExpandParam,
  groupStagesForSidebar,
  inferRunOutcome,
  mapRunStagesToSidebarStages,
  rollupStageGroup,
  rollupStageGroups,
  runGraphNodeIds,
  runRollupOutcome,
  stageDisplayName,
  type SidebarItem,
} from "./stage-sidebar";
import { makeUsage } from "./test-fixtures";
import { makeStage as baseMakeStage } from "./test-utils";

function makeStage(nodeId: string, visit: number, status: StageState): Stage {
  return baseMakeStage({ id: `${nodeId}@${visit}`, name: nodeId, nodeId, visit, status });
}

describe("mapRunStagesToSidebarStages", () => {
  test("maps two visits of the same node to distinct sidebar entries", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "apply-changes@1",
          name: "Apply Changes",
          handler: "command",
          status: "succeeded",
          wall_time_ms: 12500,
          node_id: "apply",
          visit: 1,
          provider_used: {
            mode: "prompt",
            provider: "openai",
            model: "gpt-5.5",
            reasoning_effort: "high",
          },
          usage: makeUsage(
            {
              input: 28_640,
              output: 7_550,
              reasoning: 1_200,
              cache_read: 4_800,
              cache_write: 1_500,
            },
            720_000,
          ),
        },
        {
          id: "apply-changes@2",
          name: "Apply Changes",
          handler: "agent",
          status: "running",
          node_id: "apply",
          visit: 2,
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    const result = mapRunStagesToSidebarStages(stages);
    expect(result).toHaveLength(2);

    expect(result[0].id).toBe("apply-changes@1");
    expect(result[0].handler).toBe("command");
    expect(result[0].nodeId).toBe("apply");
    expect(result[0].visit).toBe(1);
    expect(result[0].providerUsed).toEqual({
      mode: "prompt",
      provider: "openai",
      model: "gpt-5.5",
      reasoning_effort: "high",
    });
    // Each visit keeps its own tokens and cost, so the stage popover never
    // shows a sibling visit's usage.
    expect(result[0].usage.cost?.usd_micros).toBe(720_000);
    expect(result[1].usage.cost).toBeUndefined();
    expect(formatStageLabel(result[0])).toBe("Apply Changes");

    expect(result[1].id).toBe("apply-changes@2");
    expect(result[1].handler).toBe("agent");
    expect(result[1].nodeId).toBe("apply");
    expect(result[1].visit).toBe(2);
    expect(formatStageLabel(result[1])).toBe("Apply Changes@2");
  });

  test("filters by node_id (suffixed start@1 / exit@1 are still hidden)", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "start@1",
          name: "start",
          handler: "start",
          status: "succeeded",
          node_id: "start",
          visit: 1,
          usage: makeUsage(),
        },
        {
          id: "verify@1",
          name: "verify",
          handler: "human",
          status: "succeeded",
          node_id: "verify",
          visit: 1,
          usage: makeUsage(),
        },
        {
          id: "exit@1",
          name: "exit",
          handler: "exit",
          status: "succeeded",
          node_id: "exit",
          visit: 1,
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    const result = mapRunStagesToSidebarStages(stages);
    expect(result.map((s) => s.id)).toEqual(["verify@1"]);
  });

  test("missing duration renders as '--'", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "verify@1",
          name: "verify",
          handler: "wait",
          status: "running",
          node_id: "verify",
          visit: 1,
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    expect(mapRunStagesToSidebarStages(stages)[0].duration).toBe("--");
  });

  test("maps a resumed execution's identity fields and keeps both entries in order", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "work@1",
          name: "work",
          handler: "agent",
          status: "cancelled",
          node_id: "work",
          visit: 1,
          graph_visit: 1,
          usage: makeUsage(),
        },
        {
          id: "work@2",
          name: "work",
          handler: "agent",
          status: "running",
          node_id: "work",
          visit: 2,
          graph_visit: 1,
          resumed_from_stage_id: "work@1",
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    const result = mapRunStagesToSidebarStages(stages);
    expect(result.map((s) => s.id)).toEqual(["work@1", "work@2"]);
    expect(result[0].status).toBe("cancelled");
    expect(result[0].resumedFromStageId).toBeNull();
    expect(result[1].status).toBe("running");
    expect(result[1].graphVisit).toBe(1);
    expect(result[1].resumedFromStageId).toBe("work@1");
    expect(formatStageLabel(result[1])).toBe("work@2");
  });

  test("omits identity fields for stages recorded before execution tracking", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "verify@1",
          name: "verify",
          handler: "agent",
          status: "succeeded",
          node_id: "verify",
          visit: 1,
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    const result = mapRunStagesToSidebarStages(stages);
    expect(result[0].graphVisit).toBeNull();
    expect(result[0].resumedFromStageId).toBeNull();
  });

  test("maps parallel branch identity without parsing it in the client", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "review_opus@2",
          name: "review_opus",
          handler: "agent",
          status: "running",
          node_id: "review_opus",
          visit: 2,
          parallel_group_id: "review_fork@1",
          parallel_branch_index: 3,
        },
      ],
      meta: { has_more: false },
    };

    const result = mapRunStagesToSidebarStages(stages);
    expect(result[0].parallelGroupId).toBe("review_fork@1");
    expect(result[0].parallelBranchIndex).toBe(3);
  });

  test("preserves the authoritative handler for renderer dispatch", () => {
    const stages: PaginatedRunStageList = {
      data: [
        {
          id: "approval@1",
          name: "approval",
          handler: "human" satisfies StageHandler,
          status: "pending",
          node_id: "approval",
          visit: 1,
          usage: makeUsage(),
        },
      ],
      meta: { has_more: false },
    };

    expect(mapRunStagesToSidebarStages(stages)[0].handler).toBe("human");
  });
});

describe("aggregateGraphNodeStatus", () => {
  test("(failed, running) renders as running and clicks open the latest visit", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("verify", 1, "failed"),
      makeStage("verify", 2, "running"),
    ]);
    expect(result.get("verify")).toEqual({
      displayStatus: "running",
      latestStageId: "verify@2",
    });
  });

  test("(failed, succeeded) renders as succeeded — failure-then-fix shows healed", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("verify", 1, "failed"),
      makeStage("verify", 2, "succeeded"),
    ]);
    expect(result.get("verify")).toEqual({
      displayStatus: "succeeded",
      latestStageId: "verify@2",
    });
  });

  test("(succeeded, failed) renders as failed and clicks open the latest visit", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("verify", 1, "succeeded"),
      makeStage("verify", 2, "failed"),
    ]);
    expect(result.get("verify")).toEqual({
      displayStatus: "failed",
      latestStageId: "verify@2",
    });
  });

  test("(running, retrying) — latest active wins", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("verify", 1, "running"),
      makeStage("verify", 2, "retrying"),
    ]);
    expect(result.get("verify")).toEqual({
      displayStatus: "retrying",
      latestStageId: "verify@2",
    });
  });

  test("orders by visit even when input is shuffled", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("verify", 2, "running"),
      makeStage("verify", 1, "failed"),
    ]);
    expect(result.get("verify")?.latestStageId).toBe("verify@2");
  });

  test("single visit per node is unaffected", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("plan", 1, "succeeded"),
      makeStage("apply", 1, "running"),
    ]);
    expect(result.get("plan")).toEqual({
      displayStatus: "succeeded",
      latestStageId: "plan@1",
    });
    expect(result.get("apply")).toEqual({
      displayStatus: "running",
      latestStageId: "apply@1",
    });
  });
});

describe("stage state sets", () => {
  test("awaiting_input is active and in flight but never spins", () => {
    expect(ACTIVE_STAGE_STATES.has("awaiting_input")).toBe(true);
    expect(IN_FLIGHT_STAGE_STATES.has("awaiting_input")).toBe(true);
    expect(SPINNING_STAGE_STATES.has("awaiting_input")).toBe(false);
    expect(SPINNING_STAGE_STATES.has("running")).toBe(true);
    expect(SPINNING_STAGE_STATES.has("retrying")).toBe(true);
  });

  test("an awaiting visit keeps a node active over an earlier failure", () => {
    const result = aggregateGraphNodeStatus([
      makeStage("gate", 1, "failed"),
      makeStage("gate", 2, "awaiting_input"),
    ]);
    expect(result.get("gate")?.displayStatus).toBe("awaiting_input");
  });
});

// A deliver-shaped graph: imported subworkflows under dotted prefixes.
const DELIVER_NODES = [
  "start",
  "spec.draft",
  "spec.gate",
  "implement.setup.setup",
  "implement.plan",
  "implement.checks.verify",
  "implement.checks.fixup",
  "test.setup.setup",
  "test.run",
  "review.setup.setup",
  "exit",
];

describe("deriveStageGroups", () => {
  test("a flat workflow has no groups", () => {
    const hierarchy = deriveStageGroups(["start", "plan", "apply", "exit"]);
    expect(hierarchy.groups.size).toBe(0);
    expect(hierarchy.entries.map((e) => e.kind)).toEqual(["leaf", "leaf", "leaf", "leaf"]);
    expect(hierarchy.groupPathByNode.get("plan")).toEqual([]);
  });

  test("groups multi-child prefixes and nests them", () => {
    const hierarchy = deriveStageGroups(DELIVER_NODES);
    expect([...hierarchy.groups.keys()].sort()).toEqual([
      "implement",
      "implement.checks",
      "spec",
      "test",
    ]);
    const checks = hierarchy.groups.get("implement.checks")!;
    expect(checks.label).toBe("checks");
    expect(checks.parentPrefix).toBe("implement");
    expect(checks.nodeIds).toEqual(["implement.checks.verify", "implement.checks.fixup"]);
    expect(hierarchy.groups.get("implement")!.nodeIds).toHaveLength(4);
    expect(hierarchy.groupPathByNode.get("implement.checks.fixup")).toEqual([
      "implement",
      "implement.checks",
    ]);
  });

  test("single-child namespaces flatten into their parent", () => {
    const hierarchy = deriveStageGroups(DELIVER_NODES);
    // implement.setup holds only implement.setup.setup: a leaf inside implement.
    expect(hierarchy.groups.has("implement.setup")).toBe(false);
    expect(hierarchy.groupPathByNode.get("implement.setup.setup")).toEqual(["implement"]);
    expect(hierarchy.groupPathByNode.get("test.setup.setup")).toEqual(["test"]);
    // review holds a single node in total, so it is no group at all.
    expect(hierarchy.groups.has("review")).toBe(false);
    expect(hierarchy.groups.has("review.setup")).toBe(false);
    expect(hierarchy.groupPathByNode.get("review.setup.setup")).toEqual([]);
  });

  test("a single-child chain hoists the inner group and labels it relative to its parent", () => {
    const hierarchy = deriveStageGroups(["x.y.a", "x.y.b"]);
    expect([...hierarchy.groups.keys()]).toEqual(["x.y"]);
    expect(hierarchy.groups.get("x.y")!.label).toBe("x.y");
    expect(hierarchy.groups.get("x.y")!.parentPrefix).toBeNull();
  });

  test("a prefix that is itself a node id stays a leaf (hand-written dotted ids)", () => {
    const hierarchy = deriveStageGroups(["deploy", "deploy.prod", "deploy.staging"]);
    expect(hierarchy.groups.size).toBe(0);
    expect(hierarchy.groupPathByNode.get("deploy.prod")).toEqual([]);
  });

  test("runGraphNodeIds merges spec nodes with the stages' nodes", () => {
    const ids = runGraphNodeIds({ "a.x": {}, "a.y": {} }, [makeStage("b", 1, "running")]);
    expect(ids.sort()).toEqual(["a.x", "a.y", "b"]);
    expect(runGraphNodeIds(undefined, [makeStage("b", 1, "running")])).toEqual(["b"]);
  });
});

/** A stage started `minute` minutes past the hour, lasting `durationMin`. */
function timed(
  nodeId: string,
  visit: number,
  status: StageState,
  minute: number,
  durationMin?: number,
): Stage {
  return baseMakeStage({
    id: `${nodeId}@${visit}`,
    name: nodeId,
    nodeId,
    visit,
    status,
    startedAt: new Date(Date.UTC(2026, 11, 21, 12, minute)).toISOString(),
    wallTimeMs: durationMin == null ? null : durationMin * 60_000,
  });
}

const CHECKS = { nodeIds: ["implement.checks.verify", "implement.checks.fixup"] };
const NOW = Date.UTC(2026, 11, 21, 12, 30);

describe("rollupStageGroup", () => {
  test("an unstarted group is pending with no stages", () => {
    const rollup = rollupStageGroup(CHECKS, [timed("plan", 1, "running", 0)], { runOutcome: "active" });
    expect(rollup.status).toBe("pending");
    expect(rollup.stageCount).toBe(0);
  });

  test("precedence: awaiting_input > running > failed > succeeded", () => {
    const group = { nodeIds: ["g.a", "g.b", "g.c", "g.d"] };
    const base = [timed("g.c", 1, "failed", 1, 1), timed("g.d", 1, "succeeded", 0, 1)];
    expect(
      rollupStageGroup(group, [...base, timed("g.a", 1, "awaiting_input", 2), timed("g.b", 1, "running", 3)], {
        runOutcome: "active",
      }).status,
    ).toBe("awaiting_input");
    expect(
      rollupStageGroup(group, [...base, timed("g.b", 1, "running", 0)], { runOutcome: "active" }).status,
    ).toBe("running");
    expect(
      rollupStageGroup(group, [...base, timed("g.b", 1, "retrying", 0)], { runOutcome: "active" }).status,
    ).toBe("retrying");
    expect(rollupStageGroup(group, base, { runOutcome: "failed" }).status).toBe("failed");
  });

  test("fix loop: a failed verify stops counting once fixup starts after it", () => {
    const stages = [
      timed("implement.checks.verify", 1, "failed", 0, 2),
      timed("implement.checks.fixup", 1, "running", 3),
    ];
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "active", now: NOW }).status).toBe("running");
  });

  test("fix loop: between fixup and the next verify the group stays running, not failed", () => {
    const stages = [
      timed("implement.checks.verify", 1, "failed", 0, 2),
      timed("implement.checks.fixup", 1, "succeeded", 3, 4),
    ];
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "active" }).status).toBe("running");
  });

  test("fix loop: recovery reads succeeded once control leaves the group", () => {
    const stages = [
      timed("implement.checks.verify", 1, "failed", 0, 2),
      timed("implement.checks.fixup", 1, "succeeded", 3, 4),
      timed("implement.checks.verify", 2, "succeeded", 8, 2),
      timed("review.run", 1, "running", 11),
    ];
    const rollup = rollupStageGroup(CHECKS, stages, { runOutcome: "active", now: NOW });
    expect(rollup.status).toBe("succeeded");
    expect(rollup.stageCount).toBe(3);
    expect(rollup.latestStageId).toBe("implement.checks.verify@2");
    // From verify@1's start to verify@2's end: 0 → 10 minutes.
    expect(rollup.elapsedMs).toBe(10 * 60_000);
    expect(formatGroupSummary(rollup)).toBe("3 stages · 10m");
  });

  test("a failure that is the group's latest stage still fails it", () => {
    const stages = [
      timed("implement.checks.verify", 1, "failed", 0, 2),
      timed("implement.checks.fixup", 1, "succeeded", 3, 4),
      timed("implement.checks.verify", 2, "failed", 8, 2),
    ];
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "failed" }).status).toBe("failed");
  });

  test("an earlier failure stays superseded even after control leaves", () => {
    const group = { nodeIds: ["g.try", "g.fallback"] };
    const stages = [
      timed("g.try", 1, "failed", 0, 1),
      timed("g.fallback", 1, "succeeded", 2, 1),
      timed("next", 1, "running", 4),
    ];
    expect(rollupStageGroup(group, stages, { runOutcome: "active" }).status).toBe("succeeded");
  });

  test("all-succeeded only reads succeeded once control left or the run succeeded", () => {
    const stages = [timed("implement.checks.verify", 1, "succeeded", 0, 2)];
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "active" }).status).toBe("running");
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "succeeded" }).status).toBe("succeeded");
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "failed" }).status).toBe("pending");
    expect(
      rollupStageGroup(CHECKS, [...stages, timed("review.run", 1, "running", 5)], { runOutcome: "active" })
        .status,
    ).toBe("succeeded");
  });

  test("partially succeeded nodes roll up as partially succeeded", () => {
    const stages = [
      timed("implement.checks.verify", 1, "partially_succeeded", 0, 2),
      timed("implement.checks.fixup", 1, "succeeded", 3, 1),
    ];
    expect(rollupStageGroup(CHECKS, stages, { runOutcome: "succeeded" }).status).toBe(
      "partially_succeeded",
    );
  });

  test("a live group counts concurrent active stages and ticks elapsed to now", () => {
    const group = { nodeIds: ["review.opus", "review.gpt", "review.merge"] };
    const stages = [
      timed("review.opus", 1, "running", 10),
      timed("review.gpt", 1, "running", 10),
      timed("review.merge", 1, "pending", 10),
    ];
    const rollup = rollupStageGroup(group, stages, { runOutcome: "active", now: NOW });
    expect(rollup.activeCount).toBe(2);
    expect(rollup.elapsedMs).toBe(20 * 60_000);
    expect(formatGroupSummary(rollup)).toBe("2 active · 3 stages · 20m");
  });

  test("a single stage reads singular", () => {
    const rollup = rollupStageGroup(CHECKS, [timed("implement.checks.verify", 1, "running", 29)], {
      runOutcome: "active",
      now: NOW,
    });
    expect(formatGroupSummary(rollup)).toBe("1 stage · 1m");
  });

  test("rollupStageGroups rolls up every group, nested ones included", () => {
    const hierarchy = deriveStageGroups(DELIVER_NODES);
    const stages = [
      timed("spec.draft", 1, "succeeded", 0, 1),
      timed("spec.gate", 1, "succeeded", 1, 1),
      timed("implement.plan", 1, "succeeded", 2, 1),
      timed("implement.checks.verify", 1, "failed", 3, 1),
      timed("implement.checks.fixup", 1, "running", 4),
    ];
    const rollups = rollupStageGroups(hierarchy, stages, { runOutcome: "active", now: NOW });
    expect(rollups.get("spec")?.status).toBe("succeeded");
    expect(rollups.get("implement")?.status).toBe("running");
    expect(rollups.get("implement.checks")?.status).toBe("running");
    expect(rollups.get("test")?.status).toBe("pending");
  });
});

describe("run outcome", () => {
  test("maps lifecycle kinds", () => {
    expect(runRollupOutcome(undefined)).toBeUndefined();
    expect(runRollupOutcome("succeeded")).toBe("succeeded");
    expect(runRollupOutcome("failed")).toBe("failed");
    expect(runRollupOutcome("dead")).toBe("failed");
    expect(runRollupOutcome("running")).toBe("active");
    expect(runRollupOutcome("blocked")).toBe("active");
  });

  test("infers from stages when the run isn't known", () => {
    expect(inferRunOutcome([makeStage("a", 1, "awaiting_input")])).toBe("active");
    expect(inferRunOutcome([makeStage("a", 1, "succeeded")])).toBe("succeeded");
    expect(inferRunOutcome([makeStage("a", 1, "failed")])).toBe("failed");
  });
});

function shape(items: SidebarItem[]): unknown[] {
  return items.map((item) =>
    item.kind === "stage" ? `${item.stage.id}:${item.label}` : { [item.group.prefix]: shape(item.items) },
  );
}

describe("groupStagesForSidebar", () => {
  test("nests stages under their groups in execution order, trimming prefixes", () => {
    const hierarchy = deriveStageGroups(DELIVER_NODES);
    const stages = [
      makeStage("spec.draft", 1, "succeeded"),
      makeStage("implement.setup.setup", 1, "succeeded"),
      makeStage("implement.checks.verify", 1, "failed"),
      makeStage("implement.checks.fixup", 1, "succeeded"),
      makeStage("implement.checks.verify", 2, "running"),
      makeStage("review.setup.setup", 1, "pending"),
    ];
    expect(shape(groupStagesForSidebar(stages, hierarchy))).toEqual([
      { spec: ["spec.draft@1:draft"] },
      {
        implement: [
          "implement.setup.setup@1:setup.setup",
          {
            "implement.checks": [
              "implement.checks.verify@1:verify",
              "implement.checks.fixup@1:fixup",
              "implement.checks.verify@2:verify",
            ],
          },
        ],
      },
      "review.setup.setup@1:review.setup.setup",
    ]);
  });

  test("a flat workflow stays a flat list with names unchanged", () => {
    const stages = [makeStage("plan", 1, "succeeded"), makeStage("plan", 2, "running")];
    expect(shape(groupStagesForSidebar(stages, deriveStageGroups(["plan"])))).toEqual([
      "plan@1:plan",
      "plan@2:plan",
    ]);
  });

  test("human-readable names are kept as they are", () => {
    expect(stageDisplayName({ name: "Verify checks" }, "implement.checks")).toBe("Verify checks");
    expect(stageDisplayName({ name: "implement.checks.verify" }, "implement.checks")).toBe("verify");
    expect(stageDisplayName({ name: "implement.checks.verify" }, null)).toBe("implement.checks.verify");
  });
});

describe("graph expansion helpers", () => {
  const hierarchy = deriveStageGroups(DELIVER_NODES);

  test("expanding a nested group expands its ancestors too", () => {
    expect(expandGroupPrefix([], "implement.checks", hierarchy)).toEqual([
      "implement",
      "implement.checks",
    ]);
    expect(expandGroupPrefix(["spec"], "spec", hierarchy)).toEqual(["spec"]);
  });

  test("collapsing a group drops its expanded descendants", () => {
    expect(collapseGroupPrefix(["implement", "implement.checks", "spec"], "implement")).toEqual(["spec"]);
    // A sibling sharing a string prefix is left alone.
    expect(collapseGroupPrefix(["impl", "implement"], "impl")).toEqual(["implement"]);
  });

  test("the expand param is sorted, and absent when nothing is expanded", () => {
    expect(graphExpandParam([])).toBeUndefined();
    expect(graphExpandParam(["test", "implement"])).toBe("implement,test");
  });
});
