import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type {
  ProjectProfile,
  ProjectSetupAnalysis,
  ProjectSetupPreview,
  ProjectSetupPreviewRequest,
} from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes, useParams } from "react-router";

import { setupReactTestEnv } from "../lib/test-utils";

class FakeApiError extends Error {
  readonly status: number;
  readonly body: unknown;
  readonly requestId = null;
  constructor(status: number, message: string, code?: string) {
    super(message);
    this.status = status;
    this.body = code ? { errors: [{ code, detail: message }] } : null;
  }
}

let previewFor: (request: ProjectSetupPreviewRequest) => ProjectSetupPreview | undefined;
let previewError: unknown = null;
let analysisOptions: { onFinished?: (a: ProjectSetupAnalysis) => void; onLost?: () => void } = {};
const startCalls: unknown[] = [];
const applyCalls: unknown[] = [];
let applyImpl: (body: unknown) => Promise<unknown> = async () => ({});
let nextAnalysisId = 1;

mock.module("../lib/queries", () => ({
  useRepoHosts: () => ({
    data: {
      data: [
        {
          id:                 "github",
          name:               "GitHub",
          configured:         true,
          install_url:        "https://github.com/apps/fabro/installations/new",
          new_repository_url: "https://github.com/new",
          capabilities:       {
            list_repositories: true,
            commit_files:      true,
            pull_requests:     true,
            initial_commit:    true,
          },
        },
      ],
    },
  }),
  useRepositories: () => ({ data: { data: [], meta: { has_more: false } } }),
  useProjectSetupAnalysis: (_id: string | null, options: typeof analysisOptions) => {
    analysisOptions = options;
    return { data: undefined };
  },
  useProjectSetupPreview: (request: ProjectSetupPreviewRequest | null) => ({
    data:  request ? previewFor(request) : undefined,
    error: request ? previewError : null,
  }),
}));

mock.module("../lib/api-client", () => ({
  ApiError: FakeApiError,
  apiData: async <T,>(call: () => Promise<{ data: T }>) => (await call()).data,
  projectSetupApi: {
    startProjectSetupAnalysis: async (body: unknown) => {
      startCalls.push(body);
      return { data: { id: `restart-${nextAnalysisId++}`, status: "queued" } };
    },
    applyProjectSetup: async (body: unknown) => {
      applyCalls.push(body);
      return { data: await applyImpl(body) };
    },
  },
}));

mock.module("@pierre/diffs/react", () => ({
  File: (props: { file: { name: string } }) => <div data-file={props.file.name} />,
  MultiFileDiff: (props: { newFile: { name: string } }) => <div data-diff={props.newFile.name} />,
}));

const actualUi = await import("../components/ui");
mock.module("../components/ui", () => ({
  ...actualUi,
  ConfirmDialog: (props: { open: boolean; title: string; onConfirm: () => void }) =>
    props.open ? (
      <div data-confirm-dialog="true">
        <p>{props.title}</p>
        <button type="button" data-confirm="true" onClick={props.onConfirm}>
          Confirm
        </button>
      </div>
    ) : null,
}));

const { default: RepositorySetup } = await import("./repository-setup");
const { setupStore, initialSetupState, setupReducer } = await import("../lib/project-setup");
type SetupAction = import("../lib/project-setup").SetupAction;

let teardown: (() => void) | undefined;
const renderers: TestRenderer.ReactTestRenderer[] = [];

function profile(): ProjectProfile {
  return {
    ecosystems: [
      {
        kind:            "rust",
        root:            ".",
        package_manager: "cargo",
        toolchain:       null,
        commands:        {
          toolchain:    null,
          setup:        null,
          format_check: null,
          build:        null,
          lint:         null,
          typecheck:    null,
          test:         { run: "cargo test", source: "ecosystem_default", evidence: "Cargo.toml", confidence: "high" },
        },
      },
    ],
    repo: { github_remote: true, default_branch: "main", agent_docs: [], private_registries: [] },
  };
}

function analysis(overrides: Partial<ProjectSetupAnalysis> = {}): ProjectSetupAnalysis {
  return {
    id:                   "a1",
    status:               "succeeded",
    host:                 "github",
    repository:           "acme/app",
    default_branch:       "main",
    head_sha:             "abc",
    empty:                false,
    profile:              profile(),
    warnings:             [],
    existing_fabro_files: [],
    ...overrides,
  };
}

function preview(overrides: Partial<ProjectSetupPreview> = {}): ProjectSetupPreview {
  return {
    repository:               "acme/app",
    default_branch:           "main",
    base_branch:              "main",
    head_sha:                 "abc",
    mode:                     "pull_request",
    profile:                  profile(),
    files:                    [
      { path: ".fabro/project.toml", status: "create", contents: "_version = 1\n" },
    ],
    diagnostics:              [],
    warnings:                 [],
    open_setup_pull_requests: [],
    ...overrides,
  };
}

function seed(actions: SetupAction[]) {
  act(() => {
    setupStore.write(actions.reduce(setupReducer, initialSetupState()));
  });
}

function brownfield(extra: SetupAction[] = []): SetupAction[] {
  return [
    {
      type:       "select_repository",
      repository: { slug: "acme/app", defaultBranch: "main", emptyHint: false, private: true },
      branch:     "",
    },
    { type: "analysis_started", id: "a1" },
    { type: "analysis_finished", analysis: analysis() },
    ...extra,
  ];
}

const THROUGH_REVIEW: SetupAction[] = [
  { type: "complete_step", step: "analysis" },
  { type: "complete_step", step: "options" },
  { type: "complete_step", step: "commands" },
];

function Page() {
  const params = useParams();
  return <RepositorySetup params={params} />;
}

function render(path: string) {
  let renderer: TestRenderer.ReactTestRenderer | undefined;
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/repositories/setup/:step" element={<Page />} />
          <Route path="/repositories/setup" element={<Page />} />
          <Route path="*" element={<div>elsewhere</div>} />
        </Routes>
      </MemoryRouter>,
    );
  });
  renderers.push(renderer!);
  return renderer!;
}

function text(renderer: TestRenderer.ReactTestRenderer): string {
  const walk = (node: ReturnType<TestRenderer.ReactTestRenderer["toJSON"]>): string => {
    if (node == null || typeof node === "boolean") return "";
    if (typeof node === "string" || typeof node === "number") return String(node);
    if (Array.isArray(node)) return node.map(walk).join("");
    return node.children?.map(walk).join("") ?? "";
  };
  return walk(renderer.toJSON());
}

function submitButton(renderer: TestRenderer.ReactTestRenderer) {
  return renderer.root.findAll(
    (node) => node.type === "button" && node.props.type === "submit",
  )[0];
}

async function submit(renderer: TestRenderer.ReactTestRenderer) {
  const form = renderer.root.findByType("form");
  await act(async () => {
    await form.props.onSubmit({ preventDefault() {} });
  });
}

function instanceText(node: TestRenderer.ReactTestInstance | string): string {
  if (typeof node === "string") return node;
  return node.children.map(instanceText).join("");
}

function buttonWithText(renderer: TestRenderer.ReactTestRenderer, label: string) {
  return renderer.root.find(
    (node) => node.type === "button" && instanceText(node).includes(label),
  );
}

beforeEach(() => {
  teardown = setupReactTestEnv();
  setupStore.clear();
  previewFor = () => preview();
  previewError = null;
  analysisOptions = {};
  startCalls.length = 0;
  applyCalls.length = 0;
  applyImpl = async () => ({});
  nextAnalysisId = 1;
});

afterEach(() => {
  for (const renderer of renderers.splice(0)) {
    act(() => renderer.unmount());
  }
  teardown?.();
});

describe("repository setup wizard", () => {
  test("an unreachable step redirects to the first incomplete one", () => {
    seed(brownfield());
    const renderer = render("/repositories/setup/review");
    expect(text(renderer)).toContain("Repository analysis");
  });

  test("the minimal pack goes from workflows straight to review", async () => {
    seed(brownfield([
      { type: "complete_step", step: "analysis" },
      { type: "set_pack", pack: "minimal" },
    ]));
    const renderer = render("/repositories/setup/options");
    expect(text(renderer)).not.toContain("Commands");
    await submit(renderer);
    expect(text(renderer)).toContain("Review the files");
  });

  test("the changelog question offers the repository and needs a path in it", async () => {
    const requests: ProjectSetupPreviewRequest[] = [];
    previewFor = (request) => {
      requests.push(request);
      return preview();
    };
    seed(brownfield([{ type: "complete_step", step: "analysis" }]));
    const renderer = render("/repositories/setup/options");
    const paths = () =>
      renderer.root.findAll((node) => node.type === "input" && node.props.type === "text");
    expect(text(renderer)).toContain("GitHub Releases only");
    expect(paths()).toHaveLength(0);

    act(() => setupStore.write(
      setupReducer(setupStore.read(), { type: "set_changelog_path", path: "CHANGELOG.md" }),
    ));
    act(() => paths()[0].props.onChange({ target: { value: "../CHANGELOG.md" } }));
    expect(text(renderer)).toContain("inside the repository");
    await submit(renderer);
    expect(text(renderer)).not.toContain("Review the files");

    act(() => paths()[0].props.onChange({ target: { value: "docs/{version}.md" } }));
    await submit(renderer);
    expect(setupStore.read().completed).toContain("options");
    act(() => setupStore.write(
      setupReducer(setupStore.read(), { type: "complete_step", step: "commands" }),
    ));
    render("/repositories/setup/review");
    expect(requests.at(-1)?.changelog_path).toBe("docs/{version}.md");
  });

  test("command edits are sent as overrides in the review request", () => {
    const requests: ProjectSetupPreviewRequest[] = [];
    previewFor = (request) => {
      requests.push(request);
      return preview();
    };
    seed(brownfield([
      { type: "edit_command", key: ".|rust|test", run: "cargo nextest run" },
      ...THROUGH_REVIEW,
    ]));
    render("/repositories/setup/review");
    expect(requests.some((request) => request.command_overrides?.length === 0)).toBe(true);
    expect(
      requests.some(
        (request) =>
          request.command_overrides?.[0]?.run === "cargo nextest run"
          && request.command_overrides[0].slot === "test",
      ),
    ).toBe(true);
  });

  test("review blocks apply on validation errors and shows an open setup pull request", () => {
    previewFor = () =>
      preview({
        diagnostics:              [
          {
            workflow:   "implement",
            diagnostic: { rule: "attractor.x", severity: "error", message: "bad graph" },
          },
        ],
        open_setup_pull_requests: [
          { number: 3, html_url: "https://github.com/acme/app/pull/3", title: "Set up Fabro", branch: "fabro/project-setup" },
        ],
      });
    seed(brownfield(THROUGH_REVIEW));
    const renderer = render("/repositories/setup/review");
    const content = text(renderer);
    expect(content).toContain("did not validate");
    expect(content).toContain("bad graph");
    expect(content).toContain("#3 Set up Fabro");
    return submit(renderer).then(() => {
      expect(text(renderer)).toContain("Review the files");
    });
  });

  test("an empty repository picks a stack and confirms the commit to its default branch", async () => {
    seed([
      {
        type:       "select_repository",
        repository: { slug: "acme/new", defaultBranch: "main", emptyHint: true, private: true },
        branch:     "",
      },
      { type: "analysis_started", id: "a1" },
      {
        type:     "analysis_finished",
        analysis: analysis({ repository: "acme/new", empty: true, head_sha: null, profile: null }),
      },
    ]);
    const analysisPage = render("/repositories/setup/analysis");
    expect(text(analysisPage)).toContain("This repository is empty");
    act(() => buttonWithText(analysisPage, "Rust").props.onClick());
    expect(setupStore.read().stack).toBe("rust");

    previewFor = () => preview({ repository: "acme/new", mode: "initial_commit", head_sha: null });
    applyImpl = async () => ({
      mode:       "initial_commit",
      repository: "acme/new",
      branch:     "main",
      commit_sha: "0123456789abcdef",
      files:      [".fabro/project.toml"],
    });
    seed([
      {
        type:       "select_repository",
        repository: { slug: "acme/new", defaultBranch: "main", emptyHint: true, private: true },
        branch:     "",
      },
      { type: "analysis_started", id: "a1" },
      {
        type:     "analysis_finished",
        analysis: analysis({ repository: "acme/new", empty: true, head_sha: null, profile: null }),
      },
      { type: "set_stack", stack: "rust" },
      ...THROUGH_REVIEW,
      { type: "complete_step", step: "review" },
    ]);
    const applyPage = render("/repositories/setup/apply");
    expect(text(applyPage)).toContain("Commit to main");
    await submit(applyPage);
    expect(applyCalls).toHaveLength(0);
    expect(text(applyPage)).toContain("Commit to main?");
    await act(async () => {
      await applyPage.root
        .find((node) => node.props["data-confirm"] === "true")
        .props.onClick();
    });
    expect(applyCalls).toHaveLength(1);
    expect((applyCalls[0] as { mode: string }).mode).toBe("initial_commit");
    expect((applyCalls[0] as { stack: string }).stack).toBe("rust");
    expect(text(applyPage)).toContain("Files committed");
  });

  test("a conflict at apply explains and offers to analyze again", async () => {
    applyImpl = async () => {
      throw new FakeApiError(409, "The branch moved since it was analyzed.", "head_moved");
    };
    seed(brownfield([...THROUGH_REVIEW, { type: "complete_step", step: "review" }]));
    const renderer = render("/repositories/setup/apply");
    expect(text(renderer)).toContain("Open pull request");
    await submit(renderer);
    expect(text(renderer)).toContain("The branch moved since it was analyzed.");
    await act(async () => {
      await buttonWithText(renderer, "Analyze again").props.onClick();
    });
    expect(startCalls).toHaveLength(1);
    expect(setupStore.read().analysisId).toBe("restart-1");
    expect(text(renderer)).toContain("Repository analysis");
  });

  test("a lost analysis is restarted once, then reported", async () => {
    seed([
      {
        type:       "select_repository",
        repository: { slug: "acme/app", defaultBranch: "main", emptyHint: false, private: true },
        branch:     "",
      },
      { type: "analysis_started", id: "a1" },
    ]);
    const renderer = render("/repositories/setup/analysis");
    expect(text(renderer)).toContain("Analyzing");
    await act(async () => {
      analysisOptions.onLost?.();
    });
    expect(startCalls).toHaveLength(1);
    expect(setupStore.read().analysisId).toBe("restart-1");
    expect(setupStore.read().analysisRestarts).toBe(1);
    await act(async () => {
      analysisOptions.onLost?.();
    });
    expect(startCalls).toHaveLength(1);
    expect(text(renderer)).toContain("lost track of the analysis");
    expect(submitButton(renderer)).toBeDefined();
  });
});
