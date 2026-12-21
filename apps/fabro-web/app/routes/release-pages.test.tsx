/**
 * The two release pages over a stubbed API: the real queries, writes, gate and
 * router, so that a cut, an answer or a change of the plan is followed from the
 * button to the page it leads to.
 */
import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import { SWRConfig } from "swr";
import {
  QuestionType,
  type ApiQuestion,
  type PaginatedReleaseList,
  type PlannedItem,
  type PlanningCapabilities,
  type Release,
  type ReleaseTrack,
  type UnreleasedChanges,
} from "@qltysh/fabro-api-client";

import { buttonsByText, settle, treeText } from "../components/interview-answer-test-utils";
import { makeCatalog, makeProject } from "../lib/project-fixtures";
import {
  ALL_CAPABILITIES,
  makeItem,
  makeItemRun,
  makePlan,
  makeRelease,
  makeReleaseRun,
  makeSchedule,
  makeTrack,
  makeUnreleased,
  READ_ONLY_CAPABILITIES,
  releaseList,
  TEST_CHANGES,
} from "../lib/release-fixtures";
import { setupReactTestEnv } from "../lib/test-utils";

// Headless UI needs a DOM; render the panel's contents in place.
mock.module("@headlessui/react", () => ({
  Dialog: ({ open, children }: any) => (open === false ? null : createElement("div", null, children)),
  DialogPanel: ({ children }: any) => createElement("div", { "data-dialog": true }, children),
  DialogTitle: ({ children }: any) => createElement("h2", null, children),
  Menu: ({ children }: any) => createElement("div", null, children),
  MenuButton: ({ children, ...props }: any) =>
    createElement("button", { type: "button", "aria-label": props["aria-label"] }, children),
  MenuItems: ({ children }: any) => createElement("div", null, children),
  MenuItem: ({ children }: any) => children,
  Switch: () => null,
}));

const { generatedAxios } = await import("../lib/api-client");
const { default: ProjectReleases } = await import("./project-releases");
const { default: ProjectRelease } = await import("./project-release");
mock.restore();

const GATE_TEXT =
  "<!-- changelog:start -->\n## New\n\n- Webhooks are retried\n<!-- changelog:end -->\n\n## Risk brief\n\n- Touches billing";

const GATE: ApiQuestion = {
  id: "gate#1",
  text: "Publish v1.5.0?",
  stage: "gate@1",
  question_type: QuestionType.MULTIPLE_CHOICE,
  options: [
    { key: "A", label: "[A] Approve" },
    { key: "X", label: "[X] Reject" },
  ],
  allow_freeform: true,
  timeout_seconds: null,
  context_display: GATE_TEXT,
};

interface Sent {
  method: string;
  path: string;
  query: string;
  body: any;
  ifMatch: string | undefined;
}

/** What the server has, and what it was asked to do. */
let list: PaginatedReleaseList;
let releases: Map<string, Release>;
let unreleased: UnreleasedChanges;
let questions: ApiQuestion[];
let tracks: ReleaseTrack[];
let items: PlannedItem[];
let capabilities: PlanningCapabilities;
let refusals: { match: string; status: number; code: string | null; detail: string }[];
let sent: Sent[];
let tree: TestRenderer.ReactTestRenderer;
let teardown: () => void;
const originalAdapter = generatedAxios.defaults.adapter;

function serve(...served: Release[]) {
  list = releaseList(served);
  releases = new Map(served.map((release) => [release.id, release]));
}

function refuse(match: string, status: number, code: string | null, detail: string) {
  refusals.push({ match, status, code, detail });
}

function answer({ method, path, body }: Sent): [number, unknown] {
  const refusal = refusals.find(({ match }) => match === `${method} ${path}`);
  if (refusal) {
    const { status, code, detail } = refusal;
    return [status, { errors: [{ status: String(status), detail, ...(code ? { code } : {}) }] }];
  }
  if (path === "/projects/web-app") return [200, makeProject()];
  if (path === "/projects/web-app/workflows") return [200, makeCatalog()];
  if (path === "/projects/web-app/unreleased") return [200, unreleased];
  if (path === "/projects/web-app/release-tracks") return [200, { data: tracks }];
  if (path === "/projects/web-app/runs" && method === "post") return [201, { id: "run-9" }];
  if (path === "/projects/web-app/planned-items") {
    if (method === "get") {
      return [200, { provider: "fabro", capabilities, data: items, delivery_error: null }];
    }
    items = [...items, makeItem({ ...body, key: "item-new" })];
    return [201, items.at(-1)];
  }
  const [, key, runs] = /^\/projects\/web-app\/planned-items\/([^/]+)(\/runs)?/.exec(path) ?? [];
  if (key) {
    const item = items.find((candidate) => candidate.key === key);
    if (!item) return [404, { errors: [{ status: "404", detail: "gone" }] }];
    if (method === "delete" && !runs) {
      items = items.filter((candidate) => candidate !== item);
      return [204, undefined];
    }
    const changed = runs ? item : { ...item, ...body };
    items = items.map((candidate) => (candidate === item ? changed : candidate));
    return [200, changed];
  }
  if (path.includes("/carry-over/")) {
    const release = [...releases.values()][0];
    const { reconciliation, ...plan } = release.plan!;
    const to = body?.release_id ?? null;
    const moved: Release = {
      ...release,
      plan: {
        ...plan,
        reconciliation: {
          ...reconciliation!,
          missing: reconciliation!.missing.map((entry) => ({
            ...entry,
            carry_over: {
              release_id: to,
              version: releases.get(to)?.version ?? null,
              chosen: method === "put",
              moved_at: null,
            },
          })),
        },
      },
    };
    releases.set(moved.id, moved);
    return [200, moved];
  }
  if (path === "/projects/web-app/releases") {
    if (method === "get") return [200, list];
    const planned = makeRelease({ ...body, id: "rel-new", tag: `v${body.version}` });
    releases.set(planned.id, planned);
    return [201, planned];
  }
  if (path.endsWith("/questions")) return [200, { data: questions, meta: { has_more: false } }];
  if (path.includes("/questions/")) {
    questions = [];
    return [204, undefined];
  }
  if (path.endsWith("/files")) {
    const meta = { truncated: false, files_omitted_by_budget: 0, total_changed: 0 };
    return [200, { data: [], meta }];
  }
  const [, id, action] = /^\/projects\/web-app\/releases\/([^/]+)(\/cut)?$/.exec(path) ?? [];
  const release = releases.get(decodeURIComponent(id ?? ""));
  if (!release) return [404, { errors: [{ status: "404", detail: "not found" }] }];
  if (method === "delete") {
    releases.delete(release.id);
    return [204, undefined];
  }
  if (action) {
    const cut: Release = {
      ...release,
      status: "in_progress",
      run: makeReleaseRun({ stage: { id: "verify", label: "Verify" } }),
      head_sha: TEST_CHANGES[0].commit,
      changes: unreleased.changes,
    };
    releases.set(cut.id, cut);
    return [200, cut];
  }
  if (method === "put") {
    const { cancelled, ...rest } = body;
    const saved: Release = {
      ...release,
      ...rest,
      status: cancelled ? "cancelled" : "planned",
      cancelled_at: cancelled ? "2026-12-02T10:00:00Z" : null,
    };
    releases.set(saved.id, saved);
    return [200, saved];
  }
  return [200, release];
}

function Shell() {
  return (
    <Routes>
      <Route path="/projects/:id/releases" element={<ProjectReleases />} />
      <Route path="/projects/:id/releases/:release" element={<ProjectRelease />} />
      <Route path="/runs/:id" element={<output>run page</output>} />
    </Routes>
  );
}

async function open(path: string): Promise<string> {
  act(() => {
    tree = TestRenderer.create(
      <MemoryRouter initialEntries={[path]}>
        <SWRConfig value={{ provider: () => new Map(), dedupingInterval: 0, shouldRetryOnError: false }}>
          <Shell />
        </SWRConfig>
      </MemoryRouter>,
      { createNodeMock: () => null },
    );
  });
  await settle();
  await settle();
  return pageText();
}

/** The page's text, with the Markdown that is set as HTML. */
function pageText(): string {
  const html = tree.root
    .findAll((node) => typeof node.type === "string" && node.props.dangerouslySetInnerHTML)
    .map((node) => node.props.dangerouslySetInnerHTML.__html as string);
  return [treeText(tree), ...html].join("\n");
}

/** Open the page of the first release. The others are there to move items to. */
const openRelease = (release: Release, ...others: Release[]) => {
  serve(release, ...others);
  return open(`/projects/web-app/releases/${encodeURIComponent(release.id)}`);
};

function linksTo(to: string): number {
  return tree.root.findAll((node) => node.type === "a" && node.props.href === to).length;
}

async function click(label: string, within: "page" | "dialog" = "page") {
  const labelled = tree.root
    .findAll((node) => node.type === "button")
    .filter((node) => treeText({ root: node } as never).trim() === label);
  const button = within === "dialog" ? labelled.at(-1) : labelled[0];
  if (!button) throw new Error(`no button ${label}; there are ${Object.keys(buttonsByText(tree))}`);
  expect(button.props.disabled ?? false).toBe(false);
  await act(async () => {
    await button.props.onClick?.({ preventDefault() {} });
  });
  await settle();
}

async function submitForm() {
  await act(async () => {
    await tree.root.findByType("form").props.onSubmit({ preventDefault() {} });
  });
  await settle();
  await settle();
}

function type(id: string, value: string) {
  const input = tree.root.find((node) => node.type === "input" && node.props.id === id);
  act(() => input.props.onChange({ target: { value } }));
}

function choose(id: string, value: string) {
  const select = tree.root.find((node) => node.type === "select" && node.props.id === id);
  act(() => select.props.onChange({ target: { value } }));
}

function optionsOf(id: string): string[] {
  return tree.root
    .find((node) => node.type === "select" && node.props.id === id)
    .findAllByType("option")
    .map((node) => treeText({ root: node } as never).trim());
}

const writes = () => sent.filter(({ method }) => method !== "get");

beforeEach(() => {
  teardown = setupReactTestEnv();
  serve();
  unreleased = makeUnreleased();
  questions = [];
  tracks = [makeTrack()];
  items = [];
  capabilities = ALL_CAPABILITIES;
  refusals = [];
  sent = [];
  generatedAxios.defaults.adapter = async (config) => {
    const url = new URL(config.url ?? "", "http://fabro.test");
    const request: Sent = {
      method: config.method ?? "get",
      path: url.pathname.replace(/^\/api\/v1/, ""),
      query: url.search,
      body: typeof config.data === "string" ? JSON.parse(config.data) : undefined,
      ifMatch: config.headers?.["If-Match"] as string | undefined,
    };
    sent.push(request);
    const [status, data] = answer(request);
    const response = { data, status, statusText: String(status), headers: {}, config };
    if (status >= 400) {
      throw Object.assign(new Error(`Request failed with status ${status}`), {
        isAxiosError: true,
        config,
        response,
      });
    }
    return response;
  };
});

afterEach(() => {
  act(() => tree?.unmount());
  generatedAxios.defaults.adapter = originalAdapter;
  teardown();
});

describe("Releases of a project", () => {
  test("shows what is unreleased, with what did not come from a run", async () => {
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("2 changes, 1 from Fabro runs");
    expect(text).toContain("On main since v1.4.0. Suggested version 1.6.0.");
    expect(text).toContain("Retry failed webhooks");
    expect(text).toContain("Bump the base image");
    expect(text).toContain("No run");
    expect(linksTo("https://github.com/acme/web-app/pull/412")).toBe(1);
    expect(linksTo("/runs/run-1")).toBe(1);
  });

  test("a project without releases says how to make the first", async () => {
    unreleased = makeUnreleased({ base_tag: null, base_commit: null });
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("Nothing released yet");
    expect(text).toContain("since there is no earlier release");
    expect(text).toContain("No release is planned.");
    expect(text).not.toContain("History");
  });

  test("open releases, history, releases made elsewhere and other tags", async () => {
    serve(
      makeRelease({ version: "1.5.0", status: "waiting_for_approval", run: makeReleaseRun() }),
      makeRelease({ version: "1.7.0", name: "Spring", target_date: "2099-03-07" }),
      makeRelease({
        id: "v1.4.0",
        version: "1.4.0",
        status: "published",
        recorded: false,
        revision: null,
        publication: {
          commit: "9".repeat(40),
          url: "https://github.com/acme/web-app/releases/tag/v1.4.0",
          notes: "Notes",
          published_at: "2026-11-20T10:00:00Z",
        },
      }),
      makeRelease({ version: "1.3.0", status: "cancelled", cancelled_at: "2026-10-02T10:00:00Z" }),
    );
    list.untracked_tags = { data: [{ name: "nightly", commit: "f".repeat(40) }], total: 1 };
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("Waiting for approval");
    expect(text).toContain("Spring");
    expect(text).toContain("Mar 7, 2099");
    expect(text).toContain("Made outside Fabro");
    expect(text).toContain("Nov 20, 2026");
    expect(text).toContain("Cancelled");
    expect(text).toContain("1 other tag is not listed as a release");
    expect(text).toContain("nightly");
    expect(linksTo("/projects/web-app/releases/v1.4.0")).toBe(1);
  });

  test("nothing new means nothing to cut", async () => {
    unreleased = makeUnreleased({ changes: { data: [], truncated: false } });
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("0 changes");
    expect(buttonsByText(tree)["Cut release"].props.disabled).toBe(true);
  });

  test("Refresh makes the server read GitHub again", async () => {
    await open("/projects/web-app/releases");
    await click("Refresh");
    expect(sent.some(({ path, query }) => path.endsWith("/unreleased") && query.includes("refresh=true"))).toBe(true);
  });

  test("a failure to read GitHub leaves the list usable", async () => {
    serve(makeRelease());
    refuse("get /projects/web-app/unreleased", 502, "github_error", "GitHub answered 500");
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("Try again in a moment. (GitHub answered 500.)");
    expect(text).toContain("v1.5.0");
  });

  test("cutting plans the release, cuts it and opens its page", async () => {
    await open("/projects/web-app/releases");
    await click("Cut release");
    await submitForm();
    expect(writes().map(({ method, path }) => `${method} ${path}`)).toEqual([
      "post /projects/web-app/releases",
      "post /projects/web-app/releases/rel-new/cut",
    ]);
    expect(writes()[0].body).toEqual({ version: "1.6.0" });
    const text = pageText();
    expect(text).toContain("v1.6.0");
    expect(text).toContain("Now at Verify.");
    expect(linksTo("/runs/run-rel")).toBeGreaterThan(0);
  });

  test("a version that is taken is refused with a way on", async () => {
    refuse("post /projects/web-app/releases", 409, "release_exists", "release 1.6.0 exists");
    await open("/projects/web-app/releases");
    await click("Cut release");
    await submitForm();
    expect(pageText()).toContain("choose another version");

    refusals = [];
    type("cut-version", "1.6.1");
    await submitForm();
    expect(pageText()).toContain("v1.6.1");
    expect(pageText()).toContain("Now at Verify.");
  });

  test("a refused cut keeps the planned release, and trying again cuts that one", async () => {
    refuse(
      "post /projects/web-app/releases/rel-new/cut",
      404,
      "workflow_not_found",
      "acme/web-app has no workflow release. Run `fabro repo init --pack sdlc`.",
    );
    await open("/projects/web-app/releases");
    await click("Cut release");
    await submitForm();
    expect(pageText()).toContain("fabro repo init --pack sdlc");
    expect(pageText()).toContain("v1.6.0 is planned, but it was not cut");
    expect(linksTo("/projects/web-app/settings")).toBeGreaterThan(1);

    refusals = [];
    await submitForm();
    expect(writes().filter(({ path }) => path === "/projects/web-app/releases")).toHaveLength(1);
    expect(pageText()).toContain("Now at Verify.");
  });

  test("a planned release can be the one that is cut", async () => {
    serve(makeRelease({ version: "1.7.0" }));
    await open("/projects/web-app/releases");
    await click("Cut release");
    await submitForm();
    expect(writes().map(({ path }) => path)).toEqual(["/projects/web-app/releases/rel-1.7.0/cut"]);
  });

  test("planning sends the version, the name and the date", async () => {
    await open("/projects/web-app/releases");
    await click("Plan a release");
    type("release-version", "2.0.0");
    type("release-name", "Spring");
    type("release-target-date", "2027-03-07");
    await submitForm();
    expect(writes()[0].body).toEqual({ version: "2.0.0", name: "Spring", target_date: "2027-03-07" });
  });
});

describe("What is planned", () => {
  const next = makeRelease({ version: "1.6.0", name: "Search" });

  test("the unscheduled items, and how far each release has got", async () => {
    serve(next);
    items = [
      makeItem({ key: "loose", title: "Dark mode", slug: "dark-mode" }),
      makeItem({ key: "in", title: "Search box", release_id: next.id, state: "merged" }),
    ];
    const text = await open("/projects/web-app/releases");
    expect(text).toContain("Unscheduled");
    expect(text).toContain("Dark mode");
    expect(text).toContain("dark-mode");
    expect(text).not.toContain("Search box");
    expect(text).toContain("1 planned item, 1 merged");
  });

  test("an unscheduled item moves into a planned release", async () => {
    serve(next, makeRelease({ version: "1.4.0", status: "published" }));
    items = [makeItem({ key: "loose", title: "Dark mode" })];
    await open("/projects/web-app/releases");
    await click("Plan into a release…");
    expect(optionsOf("move-release")).toEqual(["v1.6.0 Search"]);
    await submitForm();
    expect(writes()).toMatchObject([
      { method: "patch", path: "/projects/web-app/planned-items/loose", body: { release_id: next.id } },
    ]);
    expect(pageText()).toContain("Work that is meant for a release");
  });

  test("every state says so, with the item's runs and pull requests", async () => {
    const planned = [
      makeItem({ key: "a", title: "A" }),
      makeItem({ key: "b", title: "B", state: "shaping" }),
      makeItem({
        key: "c",
        title: "C",
        state: "building",
        runs: [makeItemRun({ id: "run-c", title: "Build C", status: { kind: "running" }, link: "matched" })],
      }),
      makeItem({
        key: "d",
        title: "D",
        state: "in_review",
        runs: [
          makeItemRun({
            id: "run-d",
            title: "Build D",
            link: "attached",
            pull_request: { number: 77, url: "https://github.com/acme/web-app/pull/77", state: "open" },
          }),
        ],
      }),
      makeItem({ key: "e", title: "E", state: "merged" }),
      makeItem({
        key: "f",
        title: "F",
        state: "released",
        shipped_in: [{ track_id: "beta", version: "1.6.0-beta.1", tag: "v1.6.0-beta.1" }],
      }),
    ].map((item, position) => ({ ...item, position, release_id: next.id }));
    const text = await openRelease({ ...next, plan: makePlan({ items: planned }) });
    for (const state of ["Planned", "Shaping", "Building", "In review", "Merged", "Released"]) {
      expect(text).toContain(state);
    }
    expect(linksTo("/runs/run-c")).toBe(1);
    expect(linksTo("https://github.com/acme/web-app/pull/77")).toBe(1);
    expect(text).toContain("matched by its slug");
    expect(text).toContain("attached by hand");
    expect(text).toContain("in v1.6.0-beta.1");
  });

  test("items are added, reordered, unscheduled and deleted", async () => {
    items = ["first", "second"].map((key, position) =>
      makeItem({ key, title: key, position, release_id: next.id }),
    );
    await openRelease({ ...next, plan: makePlan({ items }) });
    // One way for each: the first goes down, the second goes up.
    expect(tree.root.findAll((node) => node.type === "button" && treeText({ root: node } as never) === "Move up")).toHaveLength(1);
    await click("Move down");
    await click("Unschedule");
    await click("Delete…");
    await click("Delete item");
    await click("Add an item");
    type("item-title", "Dark mode");
    type("item-issue", "371");
    await click("Suggest from title");
    await submitForm();
    expect(writes().map(({ method, path, body }) => [method, path.split("/").at(-1), body])).toEqual([
      ["patch", "first", { position: 1 }],
      ["patch", "first", { release_id: null }],
      ["delete", "first", undefined],
      ["post", "planned-items", { title: "Dark mode", slug: "dark-mode", issue_number: 371, release_id: next.id }],
    ]);
  });

  test("editing sends only what was changed", async () => {
    items = [makeItem({ title: "Retries", slug: "retries", url: "https://github.com/acme/web-app/issues/9" })];
    await open("/projects/web-app/releases");
    await click("Edit…");
    type("item-title", "Webhook retries");
    await submitForm();
    expect(writes()[0].body).toEqual({ title: "Webhook retries" });
  });

  test("a run is attached by its id and taken off again", async () => {
    items = [makeItem({ runs: [makeItemRun()] })];
    await open("/projects/web-app/releases");
    await click("Attach a run…");
    choose("attach-run", "by-id");
    type("attach-run-id", " run-77 ");
    await submitForm();
    const detach = tree.root.find(
      (node) => node.type === "button" && node.props.title === "Take this run off the item",
    );
    await act(async () => detach.props.onClick());
    expect(writes().map(({ method, path, body }) => [method, path, body])).toEqual([
      ["post", "/projects/web-app/planned-items/item-1/runs", { run_id: "run-77" }],
      ["delete", "/projects/web-app/planned-items/item-1/runs/run-1", undefined],
    ]);
  });

  test("a workflow is started from an item", async () => {
    items = [makeItem({ title: "Webhook retries", slug: "webhook-retries" })];
    await open("/projects/web-app/releases");
    await click("Start");
    await submitForm();
    expect(writes()[0].path).toBe("/projects/web-app/runs");
    expect(writes()[0].body.planned_item).toEqual({ provider: "fabro", key: "item-1" });
    expect(pageText()).toContain("run page");
  });

  test("a provider that is only read leaves only what is Fabro's own", async () => {
    capabilities = READ_ONLY_CAPABILITIES;
    items = [
      makeItem({ key: "a", provider: "linear", title: "A" }),
      makeItem({ key: "b", provider: "linear", title: "B", position: 1 }),
    ];
    await open("/projects/web-app/releases");
    const buttons = buttonsByText(tree);
    for (const action of ["Edit…", "Move up", "Move down", "Plan into a release…", "Unschedule", "Delete…", "Add an item"]) {
      expect(buttons[action]).toBeUndefined();
    }
    expect(buttons["Start"]).toBeDefined();
    expect(buttons["Attach a run…"]).toBeDefined();
  });

  test("a plan that can't be read does not stop a cut", async () => {
    const plan = makePlan({ provider: "Linear", unavailable: "Linear answered 503" });
    const text = await openRelease({ ...next, plan });
    expect(text).toContain("can't be read from Linear right now: Linear answered 503.");
    expect(text).toContain("Would be released now");
    await click("Cut release");
    await submitForm();
    expect(writes().map(({ path }) => path)).toEqual([`/projects/web-app/releases/${next.id}/cut`]);
    expect(pageText()).toContain("In progress");
  });
});

describe("Planned and actual", () => {
  const cut = makeRelease({
    status: "waiting_for_approval",
    head_sha: TEST_CHANGES[0].commit,
    changes: { data: TEST_CHANGES, truncated: false },
  });
  const next = makeRelease({ version: "1.6.0" });
  const reconciled = (carry: Partial<{ version: string; release_id: string; moved_at: string; chosen: boolean }> = {}) =>
    makePlan({
      reconciliation: {
        included: [
          {
            item: makeItem({ key: "in", title: "Webhook retries", state: "merged", release_id: cut.id }),
            commits: [TEST_CHANGES[0].commit],
            earlier_release: null,
            carry_over: null,
          },
        ],
        missing: [
          {
            item: makeItem({ key: "late", title: "Dark mode", state: "in_review", release_id: cut.id }),
            commits: [],
            earlier_release: null,
            carry_over: {
              release_id: next.id,
              version: next.version,
              chosen: false,
              moved_at: null,
              ...carry,
            },
          },
        ],
        unplanned: [TEST_CHANGES[1].commit],
      },
    });

  test("three groups above the gate", async () => {
    questions = [GATE];
    const text = await openRelease(
      { ...cut, run: makeReleaseRun({ question: { id: GATE.id, text: GATE.text } }), plan: reconciled() },
      next,
    );
    const order = [
      "Planned and included (1)",
      "Webhook retries",
      "Planned and missing (1)",
      "Dark mode",
      "Unplanned (1)",
      "Bump the base image",
      "Draft release notes",
    ].map((part) => text.indexOf(part));
    expect(order).not.toContain(-1);
    expect(order).toEqual([...order].sort((a, b) => a - b));
    expect(text).toContain("1 change in this release.");
  });

  test("where a missing item goes can be changed and left to Fabro again", async () => {
    await openRelease({ ...cut, plan: reconciled() }, next);
    expect(optionsOf("carry-over-late")).toEqual(["Next planned release (1.6.0)", "v1.6.0", "Unscheduled"]);
    choose("carry-over-late", "unscheduled");
    await settle();
    const selected = () =>
      tree.root.find((node) => node.type === "select" && node.props.id === "carry-over-late").props.value;
    expect(selected()).toBe("unscheduled");
    choose("carry-over-late", next.id);
    await settle();
    expect(selected()).toBe(next.id);
    choose("carry-over-late", "default");
    await settle();
    expect(selected()).toBe("default");
    const path = `/projects/web-app/releases/${cut.id}/carry-over/late`;
    expect(writes().map((write) => [write.method, write.path, write.body])).toEqual([
      ["put", path, { release_id: null }],
      ["put", path, { release_id: next.id }],
      ["delete", path, undefined],
    ]);
  });

  test("a published release says where the item went, and changes nothing", async () => {
    const text = await openRelease(
      { ...cut, status: "published", plan: reconciled({ moved_at: "2026-12-04T10:00:00Z" }) },
      next,
    );
    expect(text).toContain("Moved to 1.6.0 on Dec 4, 2026.");
    expect(tree.root.findAll((node) => node.type === "select")).toHaveLength(0);
    expect(buttonsByText(tree)["Start"]).toBeUndefined();
  });

  test("nothing planned needs no groups", async () => {
    const plan = makePlan({
      reconciliation: { included: [], missing: [], unplanned: TEST_CHANGES.map(({ commit }) => commit) },
    });
    const text = await openRelease({ ...cut, plan });
    expect(text).toContain("every change in it is unplanned");
    expect(text).not.toContain("Planned and missing");
  });
});

describe("Tracks", () => {
  const beta = makeTrack({ id: "beta", name: "Beta", suffix: "beta", is_default: false });

  test("one track is never named", async () => {
    expect(await open("/projects/web-app/releases")).not.toContain("Production");
    expect(sent.some(({ query }) => query.includes("track="))).toBe(false);
  });

  test("the switcher shows one track's releases, and plans on it", async () => {
    tracks = [makeTrack(), beta];
    await open("/projects/web-app/releases?track=beta");
    expect(linksTo("/projects/web-app/releases")).toBeGreaterThan(0);
    expect(linksTo("/projects/web-app/releases?track=beta")).toBe(1);
    for (const read of ["/unreleased", "/releases"]) {
      expect(sent.some(({ path, query }) => path.endsWith(read) && query.includes("track=beta"))).toBe(true);
    }
    await click("Plan a release");
    type("release-version", "1.6.0-beta.1");
    await submitForm();
    expect(writes()[0].body).toMatchObject({ version: "1.6.0-beta.1", track: "beta" });
  });
});

describe("Dates", () => {
  const due = (schedule: Parameters<typeof makeSchedule>[0]) =>
    makeRelease({ target_date: "2026-12-17", schedule: makeSchedule(schedule) });

  test("says when it is cut and by whom", async () => {
    let text = await openRelease(due({}));
    expect(text).toContain("Fabro cuts it then by itself");
    act(() => tree.unmount());
    text = await openRelease(due({ automatic: false }));
    expect(text).toContain("Fabro then asks for someone to cut it.");
    act(() => tree.unmount());
    text = await openRelease(due({ due: true, automatic: false }));
    expect(text).toContain("Dec 17, 2026 · due");
    expect(text).toContain("choose “Cut release” when it is time");
  });

  test("a refused automatic cut says why and when it is tried again", async () => {
    const release = due({
      due: true,
      refusal: {
        code: "release_track_busy",
        detail: "v1.4.1 is waiting for approval on this track",
        at: "2026-12-17T09:00:10Z",
        retry_at: "2026-12-17T10:00:10Z",
      },
    });
    const text = await openRelease(release);
    expect(text).toContain("Fabro could not cut this release: v1.4.1 is waiting for approval on this track.");
    expect(text).toMatch(/Fabro tries again Dec 17.*10:00/);
    expect(buttonsByText(tree)["Cut release"]).toBeDefined();
    act(() => tree.unmount());
    serve(release);
    expect(await open("/projects/web-app/releases")).toContain("Not cut: v1.4.1 is waiting for approval");
  });
});

describe("A first release after old tags", () => {
  test("can follow one of them", async () => {
    unreleased = makeUnreleased({ base_tag: null, base_commit: null });
    list.untracked_tags = { data: [{ name: "release-41", commit: "f".repeat(40) }], total: 1 };
    await open("/projects/web-app/releases");
    await click("Cut release");
    choose("cut-base", "release-41");
    await submitForm();
    expect(writes()[1]).toMatchObject({
      path: "/projects/web-app/releases/rel-new/cut",
      body: { base_tag: "release-41" },
    });
  });

  test("is not asked for when there is a release to follow", async () => {
    list.untracked_tags = { data: [{ name: "release-41", commit: "f".repeat(40) }], total: 1 };
    await open("/projects/web-app/releases");
    await click("Cut release");
    expect(tree.root.findAll((node) => node.props.id === "cut-base")).toHaveLength(0);
  });
});

describe("A release", () => {
  test("planned: what it would release, and cutting it", async () => {
    const text = await openRelease(makeRelease({ target_date: "2026-01-05" }));
    expect(text).toContain("Not cut yet");
    expect(text).toContain("Jan 5, 2026 · overdue");
    expect(text).toContain("Would be released now");
    await click("Cut release");
    await submitForm();
    expect(writes().map(({ path }) => path)).toEqual(["/projects/web-app/releases/rel-1.5.0/cut"]);
    expect(pageText()).toContain("In progress");
  });

  test("a cut refused because the tag exists says so", async () => {
    refuse("post /projects/web-app/releases/rel-1.5.0/cut", 409, "tag_exists", "tag v1.5.0 exists");
    await openRelease(makeRelease());
    await click("Cut release");
    await submitForm();
    expect(pageText()).toContain("Tag v1.5.0 is already on GitHub");
  });

  test("in progress: the stage and the run, and nothing to answer", async () => {
    const text = await openRelease(
      makeRelease({
        status: "in_progress",
        run: makeReleaseRun({ stage: { id: "verify", label: "Verify" } }),
        head_sha: TEST_CHANGES[0].commit,
        base_tag: "v1.4.0",
        changes: { data: TEST_CHANGES, truncated: false },
      }),
    );
    expect(text).toContain("Now at Verify.");
    expect(text).toContain("Retry failed webhooks");
    expect(linksTo("/runs/run-rel")).toBe(2);
    expect(linksTo(`https://github.com/acme/web-app/compare/v1.4.0...${TEST_CHANGES[0].commit}`)).toBe(1);
    expect(buttonsByText(tree)["Cut release"]).toBeUndefined();
    expect(buttonsByText(tree)["Delete"]).toBeUndefined();
    expect(sent.some(({ path }) => path.includes("/questions"))).toBe(false);
  });

  test("waiting: the draft and the brief are read here and the gate is answered here", async () => {
    questions = [GATE];
    const text = await openRelease(
      makeRelease({
        status: "waiting_for_approval",
        run: makeReleaseRun({ question: { id: GATE.id, text: GATE.text } }),
        head_sha: TEST_CHANGES[0].commit,
        changes: { data: TEST_CHANGES, truncated: false },
      }),
    );
    expect(text).toContain("Draft release notes");
    expect(text).toContain("<li>Webhooks are retried</li>");
    expect(text).toContain("For the approver, not published");
    expect(text).toContain("<li>Touches billing</li>");
    expect(text).toContain("Publish v1.5.0?");

    await click("Approve");
    expect(writes()).toHaveLength(1);
    expect(writes()[0].path).toStartWith("/runs/run-rel/questions/");
    expect(writes()[0].body).toMatchObject({ kind: "selected", option_key: "A" });
    expect(pageText()).toContain("The answer was sent");
    expect(buttonsByText(tree)["Approve"]).toBeUndefined();
  });

  test("approved: which pull request publishes it, and what is in its way", async () => {
    const pull = {
      number: 9,
      url: "https://github.com/acme/app/pull/9",
      state: "open" as const,
      problem: null,
    };
    for (const [pull_request, says] of [
      [pull, "Merge pull request #9 to publish this release."],
      [pull, "Use a merge commit or a fast-forward."],
      [{ ...pull, state: "merged" as const }, "is being published."],
      [{ ...pull, problem: "Pull request #9 merges into next." }, "merges into next"],
    ] as const) {
      const text = await openRelease(makeRelease({ status: "approved", pull_request }));
      expect(text).toContain("Approved");
      expect(text).toContain(says);
      expect(text).toContain("Cancel release");
      expect(text).not.toContain("Cut");
    }
  });

  test("failed: why, and cutting it again", async () => {
    const text = await openRelease(
      makeRelease({
        status: "failed",
        run: makeReleaseRun({ failure: "The checks failed on main" }),
      }),
    );
    expect(text).toContain("The checks failed on main");
    expect(text).toContain("cutting again is all it needs");
    await click("Cut again");
    await submitForm();
    expect(writes().map(({ path }) => path)).toEqual(["/projects/web-app/releases/rel-1.5.0/cut"]);
  });

  test("published: the notes and the GitHub Release", async () => {
    const url = "https://github.com/acme/web-app/releases/tag/v1.5.0";
    const text = await openRelease(
      makeRelease({
        status: "published",
        publication: { commit: "9".repeat(40), url, notes: "## Fixed\n\n- Login", published_at: "2026-12-03T10:00:00Z" },
      }),
    );
    expect(text).toContain("<li>Login</li>");
    expect(text).toContain("Dec 3, 2026");
    expect(linksTo(url)).toBe(1);
    expect(buttonsByText(tree)["Cut release"]).toBeUndefined();
  });

  test("made outside Fabro: read-only", async () => {
    const text = await openRelease(
      makeRelease({
        id: "api/v1.4.0",
        tag: "api/v1.4.0",
        recorded: false,
        revision: null,
        status: "published",
        publication: { commit: "9".repeat(40), url: null, notes: null, published_at: null },
      }),
    );
    expect(text).toContain("Made outside Fabro");
    expect(text).toContain("there is no GitHub Release for it");
    for (const action of ["Edit", "Delete", "Cancel release", "Cut release"]) {
      expect(buttonsByText(tree)[action]).toBeUndefined();
    }
  });

  test("cancelling and restoring go against the release's revision", async () => {
    await openRelease(makeRelease());
    await click("Cancel release");
    await click("Cancel release", "dialog");
    expect(writes()[0]).toMatchObject({ method: "put", ifMatch: `"${"b".repeat(64)}"` });
    expect(writes()[0].body.cancelled).toBe(true);
    expect(pageText()).toContain("Restore it to cut it.");
    await click("Restore");
    expect(writes()[1].body.cancelled).toBe(false);
    expect(pageText()).toContain("Not cut yet");
  });

  test("deleting goes back to the list", async () => {
    await openRelease(makeRelease());
    list = releaseList([]);
    await click("Delete");
    await click("Delete release");
    expect(writes().map(({ method }) => method)).toEqual(["delete"]);
    expect(pageText()).toContain("Nothing released yet");
  });

  test("an unknown release says so", async () => {
    expect(await open("/projects/web-app/releases/v9.9.9")).toContain("Release not found");
  });
});
