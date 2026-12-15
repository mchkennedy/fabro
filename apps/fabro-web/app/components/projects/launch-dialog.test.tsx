import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type { CreateProjectRunRequest } from "@qltysh/fabro-api-client";

import { makeCatalog, makeProject } from "../../lib/project-fixtures";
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

mock.module("../../lib/api-client", () => ({
  ApiError: TestApiError,
  apiData: async <T,>(call: () => Promise<{ data: T }>): Promise<T> => (await call()).data,
  projectsApi: { createProjectRun: createRunMock },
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

const { LaunchDialog } = await import("./launch-dialog");
mock.restore();

const brief = makeCatalog().workflows[0];

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/projects/web-app"]}>
        <Routes>
          <Route
            path="/projects/:id"
            element={<LaunchDialog project={makeProject()} workflow={brief} onClose={onClose} />}
          />
          <Route path="/runs/:id" element={<output aria-label="Run page">run page</output>} />
        </Routes>
      </MemoryRouter>,
    );
  });
}

function input(id: string) {
  return renderer.root.find((node) => node.type === "input" || node.type === "textarea" ? node.props.id === id : false);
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
});
