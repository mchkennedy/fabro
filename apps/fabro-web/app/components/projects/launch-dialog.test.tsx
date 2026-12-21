import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type {
  CreateProjectRunRequest,
  PlannedItem,
  ProjectWorkflow,
  Release,
  ReleaseTrack,
} from "@qltysh/fabro-api-client";

import { makeCatalog, makeProject } from "../../lib/project-fixtures";
import { ALL_CAPABILITIES, makeItem, makeRelease, makeTrack } from "../../lib/release-fixtures";
import { suggestSlug } from "../../lib/slug";
import { setupReactTestEnv, textContent } from "../../lib/test-utils";

let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

class TestApiError extends Error {
  constructor(readonly status: number, message: string) {
    super(message);
  }
}

let createResult: Promise<{ data: { id: string } }> = Promise.resolve({ data: { id: "run-9" } });
const createRunMock = mock((_id: string, _request: CreateProjectRunRequest) => createResult);
const toastMock = mock((_toast: { message: string }) => "toast-1");
const onClose = mock(() => {});

let planned: PlannedItem[] = [];
let releases: Release[] = [];
let tracks: ReleaseTrack[] = [];

const actualApiClient = await import("../../lib/api-client");
mock.module("../../lib/api-client", () => ({
  ...actualApiClient,
  ApiError: TestApiError,
  apiData: async <T,>(call: () => Promise<{ data: T }>): Promise<T> => (await call()).data,
  projectsApi: { createProjectRun: createRunMock },
}));
mock.module("../../lib/queries", () => ({
  useProjectWorkflows: (id?: string) => ({ data: id ? { ...makeCatalog(), workflows: [brief, deliver] } : undefined }),
  usePlannedItems: () => ({
    data: { provider: "fabro", capabilities: ALL_CAPABILITIES, data: planned, delivery_error: null },
  }),
  useReleases: () => ({ data: { data: releases } }),
  useReleaseTracks: () => ({ data: { data: tracks } }),
}));
mock.module("../toast", () => ({ useToast: () => ({ push: toastMock }) }));
// Headless UI needs a DOM; render the panel's contents in place.
mock.module("@headlessui/react", () => ({
  Dialog: ({ children }: any) => createElement("div", null, children),
  DialogPanel: ({ children }: any) => createElement("div", null, children),
  DialogTitle: ({ children }: any) => createElement("h2", null, children),
  Switch: ({ checked, onChange, ...props }: any) =>
    createElement("button", {
      ...props,
      type: "button",
      role: "switch",
      "aria-checked": checked,
      onClick: () => onChange?.(!checked),
    }),
}));

const { LaunchDialog, humanizeInputName } = await import("./launch-dialog");
mock.restore();

const brief = makeCatalog().workflows[0];

const deliver: ProjectWorkflow = {
  slug: "deliver",
  description: "Ship a change",
  inputs: [
    { name: "request", default: null, required: true },
    { name: "slug", default: null, required: true },
    { name: "base", default: "main", required: false },
    { name: "gate_architecture", default: "on", required: false },
    { name: "gate_spec", default: "off", required: false },
  ],
};

function render(workflow: ProjectWorkflow | undefined = brief, item?: PlannedItem) {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/projects/web-app"]}>
        <Routes>
          <Route
            path="/projects/:id"
            element={
              <LaunchDialog
                project={makeProject()}
                workflow={item ? undefined : workflow}
                item={item}
                onClose={onClose}
              />
            }
          />
          <Route path="/runs/:id" element={<output aria-label="Run page">run page</output>} />
        </Routes>
      </MemoryRouter>,
    );
  });
}

function input(id: string) {
  return renderer.root.find((node) => node.type === "input" || node.type === "textarea" || node.type === "select" ? node.props.id === id : false);
}

function radio(groupId: string, label: string) {
  const group = renderer.root.find((node) => node.props.id === groupId && node.props.role === "radiogroup");
  return group.find((node) => node.type === "button" && textContent(node) === label);
}

function maybeButton(label: string) {
  return renderer.root.findAll((node) => node.type === "button" && textContent(node) === label)[0];
}

function note() {
  return renderer.root.findAll((node) => node.props.role === "note")[0];
}

function submitButton() {
  return renderer.root.find((node) => node.type === "button" && node.props.type === "submit");
}

async function submit() {
  const form = renderer.root.findByType("form");
  await act(async () => {
    await form.props.onSubmit({ preventDefault() {} });
  });
}

describe("LaunchDialog", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    createRunMock.mockClear();
    toastMock.mockClear();
    onClose.mockClear();
    createResult = Promise.resolve({ data: { id: "run-9" } });
    planned = [];
    releases = [];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("renders a field per input, prefilled, and waits for required ones", () => {
    render();
    const text = textContent(renderer.root);
    expect(text).toContain("New brief");
    expect(text).toContain("issue_number");
    expect(text).toContain("request");
    expect(input("launch-input-issue_number").props.value).toBe("");
    expect(input("launch-input-request").type).toBe("textarea");
    expect(submitButton().props.disabled).toBe(true);
  });

  test("starts the run with its inputs and opens it", async () => {
    render();
    act(() => input("launch-input-request").props.onChange({ target: { value: "Why is login slow?" } }));
    act(() => input("launch-branch").props.onChange({ target: { value: "feature/login" } }));
    expect(submitButton().props.disabled).toBe(false);

    await submit();

    expect(createRunMock).toHaveBeenCalledWith("web-app", {
      workflow: "brief",
      inputs: { issue_number: "", request: "Why is login slow?" },
      branch: "feature/login",
      trigger: "web",
    });
    expect(toastMock).toHaveBeenCalledWith({ message: "New brief started." });
    expect(onClose).toHaveBeenCalled();
    expect(textContent(renderer.root)).toContain("run page");
  });

  test("shows the server's reason when the run cannot start", async () => {
    createResult = Promise.reject(new TestApiError(422, "missing required input: request"));
    render();
    act(() => input("launch-input-request").props.onChange({ target: { value: "x" } }));

    await submit();

    expect(textContent(renderer.root)).toContain("missing required input: request");
    expect(onClose).not.toHaveBeenCalled();
  });
  test("renders on/off inputs as a segmented switch with a readable label", async () => {
    render(deliver);
    const text = textContent(renderer.root);
    expect(text).toContain("Gate architecture");
    expect(text).toContain("gate_architecture");
    expect(
      renderer.root.findAll((node) => node.type === "input" && node.props.id === "launch-input-gate_architecture"),
    ).toHaveLength(0);
    expect(radio("launch-input-gate_architecture", "On").props["aria-checked"]).toBe(true);
    expect(radio("launch-input-gate_spec", "Off").props["aria-checked"]).toBe(true);

    act(() => radio("launch-input-gate_architecture", "Off").props.onClick());
    act(() => radio("launch-input-gate_spec", "On").props.onClick());
    expect(radio("launch-input-gate_architecture", "Off").props["aria-checked"]).toBe(true);

    act(() => input("launch-input-request").props.onChange({ target: { value: "Add dark mode" } }));
    act(() => input("launch-input-slug").props.onChange({ target: { value: "dark-mode" } }));
    await submit();

    expect(createRunMock).toHaveBeenCalledWith("web-app", {
      workflow: "deliver",
      inputs: {
        request: "Add dark mode",
        slug: "dark-mode",
        base: "main",
        gate_architecture: "off",
        gate_spec: "on",
      },
      branch: null,
      trigger: "web",
    });
  });

  test("checks the slug and suggests one from the request", () => {
    render(deliver);
    expect(textContent(renderer.root)).toContain("Lowercase letters, digits, and dashes");
    expect(maybeButton("Suggest from request")).toBeUndefined();

    act(() =>
      input("launch-input-request").props.onChange({ target: { value: "Add Dark Mode to the settings page!" } }),
    );
    act(() => maybeButton("Suggest from request")!.props.onClick());
    expect(input("launch-input-slug").props.value).toBe("add-dark-mode-to-the-settings-page");
    expect(maybeButton("Suggest from request")).toBeUndefined();
    expect(submitButton().props.disabled).toBe(false);

    act(() => input("launch-input-slug").props.onChange({ target: { value: "Dark Mode" } }));
    expect(input("launch-input-slug").props["aria-invalid"]).toBe(true);
    expect(textContent(renderer.root)).toContain("Use only lowercase letters, digits, and dashes.");
    expect(submitButton().props.disabled).toBe(true);
  });

  test("warns that an auto-merge workflow merges its pull request", () => {
    render({
      ...brief,
      pull_request: { enabled: true, draft: false, auto_merge: true, merge_strategy: "squash" },
    });
    const text = textContent(note()!);
    expect(text).toContain("open and auto-merge a pull request");
    expect(text).toContain("main");
    expect(note()!.props.className).toContain("text-fg-2");
    expect(textContent(note()!.findByProps({ className: "font-medium text-amber" }))).toContain("Auto-merge");
  });

  test("summarizes a pull request that waits for review, and none when disabled", () => {
    render({
      ...brief,
      pull_request: { enabled: true, draft: true, auto_merge: false, merge_strategy: "squash" },
    });
    expect(textContent(note()!)).toContain("opens a draft pull request");
    expect(textContent(note()!)).not.toContain("auto-merge");
    act(() => renderer.unmount());

    render({
      ...brief,
      pull_request: { enabled: false, draft: true, auto_merge: false, merge_strategy: "squash" },
    });
    expect(note()).toBeUndefined();
  });
});

describe("LaunchDialog with planned items", () => {
  const retries = makeItem({ key: "retries", title: "Webhook retries", slug: "webhook-retries", release_id: "rel-1.5.0" });
  const search = makeItem({ key: "search", title: "Search" });

  beforeEach(() => {
    teardown = setupReactTestEnv();
    createRunMock.mockClear();
    createResult = Promise.resolve({ data: { id: "run-9" } });
    releases = [makeRelease({ name: "Reliable webhooks" })];
    tracks = [makeTrack()];
    planned = [search, retries, makeItem({ key: "out", title: "Already out", state: "released" })];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("offers none when nothing is planned", () => {
    planned = [];
    render();
    expect(textContent(renderer.root)).not.toContain("Planned item");
  });

  test("groups the items by release and sends the chosen one", async () => {
    render(deliver);
    const groups = renderer.root.findAllByType("optgroup");
    expect(groups.map((group) => [group.props.label, textContent(group)])).toEqual([
      ["v1.5.0 Reliable webhooks", "Webhook retries"],
      ["Unscheduled", "Search"],
    ]);
    expect(input("launch-item").props.value).toBe("");

    act(() => input("launch-item").props.onChange({ target: { value: "retries" } }));
    act(() => input("launch-input-slug").props.onChange({ target: { value: "retries-again" } }));
    await submit();

    const [, request] = createRunMock.mock.calls[0];
    expect(request.planned_item).toEqual({ provider: "fabro", key: "retries" });
    // What was left empty is the server's to fill from the item.
    expect(request.inputs).not.toHaveProperty("request");
    expect(request.inputs).toMatchObject({ slug: "retries-again", base: "main" });
  });

  test("starting from an item asks for the workflow and has the item chosen", async () => {
    render(undefined, retries);
    expect(textContent(renderer.root)).toContain("Start work on “Webhook retries”");
    expect(input("launch-item").props.value).toBe("retries");
    expect(input("launch-workflow").props.value).toBe("deliver");
    expect(submitButton().props.disabled).toBe(false);
    await submit();
    expect(createRunMock.mock.calls[0][1]).toMatchObject({
      workflow: "deliver",
      planned_item: { provider: "fabro", key: "retries" },
    });
  });

  test("an item in a release on an integration branch shows that its run works there", async () => {
    tracks = [makeTrack({ branch: "next" })];
    render(undefined, retries);
    const text = textContent(renderer.root);
    expect(text).toContain("Works on next, the integration branch v1.5.0 Reliable webhooks is cut from.");
    const fields = () => renderer.root.findAll((node) => node.type === "input" && node.props.id === "launch-branch");
    expect(fields()).toHaveLength(0);
    // An unscheduled item goes where the person says.
    act(() => input("launch-item").props.onChange({ target: { value: "search" } }));
    expect(fields()).toHaveLength(1);
    act(() => input("launch-item").props.onChange({ target: { value: "retries" } }));
    await submit();
    // The server takes the branch from the release's track.
    expect(createRunMock.mock.calls[0][1]).toMatchObject({ branch: null });
  });

  test("an item without a slug still needs one", () => {
    render(undefined, search);
    expect(submitButton().props.disabled).toBe(true);
    act(() => maybeButton("Suggest from request")!.props.onClick());
    expect(input("launch-input-slug").props.value).toBe("search");
    expect(submitButton().props.disabled).toBe(false);
  });
});

describe("launch helpers", () => {
  test("humanizes input names", () => {
    expect(humanizeInputName("gate_architecture")).toBe("Gate architecture");
    expect(humanizeInputName("run-tests")).toBe("Run tests");
  });

  test("suggests slugs cut at a word", () => {
    expect(suggestSlug("  Fix: the Login bug (again)  ")).toBe("fix-the-login-bug-again");
    expect(suggestSlug("Café menu")).toBe("cafe-menu");
    const long = suggestSlug("word ".repeat(30));
    expect(long.length).toBeLessThanOrEqual(48);
    expect(long.endsWith("-")).toBe(false);
    expect(suggestSlug("!!!")).toBe("");
  });
});
