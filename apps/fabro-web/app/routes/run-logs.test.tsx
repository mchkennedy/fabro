import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";

import type { StepLogLine } from "../lib/petri-stream";
import { setupReactTestEnv, textContent } from "../lib/test-utils";
import { buildLogRows, filterLogRows, LogPanel, stageLogText } from "./run-logs";

const ALL_LEVELS = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"] as const;

const SERVER_LOG = [
  "2026-04-09T12:00:00.000000Z  INFO fabro_worker: worker started",
  "2026-04-09T12:00:02.000000Z  WARN fabro_worker: sandbox slow",
  "  continuation of the warning",
  "2026-04-09T12:00:05.000000Z  INFO fabro_worker: run finished",
  "",
].join("\n");

function step(seq: number, at: string, line: string, extra: Partial<StepLogLine> = {}): StepLogLine {
  return {
    seq,
    recordedAt: Date.parse(at),
    stageLabel: "build@1",
    stream: "stdout",
    line,
    ...extra,
  };
}

const STEP_LINES = [
  step(10, "2026-04-09T12:00:01Z", "Compiling fabro"),
  step(11, "2026-04-09T12:00:03Z", "error[E0308]: mismatched types", { stream: "stderr" }),
  step(12, "2026-04-09T12:00:06Z", "acp agent exited", { stageLabel: "implement@1", stream: "stderr" }),
];

function rowSummary(rows: ReturnType<typeof buildLogRows>): string[] {
  return rows.map((row) =>
    row.source === "worker"
      ? `W:${row.lines[0].text.split("fabro_worker: ")[1]}`
      : `S:${row.entry.line}`,
  );
}

describe("buildLogRows", () => {
  test("merges worker records and step lines in time order", () => {
    expect(rowSummary(buildLogRows(SERVER_LOG, STEP_LINES))).toEqual([
      "W:worker started",
      "S:Compiling fabro",
      "W:sandbox slow",
      "S:error[E0308]: mismatched types",
      "W:run finished",
      "S:acp agent exited",
    ]);
  });

  test("keeps a worker record's continuation lines with it and drops the trailing newline", () => {
    const rows = buildLogRows(SERVER_LOG, []);
    expect(rows).toHaveLength(3);
    const warn = rows[1];
    expect(warn.source === "worker" && warn.lines.map((line) => line.text)).toEqual([
      "2026-04-09T12:00:02.000000Z  WARN fabro_worker: sandbox slow",
      "  continuation of the warning",
    ]);
  });

  test("shows step lines alone when the worker wrote nothing", () => {
    expect(rowSummary(buildLogRows(null, STEP_LINES))).toEqual([
      "S:Compiling fabro",
      "S:error[E0308]: mismatched types",
      "S:acp agent exited",
    ]);
    expect(buildLogRows("", [])).toEqual([]);
  });

  test("gives each line of one bootstrap chunk its own row", () => {
    const lines = [0, 1].map((part) => ({
      seq: 9,
      recordedAt: 1_000,
      stageLabel: "bootstrap",
      stream: "stdout" as const,
      line: `line ${part}`,
      part,
    }));
    const keys = buildLogRows(null, lines).map((row) => row.key);
    expect(new Set(keys).size).toBe(2);
  });

  test("tags a step line with its timestamp, stream and stage", () => {
    expect(stageLogText(STEP_LINES[1])).toBe(
      "2026-04-09T12:00:03.000Z  stderr  build@1: error[E0308]: mismatched types",
    );
    expect(stageLogText(step(1, "2026-04-09T12:00:00Z", "x", { stageLabel: null }))).toContain("  run: x");
  });
});

describe("filterLogRows", () => {
  const rows = buildLogRows(SERVER_LOG, STEP_LINES);

  test("Stage & Container keeps only the step lines", () => {
    const kept = filterLogRows(rows, { source: "stage", levels: ALL_LEVELS, search: "" });
    expect(kept.every((row) => row.source === "stage")).toBe(true);
    expect(kept).toHaveLength(3);
  });

  test("Worker keeps only the worker records", () => {
    const kept = filterLogRows(rows, { source: "worker", levels: ALL_LEVELS, search: "" });
    expect(kept.every((row) => row.source === "worker")).toBe(true);
    expect(kept).toHaveLength(3);
  });

  test("the level filter narrows worker records and leaves step lines alone", () => {
    const kept = filterLogRows(rows, { source: "all", levels: ["WARN"], search: "" });
    expect(rowSummary(kept)).toEqual([
      "S:Compiling fabro",
      "W:sandbox slow",
      "S:error[E0308]: mismatched types",
      "S:acp agent exited",
    ]);
  });

  test("search matches step lines by text, stage and stream, and worker continuation lines", () => {
    expect(rowSummary(filterLogRows(rows, { source: "all", levels: ALL_LEVELS, search: "implement@1" }))).toEqual([
      "S:acp agent exited",
    ]);
    expect(filterLogRows(rows, { source: "all", levels: ALL_LEVELS, search: "STDERR" })).toHaveLength(2);
    expect(rowSummary(filterLogRows(rows, { source: "all", levels: ALL_LEVELS, search: "continuation" }))).toEqual([
      "W:sandbox slow",
    ]);
  });
});

describe("LogPanel", () => {
  let teardown: () => void;
  beforeEach(() => {
    teardown = setupReactTestEnv();
  });
  afterEach(() => teardown());

  function render(props: Parameters<typeof LogPanel>[0]) {
    let renderer!: TestRenderer.ReactTestRenderer;
    act(() => {
      renderer = TestRenderer.create(<LogPanel {...props} />);
    });
    return renderer;
  }

  /** A button of the segmented source filter, by its label. */
  function sourceButton(renderer: TestRenderer.ReactTestRenderer, label: string) {
    const group = renderer.root.find((node) => node.props["aria-label"] === "Log source");
    return group.find((node) => node.type === "button" && textContent(node).startsWith(label));
  }

  test("renders worker and stage output together with the source filter", () => {
    const renderer = render({ serverLog: SERVER_LOG, stepLines: STEP_LINES });
    const text = textContent(renderer.root.findByType("pre"));
    expect(text).toContain("worker started");
    expect(text).toContain("build@1: Compiling fabro");
    expect(text).toContain("stderr");
    expect(text.indexOf("worker started")).toBeLessThan(text.indexOf("Compiling fabro"));
    // The source buttons count what each source holds.
    expect(textContent(sourceButton(renderer, "Stage & Container"))).toBe("Stage & Container3");
    expect(textContent(sourceButton(renderer, "Worker"))).toBe("Worker4");
  });

  test("the segmented filter switches between sources", () => {
    const renderer = render({ serverLog: SERVER_LOG, stepLines: STEP_LINES });
    const pre = () => textContent(renderer.root.findByType("pre"));
    const button = (label: string) => sourceButton(renderer, label);

    expect(pre()).toContain("worker started");
    expect(pre()).toContain("Compiling fabro");

    act(() => button("Stage & Container").props.onClick());
    expect(pre()).not.toContain("worker started");
    expect(pre()).toContain("Compiling fabro");
    expect(pre()).toContain("acp agent exited");
    expect(button("Stage & Container").props["aria-pressed"]).toBe(true);

    act(() => button("Worker").props.onClick());
    expect(pre()).toContain("worker started");
    expect(pre()).not.toContain("Compiling fabro");

    act(() => button("All").props.onClick());
    expect(pre()).toContain("worker started");
    expect(pre()).toContain("Compiling fabro");
  });

  test("says when a source has recorded nothing yet", () => {
    const renderer = render({ serverLog: SERVER_LOG, stepLines: [] });
    act(() => sourceButton(renderer, "Stage & Container").props.onClick());
    expect(textContent(renderer.root.findByType("pre"))).toBe("No stage or container output recorded yet.");
  });

  test("shows stage output with a notice when the worker log failed to load", () => {
    const renderer = render({
      serverLog: null,
      stepLines: STEP_LINES,
      workerLogError: "503 Service Unavailable",
    });
    const alert = renderer.root.find((node) => node.props.role === "alert");
    expect(textContent(alert)).toBe("Worker log unavailable: 503 Service Unavailable");
    expect(textContent(renderer.root.findByType("pre"))).toContain("Compiling fabro");
  });
});
