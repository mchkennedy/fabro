import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import type { Run } from "@qltysh/fabro-api-client";

import { makeProjectRun } from "../../lib/project-fixtures";
import { setupReactTestEnv, textContent } from "../../lib/test-utils";

let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const passthrough = ({ children }: any) => createElement("span", null, children);
mock.module("../../components/editable-run-title", () => ({
  EditableRunTitle: ({ title }: { title: string }) => createElement("h1", null, title),
}));
mock.module("../../components/pull-request-control", () => ({ PullRequestControl: () => null }));
mock.module("../../components/size-chip", () => ({ SizeChip: () => null }));
mock.module("./actions", () => ({ ActionsMenu: () => null }));
mock.module("../../components/ui", () => ({
  HoverCard: passthrough,
  Tooltip: passthrough,
  PopoverHeader: passthrough,
  PopoverRow: passthrough,
  PopoverRows: passthrough,
  PRIMARY_BUTTON_CLASS: "",
  SECONDARY_BUTTON_CLASS: "",
}));
mock.module("../../lib/queries", () => ({ useRunPullRequest: () => ({ data: undefined }) }));

const { RunDetailHeader, liveRunElapsed, runHeaderStatusLabel } = await import("./header");
const { buildRunDetailRun } = await import("./model");
mock.restore();

function render(summary: Run, now = Date.parse("2026-12-01T12:05:00Z")) {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter>
        <RunDetailHeader
          runId={summary.id}
          run={buildRunDetailRun(summary)}
          summary={summary}
          fullHeight={false}
          now={now}
          actions={{
            approval: { visible: false, pending: false, onApprove: () => {} },
            menu: {} as any,
            askTrigger: null,
          }}
        />
      </MemoryRouter>,
    );
  });
}

function breadcrumb() {
  const nav = renderer.root.find((node) => node.type === "nav" && node.props["aria-label"] === "Breadcrumb");
  return {
    text: textContent(nav),
    links: nav.findAll((node) => typeof node.props.to === "string").map((node) => node.props.to as string),
  };
}

const deliverWorkflow = { slug: "deliver", name: "Deliver", graph_name: null, node_count: 0, edge_count: 0 };

describe("RunDetailHeader", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("leads back through the run's project when it has one", () => {
    render(
      makeProjectRun("run-1", {
        title: "Ship dark mode",
        workflow: deliverWorkflow,
        project: { id: "regcom", name: "RegCom" },
      }),
    );

    const crumbs = breadcrumb();
    expect(crumbs.text).toBe("ProjectsRegComDeliverShip dark mode");
    expect(crumbs.links.slice(0, 2)).toEqual(["/projects", "/projects/regcom"]);
    const chip = renderer.root.find(
      (node) => node.props.to === "/projects/regcom" && node.props.title === "Open project RegCom",
    );
    expect(textContent(chip)).toBe("RegCom");
  });

  test("omits duplicate repo chip when project name matches repository name", () => {
    render(
      makeProjectRun("run-1", {
        title: "Ship dark mode",
        workflow: deliverWorkflow,
        repository: { name: "mchkennedy/regcom", owner: "mchkennedy", provider: "github", url: null, branch: null },
        project: { id: "regcom", name: "regcom" },
      }),
    );

    const metadataMatches = textContent(renderer.root).match(/regcom/gi) ?? [];
    // Once in the breadcrumb and once as the clickable project chip (not duplicated by repoChip).
    expect(metadataMatches).toHaveLength(2);
  });

  test("falls back to the runs list when the run is on no project", () => {
    render(makeProjectRun("run-1", { title: "Ship dark mode", workflow: deliverWorkflow }));

    const crumbs = breadcrumb();
    expect(crumbs.text).toBe("RunsDeliverShip dark mode");
    expect(crumbs.links[0]).toBe("/runs");
    expect(renderer.root.findAll((node) => String(node.props.to ?? "").startsWith("/projects"))).toHaveLength(0);
  });

  test("a run blocked on a person reads Blocked · Awaiting input", () => {
    const blocked = makeProjectRun("run-1", {
      lifecycle: {
        ...makeProjectRun("x").lifecycle,
        status: { kind: "blocked", blocked_reason: "human_input_required" },
      },
    });
    render(blocked);
    expect(textContent(renderer.root)).toContain("Blocked · Awaiting input");
    expect(runHeaderStatusLabel(makeProjectRun("run-2"), "Running")).toBe("Running");
  });

  const startedAt = "2026-12-01T12:01:00Z";
  const at = (secs: number) => Date.parse(startedAt) + secs * 1000;
  function runWithStatus(status: Run["lifecycle"]["status"], completedAt: string | null = null) {
    const run = makeProjectRun("run-1");
    return {
      ...run,
      lifecycle: { ...run.lifecycle, status },
      timestamps: { ...run.timestamps, started_at: startedAt, completed_at: completedAt },
      timing: { wall_time_ms: 90_000, active_time_ms: 0, inference_time_ms: 0, tool_time_ms: 0 },
    } as Run;
  }

  test("counts a live run's duration up from its start", () => {
    for (const status of [
      { kind: "starting" },
      { kind: "running" },
      { kind: "blocked", blocked_reason: "human_input_required" },
    ] as Run["lifecycle"]["status"][]) {
      const run = runWithStatus(status);
      expect(liveRunElapsed(run, at(241))).toBe("4m 1s");
      expect(liveRunElapsed(run, at(242))).toBe("4m 2s");
    }
    render(runWithStatus({ kind: "running" }), at(242));
    expect(textContent(renderer.root)).toContain("4m 2s");
  });

  test("a finished run keeps its recorded duration", () => {
    const run = runWithStatus({ kind: "succeeded", reason: "completed" }, "2026-12-01T12:02:30Z");
    expect(liveRunElapsed(run, at(9_999))).toBeNull();
    render(run, at(9_999));
    expect(textContent(renderer.root)).toContain("1m 30s");
  });
});
