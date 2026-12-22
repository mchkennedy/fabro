import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes, useLocation, useParams } from "react-router";
import type { CreateProjectRequest, Project, ProjectIntegrations } from "@qltysh/fabro-api-client";

import { makeCatalog, makeIntegrations, makeProject } from "../lib/project-fixtures";
import { onboardingStore } from "../lib/project-onboarding";
import { setupReactTestEnv, textContent } from "../lib/test-utils";

let project: Project | null = makeProject();
let projectError: unknown;
let integrations: ProjectIntegrations = makeIntegrations();
let created: CreateProjectRequest[] = [];
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const swr = () => ({ isLoading: false, error: undefined, mutate: () => Promise.resolve() });

mock.module("../lib/queries", () => ({
  useAuthMe: () => ({ data: undefined }),
  useRepoHosts: () => ({
    ...swr(),
    data: {
      data: [
        {
          id: "github",
          configured: true,
          install_url: "https://github.com/apps/fabro/installations/new",
          new_repository_url: "https://github.com/new",
        },
      ],
    },
  }),
  useEnvironments: () => ({
    ...swr(),
    data: { data: [{ id: "default", provider: "docker", is_default: true }] },
  }),
  useProject: (id: string | undefined) => ({
    ...swr(),
    data: id && !projectError ? project : undefined,
    error: id ? projectError : undefined,
  }),
  useProjectIntegrations: () => ({ ...swr(), data: integrations }),
  useProjectWorkflows: () => ({ ...swr(), data: makeCatalog() }),
  useSystemIntegrations: () => ({
    ...swr(),
    data: {
      data: [
        {
          provider: "slack",
          enabled: false,
          configured: false,
          status: "disabled",
          missing_credentials: [],
          connection: null,
          metadata: {},
        },
      ],
    },
  }),
  useSlackChannels: () => ({ ...swr(), data: { data: [] } }),
  useSlackAppManifest: () => ({ ...swr(), data: undefined }),
}));
mock.module("../components/wizard/repository-picker", () => ({
  RepositoryPicker: () => createElement("div", { "aria-label": "Repository picker" }),
  RepositoryBadges: () => null,
}));
mock.module("../components/projects/environment-select", () => ({
  ProjectEnvironmentSelect: ({ value }: { value: string }) =>
    createElement("output", { "aria-label": "Environment" }, value),
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  projectsApi: {
    createProject: (body: CreateProjectRequest) => {
      created.push(body);
      return Promise.resolve({ data: makeProject() });
    },
  },
}));

const { default: ProjectsNew } = await import("./projects-new");
mock.restore();

let location = "";

function Page() {
  const params = useParams();
  location = useLocation().pathname;
  return <ProjectsNew params={params} />;
}

function render(path: string) {
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/projects/new" element={<Page />} />
          <Route path="/projects/new/:step" element={<Page />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  return textContent(renderer.root);
}

const repository = { slug: "acme/web-app", defaultBranch: "main", private: true, emptyHint: false };

function store(extra: Partial<ReturnType<typeof onboardingStore.read>>) {
  onboardingStore.write({ ...onboardingStore.read(), repository, completed: ["repository"], ...extra });
}

describe("Project onboarding", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    onboardingStore.clear();
    project = makeProject();
    projectError = undefined;
    integrations = makeIntegrations();
    created = [];
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    onboardingStore.clear();
    teardown();
  });

  test("starts at the repository step and links the App installation", () => {
    const text = render("/projects/new");
    expect(location).toBe("/projects/new/repository");
    expect(text).toContain("Choose a repository");
    expect(
      renderer.root.findAll(
        (node) => node.type === "a" && node.props.href === "https://github.com/apps/fabro/installations/new",
      ).length,
    ).toBe(1);
  });

  test("a later step without a project goes back to where the wizard is", () => {
    store({});
    render("/projects/new/slack");
    expect(location).toBe("/projects/new/workflows");
  });

  test("the workflows step creates the project, then shows its workflows", async () => {
    store({});
    render("/projects/new/workflows");
    const form = renderer.root.find((node) => node.type === "form");
    await act(async () => {
      form.props.onSubmit({ preventDefault() {} });
    });
    expect(created).toEqual([
      { repository: "acme/web-app", default_branch: "main", environment_id: "default" },
    ]);
    expect(onboardingStore.read().projectId).toBe("web-app");
    expect(textContent(renderer.root)).toContain("Choose the workflows");
  });

  test("GitHub cannot be skipped; Slack can, and offers the workspace form", () => {
    store({ projectId: "web-app", completed: ["repository", "workflows"] });
    let text = render("/projects/new/github");
    expect(text).toContain("Connect GitHub");
    expect(text).not.toContain("Skip");
    act(() => renderer.unmount());

    integrations = makeIntegrations({ slack: { status: "disabled", team: null } });
    text = render("/projects/new/slack");
    expect(text).toContain("Connect Slack");
    expect(text).toContain("Skip");
    expect(text).toContain("Connect a workspace");
  });

  test("a deleted project offers to start over instead of resuming on it", () => {
    projectError = new actualApiClient.ApiError({
      status: 404,
      message: "Not found",
      requestId: null,
      body: null,
    });
    for (const step of ["workflows", "github"]) {
      store({ projectId: "web-app", completed: ["repository", "workflows"] });
      const text = render(`/projects/new/${step}`);
      expect(text).toContain("This project no longer exists");
      expect(text).not.toContain("Try again");
      const restart = renderer.root.find(
        (node) => node.type === "button" && textContent(node) === "Start over",
      );
      act(() => restart.props.onClick());
      expect(onboardingStore.read().projectId).toBeNull();
      expect(location).toBe("/projects/new/repository");
      expect(textContent(renderer.root)).toContain("Choose a repository");
      act(() => renderer.unmount());
    }
  });

  test("another failure to load the project keeps the wizard's state", () => {
    projectError = new Error("offline");
    store({ projectId: "web-app", completed: ["repository", "workflows"] });
    const text = render("/projects/new/github");
    expect(text).toContain("Couldn't load the project");
    expect(onboardingStore.read().projectId).toBe("web-app");
  });

  test("the summary names what was skipped", () => {
    store({
      projectId: "web-app",
      completed: ["repository", "workflows", "github", "slack", "agents"],
      skipped: ["slack", "agents"],
    });
    const text = render("/projects/new/done");
    expect(text).toContain("Web app is ready");
    expect(text).toContain("Skipped");
    expect(text).toContain("Ready");
    expect(renderer.root.findAll((node) => node.props.to === "/projects/web-app").length).toBe(1);
  });
});
