import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { SWRConfig } from "swr";
import type { ReleaseTrack } from "@qltysh/fabro-api-client";

import { makeCatalog, makeProject } from "../../lib/project-fixtures";
import { makeTrack } from "../../lib/release-fixtures";
import { setupReactTestEnv, textContent } from "../../lib/test-utils";

let tracks: ReleaseTrack[] = [];
const replaceMock = mock(
  (_project: string, _track: string, _revision: string, request: Record<string, unknown>) =>
    Promise.resolve({ data: { ...tracks[0], ...request } }),
);

const actualApiClient = await import("../../lib/api-client");
mock.module("../../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>): Promise<T> => (await call()).data,
  releasesApi: { replaceReleaseTrack: replaceMock },
}));
mock.module("../../lib/queries", () => ({
  useProjectWorkflows: () => ({ data: makeCatalog() }),
  useReleaseTracks: () => ({ data: { data: tracks } }),
}));
mock.module("../toast", () => ({ useToast: () => ({ push: () => "toast-1" }) }));

const { ReleasesPanel } = await import("./releases-panel");
const { FlagsProvider, INTEGRATION_BRANCHES } = await import("../../lib/flags");
const { DemoModeProvider } = await import("../../lib/demo-mode");
mock.restore();

let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

function render(flags: string[], demo = false) {
  act(() => {
    renderer = TestRenderer.create(
      <SWRConfig value={{ provider: () => new Map() }}>
        <DemoModeProvider value={demo}>
          <FlagsProvider value={flags}>
            <ReleasesPanel project={makeProject()} />
          </FlagsProvider>
        </DemoModeProvider>
      </SWRConfig>,
    );
  });
}

const branchInputs = () =>
  renderer.root.findAll(
    (node) => node.type === "input" && node.props["aria-label"] === "Integration branch",
  );

describe("The integration branch of a track", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    replaceMock.mockClear();
    tracks = [makeTrack()];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("is not offered to a user without the flag", () => {
    render(["releases.plan", "releases.manage"]);
    expect(branchInputs()).toHaveLength(0);
    expect(textContent(renderer.root)).not.toContain("Integration branch");
  });

  test("a track that has one shows it, read only, to a user without the flag", () => {
    tracks = [makeTrack({ branch: "next" })];
    render([]);
    expect(branchInputs()).toHaveLength(0);
    expect(textContent(renderer.root)).toContain("Integration branch");
    expect(textContent(renderer.root)).toContain("next");
  });

  test("is offered with its costs to a user who holds the flag, and saved", async () => {
    render([INTEGRATION_BRANCHES]);
    const [input] = branchInputs();
    expect(input.props.placeholder).toBe("main");
    const text = textContent(renderer.root);
    expect(text).toContain("no longer has everything that is merged");
    expect(text).toContain("The two branches drift apart");
    expect(text).toContain("Pull requests have to target the integration branch");
    act(() => input.props.onChange({ target: { value: " next " } }));
    await act(async () => {
      await renderer.root.findByType("form").props.onSubmit({ preventDefault() {} });
    });
    expect(replaceMock.mock.calls[0][3]).toMatchObject({ branch: "next" });
  });

  test("the default branch is saved as none", async () => {
    tracks = [makeTrack({ branch: "next" })];
    render([INTEGRATION_BRANCHES]);
    act(() => branchInputs()[0].props.onChange({ target: { value: "main" } }));
    await act(async () => {
      await renderer.root.findByType("form").props.onSubmit({ preventDefault() {} });
    });
    expect(replaceMock.mock.calls[0][3]).toMatchObject({ branch: null });
  });

  test("demo mode shows it, so that the feature can be seen", () => {
    render([], true);
    expect(branchInputs()).toHaveLength(1);
  });
});
