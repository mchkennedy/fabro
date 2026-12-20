import { describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import type React from "react";

import { makeStage } from "../lib/test-utils";
import { StageSidebar, type Stage } from "./stage-sidebar";


function mountSidebar(
  stages: Stage[],
  props: Partial<React.ComponentProps<typeof StageSidebar>> = {},
): TestRenderer.ReactTestRenderer {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/runs/run-1"]}>
        <StageSidebar stages={stages} runId="run-1" {...props} />
      </MemoryRouter>,
    );
  });
  return renderer;
}

function renderSidebar(stages: Stage[]): string {
  return JSON.stringify(mountSidebar(stages).toJSON());
}

function text(node: TestRenderer.ReactTestInstance): string {
  return node.children
    .map((child) => (typeof child === "string" ? child : text(child)))
    .join("");
}

function groupHeaders(renderer: TestRenderer.ReactTestRenderer) {
  return renderer.root.findAll(
    (n) => n.type === "button" && n.props["aria-expanded"] !== undefined && n.props.title?.includes(" · "),
  );
}

function stageLinks(renderer: TestRenderer.ReactTestRenderer): string[] {
  return renderer.root
    .findAllByType("a")
    .filter((a) => String(a.props.href ?? a.props.to ?? "").includes("/stages/"))
    // The label span's own text, without the visit badge or duration.
    .map((a) => {
      const label = a.findAll(
        (n) => n.type === "span" && String(n.props.className ?? "").includes("truncate"),
      )[0];
      return label.children.filter((c): c is string => typeof c === "string").join("");
    });
}

function grouped(nodeId: string, visit: number, status: Stage["status"], minute: number): Stage {
  return makeStage({
    id: `${nodeId}@${visit}`,
    name: nodeId,
    nodeId,
    visit,
    status,
    startedAt: new Date(Date.now() - (30 - minute) * 60_000).toISOString(),
    wallTimeMs: status === "running" || status === "awaiting_input" ? null : 60_000,
  });
}

const GRAPH_NODES = [
  "start",
  "spec.draft",
  "spec.gate",
  "implement.setup.setup",
  "implement.checks.verify",
  "implement.checks.fixup",
  "exit",
];

describe("StageSidebar duration", () => {
  test("active stage duration is measured from startedAt, not page load", () => {
    const stage = makeStage({
      status:    "running",
      startedAt: new Date(Date.now() - 90_000).toISOString(),
    });
    expect(renderSidebar([stage])).toContain("1m 30s");
  });

  test("active stage with no startedAt falls back to provided duration", () => {
    const stage = makeStage({ status: "running", startedAt: null, duration: "--" });
    expect(renderSidebar([stage])).toContain("--");
  });

  test("finished stage shows its final duration", () => {
    const stage = makeStage({ status: "succeeded", duration: "2m 10s" });
    expect(renderSidebar([stage])).toContain("2m 10s");
  });
});

describe("StageSidebar labels", () => {
  test("repeat visits show a ×N badge instead of an @N suffix", () => {
    const html = renderSidebar([
      makeStage({ id: "verify@1", name: "verify", nodeId: "verify", visit: 1, status: "failed" }),
      makeStage({ id: "verify@2", name: "verify", nodeId: "verify", visit: 2, status: "running" }),
    ]);
    expect(html).toContain("×2");
    expect(html).not.toContain("verify@2\"");
  });

  test("awaiting input renders a static icon; running spins", () => {
    const renderer = mountSidebar([
      makeStage({ id: "gate@1", name: "gate", nodeId: "gate", status: "awaiting_input" }),
      makeStage({ id: "work@1", name: "work", nodeId: "work", status: "running" }),
    ]);
    const icons = renderer.root
      .findAllByType("a")
      .filter((a) => String(a.props.href ?? "").includes("/stages/"))
      .map((a) => a.findAll((n) => typeof n.props.className === "string" && n.props.className.includes("size-4"))[0]);
    expect(icons[0].props.className).toContain("text-amber");
    expect(icons[0].props.className).not.toContain("animate-spin");
    expect(icons[1].props.className).toContain("animate-spin");
  });
});

describe("StageSidebar groups", () => {
  test("a flat workflow renders no group headers", () => {
    const renderer = mountSidebar(
      [makeStage({ id: "plan@1", name: "plan", nodeId: "plan", status: "succeeded" })],
      { graphNodeIds: ["start", "plan", "exit"] },
    );
    expect(groupHeaders(renderer)).toHaveLength(0);
    expect(stageLinks(renderer)).toEqual(["plan"]);
  });

  test("auto-opens the group holding an active stage and keeps finished groups closed", () => {
    const renderer = mountSidebar(
      [
        grouped("spec.draft", 1, "succeeded", 0),
        grouped("spec.gate", 1, "succeeded", 1),
        grouped("implement.setup.setup", 1, "succeeded", 2),
        grouped("implement.checks.verify", 1, "failed", 3),
        grouped("implement.checks.fixup", 1, "running", 4),
      ],
      { graphNodeIds: GRAPH_NODES, runOutcome: "active" },
    );
    const headers = groupHeaders(renderer).map((h) => [text(h), h.props["aria-expanded"]]);
    expect(headers.map(([label, open]) => [String(label).split(/\d/)[0], open])).toEqual([
      ["spec", false],
      ["implement", true],
      ["checks", true],
    ]);
    // spec's stages are hidden; implement's are shown with trimmed labels.
    expect(stageLinks(renderer)).toEqual(["setup.setup", "verify", "fixup"]);
  });

  test("a group header toggles its stages", () => {
    const renderer = mountSidebar(
      [grouped("spec.draft", 1, "succeeded", 0), grouped("spec.gate", 1, "succeeded", 1), grouped("other", 1, "running", 2)],
      { graphNodeIds: GRAPH_NODES, runOutcome: "active" },
    );
    expect(stageLinks(renderer)).toEqual(["other"]);
    act(() => groupHeaders(renderer)[0].props.onClick());
    expect(stageLinks(renderer)).toEqual(["draft", "gate", "other"]);
    act(() => groupHeaders(renderer)[0].props.onClick());
    expect(stageLinks(renderer)).toEqual(["other"]);
  });

  test("a group awaiting input shows a static amber header icon and opens", () => {
    const renderer = mountSidebar(
      [grouped("spec.draft", 1, "succeeded", 0), grouped("spec.gate", 1, "awaiting_input", 1)],
      { graphNodeIds: GRAPH_NODES, runOutcome: "active" },
    );
    const [header] = groupHeaders(renderer);
    expect(header.props["aria-expanded"]).toBe(true);
    expect(header.props.title).toContain("Awaiting input");
    const icon = header.findAll(
      (n) => typeof n.props.className === "string" && n.props.className.includes("size-4"),
    )[0];
    expect(icon.props.className).toContain("text-amber");
    expect(icon.props.className).not.toContain("animate-spin");
  });

  test("falls back to stage node ids when the graph isn't known", () => {
    const renderer = mountSidebar(
      [grouped("spec.draft", 1, "succeeded", 0), grouped("spec.gate", 1, "running", 1)],
    );
    expect(groupHeaders(renderer).map((h) => h.props["aria-expanded"])).toEqual([true]);
    expect(stageLinks(renderer)).toEqual(["draft", "gate"]);
  });
});
