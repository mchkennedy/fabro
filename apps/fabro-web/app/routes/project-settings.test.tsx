import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";
import type {
  Project,
  ProjectIntegrations,
  ReplaceProjectRequest,
  ReplaceReleaseTrackRequest,
} from "@qltysh/fabro-api-client";

import { makeCatalog, makeIntegrations, makeProject } from "../lib/project-fixtures";
import { makeTrack } from "../lib/release-fixtures";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let project: Project | null = makeProject();
let integrations: ProjectIntegrations | null = makeIntegrations();
let replaced: { id: string; ifMatch: string; body: ReplaceProjectRequest }[] = [];
let savedTracks: { ifMatch: string; body: ReplaceReleaseTrackRequest }[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const swr = () => ({ isLoading: false, error: undefined, mutate: () => Promise.resolve() });

mock.module("../lib/queries", () => ({
  useProject: () => ({ ...swr(), data: project }),
  useProjectIntegrations: () => ({ ...swr(), data: integrations }),
  useProjectWorkflows: () => ({ ...swr(), data: makeCatalog() }),
  useReleaseTracks: () => ({ ...swr(), data: { data: [makeTrack()] } }),
  useEnvironments: () => ({ ...swr(), data: { data: [] } }),
  useSlackChannels: () => ({
    ...swr(),
    data: { data: [{ id: "C0123ABCD", name: "eng-web", is_private: false }] },
  }),
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  releasesApi: {
    replaceReleaseTrack: (_id: string, _track: string, ifMatch: string, body: ReplaceReleaseTrackRequest) => {
      savedTracks.push({ ifMatch, body });
      return Promise.resolve({ data: makeTrack(body) });
    },
  },
  projectsApi: {
    replaceProject: (id: string, ifMatch: string, body: ReplaceProjectRequest) => {
      replaced.push({ id, ifMatch, body });
      return Promise.resolve({ data: { ...project, ...body } });
    },
  },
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
        },
      },
    ]);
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
