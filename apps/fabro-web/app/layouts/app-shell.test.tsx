import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import type { AttentionItem } from "@qltysh/fabro-api-client";

import { makeAttentionItem } from "../lib/project-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let attention: AttentionItem[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

mock.module("../lib/queries", () => ({
  useAttention: () => ({ data: { data: attention }, isLoading: false, error: undefined }),
  useAuthMe: () => ({ data: undefined, isLoading: true, error: undefined }),
  useProjectAttention: () => ({ data: undefined, isLoading: false, error: undefined }),
}));
// Headless UI's popover needs a DOM; render its parts in place.
const passthrough =
  (tag: string) =>
  ({ children, as, anchor: _anchor, ...props }: any) =>
    createElement(as ?? tag, props, typeof children === "function" ? children({}) : children);
mock.module("@headlessui/react", () => ({
  CloseButton: passthrough("button"),
  Dialog: passthrough("div"),
  DialogPanel: passthrough("div"),
  DialogTitle: passthrough("h2"),
  Switch: passthrough("button"),
  Disclosure: passthrough("nav"),
  DisclosureButton: passthrough("button"),
  DisclosurePanel: passthrough("div"),
  Menu: passthrough("div"),
  MenuButton: passthrough("button"),
  MenuItem: passthrough("div"),
  MenuItems: passthrough("div"),
  Popover: passthrough("div"),
  PopoverButton: passthrough("button"),
  PopoverPanel: passthrough("div"),
}));

const { AttentionBadge, waitingOnInput } = await import("./app-shell");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/runs"]}>
        <AttentionBadge />
      </MemoryRouter>,
    );
  });
}

function badge() {
  return renderer.root.findAll(
    (node) => node.type === "button" && String(node.props["aria-label"] ?? "").includes("waiting"),
  )[0];
}

describe("AttentionBadge", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    attention = [];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("is hidden when nothing waits, and when only failures need a response", () => {
    render();
    expect(renderer.toJSON()).toBeNull();
    act(() => renderer.unmount());

    attention = [makeAttentionItem({ kind: "failed", run_id: "run-f", summary: "the checks failed" })];
    render();
    expect(renderer.toJSON()).toBeNull();
  });

  test("counts questions and approvals only, in amber, and links to each run", () => {
    attention = [
      makeAttentionItem({ kind: "question", run_id: "run-q", title: "Ship dark mode", workflow: "Deliver" }),
      makeAttentionItem({ kind: "failed", run_id: "run-f", title: "Broken build" }),
      makeAttentionItem({ kind: "approval", run_id: "run-a", title: "Refactor auth" }),
    ];
    render();

    expect(badge()!.props["aria-label"]).toBe("2 runs are waiting for input");
    expect(badge()!.props.className).toContain("text-amber");
    expect(textContent(badge()!)).toContain("2");

    const text = textContent(renderer.root);
    expect(text).toContain("Ship dark mode");
    expect(text).toContain("Deliver · Known enough to build?");
    expect(text).toContain("Refactor auth");
    expect(text).not.toContain("Broken build");
    const runLinks = renderer.root
      .findAll((node) => typeof node.props.to === "string" && node.props.to.startsWith("/runs/"))
      .map((node) => node.props.to);
    expect(new Set(runLinks)).toEqual(new Set(["/runs/run-q", "/runs/run-a"]));
  });

  test("labels releases as releases, and opens their pages", () => {
    attention = [
      makeAttentionItem({ kind: "question", run_id: "run-rel", release_id: "rel-1", title: "Release v1.5.0" }),
      makeAttentionItem({ kind: "release_due", run_id: null, release_id: "rel-2", title: "Release v1.6.0" }),
      makeAttentionItem({ kind: "release_approved", run_id: null, release_id: "rel-3", title: "Release v1.4.2" }),
      makeAttentionItem({ kind: "question", run_id: "run-back", release_id: "rel-4", rollback: true, title: "Roll back v1.4.0" }),
      makeAttentionItem({ kind: "question", run_id: "run-q", title: "Ship dark mode" }),
    ];
    render();
    expect(badge()!.props["aria-label"]).toBe("5 runs and releases are waiting for a person");
    const rows = renderer.root.findAllByType("li").map((row) => textContent(row));
    expect(rows.map((row) => /(Release due|Release|Rollback|Merge|Question)(?=brief)/.exec(row)?.[1])).toEqual([
      "Release",
      "Release due",
      "Merge",
      "Rollback",
      "Question",
    ]);
    const links = renderer.root.findAllByType("a").map((link) => link.props.href);
    expect(links).toEqual([
      "/projects/web-app/releases/rel-1",
      "/projects/web-app/releases/rel-2",
      "/projects/web-app/releases/rel-3",
      "/projects/web-app/releases/rel-4",
      "/runs/run-q",
      "/projects",
    ]);
    act(() => renderer.unmount());

    attention = [attention[1]];
    render();
    expect(badge()!.props["aria-label"]).toBe("1 release is waiting for a person");
  });

  test("speaks of one run in the singular", () => {
    attention = [makeAttentionItem({ kind: "question" })];
    render();
    expect(badge()!.props["aria-label"]).toBe("1 run is waiting for input");
  });
});

describe("waitingOnInput", () => {
  test("keeps what a person can unblock", () => {
    const items = [
      makeAttentionItem({ kind: "failed" }),
      makeAttentionItem({ kind: "question" }),
      makeAttentionItem({ kind: "approval" }),
    ];
    expect(waitingOnInput(items).map((item) => item.kind)).toEqual(["question", "approval"]);
  });
});
