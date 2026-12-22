import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type {
  CreateReleaseTrackRequest,
  Project,
  ProjectIntegrations,
  ReplaceProjectRequest,
  ReleaseTrack,
  ReplaceReleaseTrackRequest,
} from "@qltysh/fabro-api-client";

import { makeCatalog, makeIntegrations, makeProject } from "../lib/project-fixtures";
import { makeTrack } from "../lib/release-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let project: Project | null = makeProject();
let integrations: ProjectIntegrations | null = makeIntegrations();
let replaced: { id: string; ifMatch: string; body: ReplaceProjectRequest }[] = [];
let savedTracks: { ifMatch: string; body: ReplaceReleaseTrackRequest }[] = [];
let tracks: ReleaseTrack[] = [makeTrack()];
let createdTracks: CreateReleaseTrackRequest[] = [];
let deletedTracks: string[] = [];
/** What the server refuses the next write to a track with. */
let refusal: { status: number; code: string; detail: string } | null = null;
let toasts: string[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const swr = () => ({ isLoading: false, error: undefined, mutate: () => Promise.resolve() });

mock.module("../lib/queries", () => ({
  useAuthMe: () => ({ data: undefined }),
  useProject: () => ({ ...swr(), data: project }),
  useProjectIntegrations: () => ({ ...swr(), data: integrations }),
  useProjectWorkflows: () => ({ ...swr(), data: makeCatalog() }),
  useReleaseTracks: () => ({ ...swr(), data: { data: tracks } }),
  useEnvironments: () => ({ ...swr(), data: { data: [] } }),
  useSlackChannels: () => ({
    ...swr(),
    data: { data: [{ id: "C0123ABCD", name: "eng-web", is_private: false }] },
  }),
}));
const actualApiClient = await import("../lib/api-client");

function answer<T>(data: T): Promise<{ data: T }> {
  if (!refusal) return Promise.resolve({ data });
  const { status, code, detail } = refusal;
  return Promise.reject(
    new actualApiClient.ApiError({
      status,
      message: detail,
      requestId: null,
      body: { errors: [{ status: String(status), detail, code }] },
    }),
  );
}

mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  releasesApi: {
    createReleaseTrack: (_id: string, body: CreateReleaseTrackRequest) => {
      createdTracks.push(body);
      return answer(makeTrack({ id: "beta", is_default: false, name: body.name, suffix: body.suffix }));
    },
    deleteReleaseTrack: (_id: string, track: string, ifMatch: string) => {
      deletedTracks.push(`${track} ${ifMatch}`);
      return answer(undefined);
    },
    replaceReleaseTrack: (_id: string, _track: string, ifMatch: string, body: ReplaceReleaseTrackRequest) => {
      savedTracks.push({ ifMatch, body });
      return answer(makeTrack({ ...body, is_default: body.is_default ?? undefined }));
    },
  },
  projectsApi: {
    replaceProject: (id: string, ifMatch: string, body: ReplaceProjectRequest) => {
      replaced.push({ id, ifMatch, body });
      return Promise.resolve({ data: { ...project, ...body } });
    },
  },
}));

mock.module("../components/toast", () => ({
  useToast: () => ({ push: ({ message }: { message: string }) => toasts.push(message) }),
}));
// Headless UI needs a DOM; render a dialog's contents in place.
mock.module("@headlessui/react", () => ({
  Dialog: ({ open, children }: any) => (open === false ? null : createElement("div", null, children)),
  DialogPanel: ({ children }: any) => createElement("div", null, children),
  DialogTitle: ({ children }: any) => createElement("h2", null, children),
  Switch: ({ children }: any) => createElement("button", { type: "button" }, children),
}));

const { default: ProjectSettings } = await import("./project-settings");
mock.restore();

function render() {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={["/projects/web-app/settings"]}>
        <Routes>
          <Route path="/projects/:id/settings" element={<ProjectSettings />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  return textContent(renderer.root);
}

function switchNamed(label: string) {
  return renderer.root.find(
    (node) => typeof node.type !== "string" && node.props.label === label && "checked" in node.props,
  );
}

describe("Project settings", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    project = makeProject();
    integrations = makeIntegrations();
    replaced = [];
    savedTracks = [];
    createdTracks = [];
    deletedTracks = [];
    refusal = null;
    toasts = [];
    tracks = [makeTrack()];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("shows every panel", () => {
    const text = render();
    for (const title of ["General", "Workflows", "Releases", "GitHub", "Slack", "Coding agents (MCP)", "Danger zone"]) {
      expect(text).toContain(title);
    }
    expect(text).toContain("acme/web-app");
    expect(text).toContain("https://fabro.example.com/api/v1/webhooks/github");
    expect(text).toContain("fabro auth login --server https://fabro.example.com");
  });

  test("release settings are saved against the track's revision", async () => {
    // The project's branch has no `release` workflow.
    expect(render()).toContain("fabro repo init --pack sdlc");
    const prefix = renderer.root.find((node) => node.type === "input" && node.props["aria-label"] === "Tag prefix");
    act(() => prefix.props.onChange({ target: { value: "web-v" } }));
    expect(textContent(renderer.root)).toContain("web-v1.4.0");
    const form = renderer.root.find(
      (node) => node.type === "form" && node.findAll((child) => child === prefix).length > 0,
    );
    await act(async () => {
      await form.props.onSubmit({ preventDefault() {} });
    });
    expect(savedTracks).toEqual([
      {
        ifMatch: `"${"c".repeat(64)}"`,
        body: {
          name: "Production",
          tag_prefix: "web-v",
          version_scheme: "semver",
          branch: null,
          workflow: "release",
          cut: "automatic",
          cadence: null,
          promotes_from: null,
          deploy_target: null,
        },
      },
    ]);
  });

  const beta = makeTrack({ id: "beta", name: "Beta", suffix: "beta", is_default: false, revision: "d".repeat(64) });

  function field(label: string) {
    return renderer.root.find(
      (node) => (node.type === "input" || node.type === "select") && node.props["aria-label"] === label,
    );
  }

  function button(label: string) {
    return renderer.root.findAll((node) => node.type === "button" && textContent(node) === label).at(-1)!;
  }

  async function submitFormWith(child: TestRenderer.ReactTestInstance) {
    const form = renderer.root.find(
      (node) => node.type === "form" && node.findAll((inner) => inner === child).length > 0,
    );
    await act(async () => {
      await form.props.onSubmit({ preventDefault() {} });
    });
  }

  test("one track is not called a track", () => {
    const text = render();
    expect(text).not.toContain("Default track");
    expect(text).not.toContain("Delete track");
    expect(text).toContain("Add a track");
  });

  test("a track's cadence, cut and default are saved", async () => {
    tracks = [makeTrack(), beta];
    render();
    act(() => button("Beta").props.onClick());
    expect(textContent(renderer.root)).toContain("v1.4.0-beta.1");
    act(() => button("Second Thursday of the month").props.onClick());
    act(() => field("On the target date").props.onChange({ target: { value: "ask" } }));
    act(() => field("Make this the default track").props.onChange({ target: { checked: true } }));
    await submitFormWith(field("Cadence"));
    expect(savedTracks).toHaveLength(1);
    expect(savedTracks[0].ifMatch).toBe(`"${"d".repeat(64)}"`);
    expect(savedTracks[0].body).toMatchObject({ name: "Beta", cadence: "0 9 * * 4#2", cut: "ask", is_default: true });
  });

  test("where a track deploys and what it promotes from are saved, and cleared", async () => {
    tracks = [makeTrack({ deploy_target: "prod" }), beta];
    const text = render();
    expect(text).toContain("Promotes from");
    expect(text).toContain("GitHub environment");
    expect(text).not.toContain("Tried first on");
    expect(field("Deploy target").props.value).toBe("prod");
    act(() => field("Deploy target").props.onChange({ target: { value: " production " } }));
    act(() => field("Promotes from").props.onChange({ target: { value: "beta" } }));
    await submitFormWith(field("Deploy target"));
    expect(savedTracks[0].body).toMatchObject({ deploy_target: "production", promotes_from: "beta" });
    act(() => field("Deploy target").props.onChange({ target: { value: "" } }));
    await submitFormWith(field("Deploy target"));
    expect(savedTracks[1].body.deploy_target).toBeNull();
  });

  test("the release messages are switches of their own, off until turned on", async () => {
    const text = render();
    expect(text).toContain("Release messages are off until you turn them on.");
    for (const label of [
      "Release waiting for approval",
      "Release published",
      "Release deployed",
      "Release failed",
      "Release rolled back",
    ]) {
      expect(switchNamed(label).props.checked).toBe(false);
    }
    await act(async () => switchNamed("Release deployed").props.onChange(true));
    expect(replaced[0].body.settings.slack?.notify).toEqual(["run.completed", "run.failed", "release.deployed"]);
  });

  test("what the server says about a cadence is shown", async () => {
    refusal = { status: 422, code: "invalid_cadence", detail: "`every day` is not a cron expression" };
    render();
    act(() => field("Cadence").props.onChange({ target: { value: "every day" } }));
    await submitFormWith(field("Cadence"));
    expect(toasts.at(-1)).toContain("is not a cron expression.");
    expect(field("Cadence").props.value).toBe("every day");
  });

  test("a track is added with its suffix, and a taken suffix is explained", async () => {
    render();
    act(() => button("Add a track").props.onClick());
    const input = (id: string) => renderer.root.find((node) => node.type === "input" && node.props.id === id);
    expect(button("Add track").props.disabled).toBe(true);
    act(() => input("track-name").props.onChange({ target: { value: "Beta" } }));
    act(() => input("track-suffix").props.onChange({ target: { value: "Beta 1" } }));
    expect(textContent(renderer.root)).toContain("Use 1 to 20 lowercase letters.");
    act(() => input("track-suffix").props.onChange({ target: { value: "beta" } }));
    expect(textContent(renderer.root)).toContain("v1.4.0-beta.1");

    act(() => input("track-deploy-target").props.onChange({ target: { value: " staging " } }));
    refusal = { status: 409, code: "release_suffix_taken", detail: "taken" };
    await submitFormWith(input("track-suffix"));
    expect(textContent(renderer.root)).toContain("Another track already has this suffix");

    refusal = null;
    await submitFormWith(input("track-suffix"));
    expect(createdTracks.at(-1)).toEqual({
      name: "Beta",
      suffix: "beta",
      tag_prefix: "v",
      version_scheme: "semver",
      workflow: "release",
      cut: "automatic",
      cadence: null,
      deploy_target: "staging",
    });
    expect(textContent(renderer.root)).not.toContain("Add a release track");
  });

  test("a track is deleted unless it is the default or in use", async () => {
    tracks = [makeTrack(), beta];
    render();
    expect(button("Delete track").props.disabled).toBe(true);
    expect(button("Delete track").props.title).toContain("Make another track the default first");

    act(() => button("Beta").props.onClick());
    refusal = { status: 409, code: "release_track_in_use", detail: "release v1.5.0-beta.1 is open on it" };
    act(() => button("Delete track").props.onClick());
    await act(async () => button("Delete track").props.onClick());
    expect(toasts.at(-1)).toContain("Release v1.5.0-beta.1 is open on it.");
    expect(toasts.at(-1)).toContain("cancel or delete what is planned on it");

    refusal = null;
    act(() => button("Delete track").props.onClick());
    await act(async () => button("Delete track").props.onClick());
    expect(deletedTracks.at(-1)).toBe(`beta "${"d".repeat(64)}"`);
  });

  test("names what GitHub is missing and links the App installation", () => {
    integrations = makeIntegrations({
      github: {
        repository_access: false,
        install_url: "https://github.com/apps/fabro/installations/new",
      },
    });
    const text = render();
    expect(text).toContain("The GitHub App is not installed on this repository.");
    expect(text).toContain("Needs attention");
    expect(
      renderer.root.findAll(
        (node) => node.type === "a" && node.props.href === "https://github.com/apps/fabro/installations/new",
      ).length,
    ).toBe(1);
  });

  test("polling explains the delay and shows no webhook URL", () => {
    integrations = makeIntegrations({ github: { delivery_mode: "poll", webhook_url: null } });
    const text = render();
    expect(text).toContain("Polling every minute");
    expect(text).not.toContain("/api/v1/webhooks/github");
  });

  test("a trigger switch saves the project against its revision", async () => {
    render();
    await act(async () => {
      switchNamed("Label triggers").props.onChange(true);
    });
    expect(replaced).toHaveLength(1);
    expect(replaced[0].id).toBe("web-app");
    expect(replaced[0].ifMatch).toBe(`"${"a".repeat(64)}"`);
    expect(replaced[0].body.settings.github?.label_triggers).toBe(true);
    expect(replaced[0].body.settings.slack?.notify).toEqual(["run.completed", "run.failed"]);
  });

  test("Slack without a workspace points to Settings → Integrations", () => {
    integrations = makeIntegrations({ slack: { status: "disabled", team: null } });
    const text = render();
    expect(text).toContain("Connect a Slack workspace first");
    expect(renderer.root.findAll((node) => node.props.to === "/settings/integrations").length).toBe(1);
  });

  test("picking a Slack channel binds it by id and name", async () => {
    render();
    const select = renderer.root.find(
      (node) => node.type === "select" && node.props["aria-label"] === "Slack channel",
    );
    await act(async () => {
      select.props.onChange({ target: { value: "C0123ABCD" } });
    });
    expect(replaced[0].body.settings.slack?.channel_id).toBe("C0123ABCD");
    expect(replaced[0].body.settings.slack?.channel_name).toBe("eng-web");
  });

  test("a channel the bot cannot reach is flagged", () => {
    project = makeProject({
      settings: {
        ...makeProject().settings,
        slack: { channel_id: "C0999", channel_name: "old", allow_start: true, notify: [] },
      },
    });
    integrations = makeIntegrations({ slack: { channel_id: "C0999", channel_reachable: false } });
    const text = render();
    expect(text).toContain("The bot is not in this channel.");
    expect(text).toContain("Send a test message");
  });
});
