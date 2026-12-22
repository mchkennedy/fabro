import { describe, expect, test } from "bun:test";
import type { ProjectProfile, ProjectSetupAnalysis } from "@qltysh/fabro-api-client";

import {
  baseRequest,
  changelogMode,
  changelogPathProblem,
  commandKey,
  commandOverrides,
  commandTextProblem,
  initialSetupState,
  parseSetupState,
  previewRequest,
  resolveStep,
  setupMode,
  setupReducer,
  visibleSteps,
  type SetupAction,
  type SetupState,
} from "./project-setup";

const REPOSITORY = {
  slug:          "acme/app",
  defaultBranch: "main",
  emptyHint:     false,
  private:       true,
};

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
          format_check: { run: "cargo fmt --check", source: "ecosystem_default", evidence: "Cargo.toml", confidence: "high" },
          build:        null,
          lint:         null,
          typecheck:    null,
          test:         { run: "cargo test", source: "ecosystem_default", evidence: "Cargo.toml", confidence: "high" },
        },
      },
    ],
    repo: {
      github_remote:      true,
      default_branch:     "main",
      agent_docs:         [],
      private_registries: [],
    },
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

function run(...actions: SetupAction[]): SetupState {
  return actions.reduce(setupReducer, initialSetupState());
}

const ANALYZED: SetupAction[] = [
  { type: "select_repository", repository: REPOSITORY, branch: "" },
  { type: "analysis_started", id: "a1" },
  { type: "analysis_finished", analysis: analysis() },
];

describe("setup reducer", () => {
  test("choosing a repository resets everything chosen for the previous one", () => {
    const state = run(
      ...ANALYZED,
      { type: "set_pack", pack: "minimal" },
      { type: "complete_step", step: "analysis" },
      { type: "select_repository", repository: { ...REPOSITORY, slug: "acme/other" }, branch: "dev" },
    );
    expect(state.repository?.slug).toBe("acme/other");
    expect(state.branch).toBe("dev");
    expect(state.pack).toBe("sdlc");
    expect(state.completed).toEqual([]);
    expect(state.analysisId).toBeNull();
  });

  test("a finished analysis for another id is ignored", () => {
    const state = run(
      { type: "select_repository", repository: REPOSITORY, branch: "" },
      { type: "analysis_started", id: "a2" },
      { type: "analysis_finished", analysis: analysis({ id: "a1" }) },
    );
    expect(state.analysis).toBeNull();
  });

  test("an empty repository starts on the generic stack and commits directly", () => {
    const state = run(
      { type: "select_repository", repository: { ...REPOSITORY, emptyHint: true }, branch: "" },
      { type: "analysis_started", id: "a1" },
      { type: "analysis_finished", analysis: analysis({ empty: true, head_sha: null, profile: null }) },
    );
    expect(state.stack).toBe("generic");
    expect(setupMode(state)).toBe("initial_commit");
  });

  test("changing an earlier choice reopens the later steps", () => {
    const state = run(
      ...ANALYZED,
      { type: "complete_step", step: "analysis" },
      { type: "complete_step", step: "options" },
      { type: "complete_step", step: "commands" },
      { type: "set_pack", pack: "minimal" },
    );
    expect(state.completed).toEqual(["repository", "analysis"]);
  });

  test("a restarted analysis counts the restart", () => {
    const state = run(...ANALYZED, { type: "analysis_restarted", id: "a9" });
    expect(state.analysisId).toBe("a9");
    expect(state.analysisRestarts).toBe(1);
    expect(state.analysis).toBeNull();
  });

  test("start over clears the state and storage round-trips it", () => {
    const state = run(...ANALYZED);
    expect(parseSetupState(JSON.stringify(state))).toEqual(state);
    expect(run(...ANALYZED, { type: "start_over" })).toEqual(initialSetupState());
    expect(parseSetupState("not json")).toEqual(initialSetupState());
  });
});

describe("stored state", () => {
  test("a new analysis drops the stack and edits chosen for the old one", () => {
    let state = setupReducer(initialSetupState(), {
      type: "select_repository", repository: REPOSITORY, branch: "",
    });
    state = setupReducer(state, { type: "analysis_started", id: "a1" });
    state = setupReducer(state, { type: "set_stack", stack: "rust" });
    state = setupReducer(state, { type: "edit_command", key: ".|rust|test", run: "x" });
    state = setupReducer(state, { type: "analysis_started", id: "a2" });
    expect(state.stack).toBeNull();
    expect(state.commandEdits).toEqual({});
  });

  test("stored state of the wrong shape falls back field by field", () => {
    const state = parseSetupState(
      JSON.stringify({
        completed:    null,
        gates:        { spec: "always" },
        commandEdits: { a: 1 },
        pack:         "other",
        repository:   "acme/app",
        branch:       "main",
      }),
    );
    expect(state).toEqual({ ...initialSetupState(), branch: "main" });
    expect(parseSetupState("[1]")).toEqual(initialSetupState());
    expect(parseSetupState("{nope")).toEqual(initialSetupState());
  });
});

describe("changes after applying", () => {
  test("changing a choice drops the earlier result", () => {
    const applied: SetupState = {
      ...initialSetupState(),
      repository: REPOSITORY,
      result: {
        mode: "pull_request", repository: "acme/app", branch: "fabro/project-setup",
        commit_sha: "abc", files: ["AGENTS.md"], pull_request: null,
      },
    };
    const actions: SetupAction[] = [
      { type: "set_pack", pack: "minimal" },
      { type: "set_gates", gates: { spec: "off", architecture: "off", pre_pr: "off" } },
      { type: "edit_command", key: ".|rust|test", run: "x" },
      { type: "set_overwrite", overwrite: true },
      { type: "set_stack", stack: "go" },
    ];
    for (const action of actions) {
      expect(setupReducer(applied, action).result).toBeNull();
    }
  });

  test("resetting a command removes only that edit", () => {
    let state = setupReducer(initialSetupState(), { type: "edit_command", key: "a", run: "1" });
    state = setupReducer(state, { type: "edit_command", key: "b", run: "2" });
    state = setupReducer(state, { type: "reset_command", key: "a" });
    expect(state.commandEdits).toEqual({ b: "2" });
  });
});

describe("step guards", () => {
  test("a step that cannot be reached redirects to the earliest incomplete one", () => {
    expect(resolveStep(initialSetupState(), "review")).toBe("repository");
    const analyzed = run(...ANALYZED);
    expect(resolveStep(analyzed, "review")).toBe("analysis");
    expect(resolveStep(analyzed, undefined)).toBe("analysis");
    const optioned = run(
      ...ANALYZED,
      { type: "complete_step", step: "analysis" },
      { type: "complete_step", step: "options" },
    );
    expect(resolveStep(optioned, "apply")).toBe("commands");
    expect(resolveStep(optioned, "options")).toBe("options");
  });

  test("the minimal pack skips the commands step", () => {
    const state = run(
      ...ANALYZED,
      { type: "set_pack", pack: "minimal" },
      { type: "complete_step", step: "analysis" },
      { type: "complete_step", step: "options" },
    );
    expect(visibleSteps(state).map((step) => step.id)).not.toContain("commands");
    expect(resolveStep(state, "commands")).toBe("review");
    expect(resolveStep(state, "review")).toBe("review");
  });
});

describe("command overrides", () => {
  test("only edits that differ from the detected commands become overrides", () => {
    const base = profile();
    const rust = base.ecosystems[0];
    const overrides = commandOverrides(base, {
      [commandKey(rust, "test")]:         " cargo nextest run ",
      [commandKey(rust, "format_check")]: "cargo fmt --check",
      [commandKey(rust, "lint")]:         "cargo clippy",
      [commandKey(rust, "build")]:        "",
    });
    expect(overrides).toEqual([
      { root: ".", kind: "rust", slot: "lint", run: "cargo clippy" },
      { root: ".", kind: "rust", slot: "test", run: "cargo nextest run" },
    ]);
    expect(
      commandOverrides(base, { [commandKey(rust, "test")]: "" }),
    ).toEqual([{ root: ".", kind: "rust", slot: "test", run: "" }]);
  });

  test("the request carries overrides and never a profile or files", () => {
    const state = run(
      ...ANALYZED,
      { type: "edit_command", key: commandKey(profile().ecosystems[0], "test"), run: "make test" },
    );
    const request = previewRequest(state, profile());
    expect(request?.command_overrides).toEqual([
      { root: ".", kind: "rust", slot: "test", run: "make test" },
    ]);
    expect(request?.head_sha).toBe("abc");
    expect(Object.keys(request ?? {})).not.toContain("profile");
    expect(Object.keys(request ?? {})).not.toContain("files");
    expect(baseRequest(state)?.command_overrides).toEqual([]);
    const minimal = setupReducer(state, { type: "set_pack", pack: "minimal" });
    expect(previewRequest(minimal, profile())?.command_overrides).toEqual([]);
  });

  test("the changelog stays in the GitHub Releases unless a path is chosen", () => {
    const state = run(...ANALYZED);
    expect(changelogMode(state.changelogPath)).toBe("releases");
    expect(baseRequest(state)?.changelog_path).toBeNull();
    const kept = setupReducer(state, { type: "set_changelog_path", path: " docs/{version}.md " });
    expect(changelogMode(kept.changelogPath)).toBe("files");
    expect(baseRequest(kept)?.changelog_path).toBe("docs/{version}.md");
    expect(parseSetupState(JSON.stringify(kept)).changelogPath).toBe(" docs/{version}.md ");
    // The hello workflow releases nothing.
    const minimal = setupReducer(kept, { type: "set_pack", pack: "minimal" });
    expect(baseRequest(minimal)?.changelog_path).toBeNull();
  });

  test("a changelog path the server would refuse is flagged before it is sent", () => {
    for (const path of [null, "CHANGELOG.md", "docs/changelog/{date}.mdx", "a b/{version}.md"]) {
      expect(changelogPathProblem(path)).toBeNull();
    }
    for (const path of ["", " ", "/etc/x", "../x.md", "docs/", ".git/x", "a\"b", "a\\b", "{name}.md"]) {
      expect(changelogPathProblem(path)).not.toBeNull();
    }
  });

  test("text the server would refuse is flagged before it is sent", () => {
    expect(commandTextProblem("cargo test")).toBeNull();
    expect(commandTextProblem("cargo test\n[evil]")).not.toBeNull();
    expect(commandTextProblem("echo {{ inputs.x }}")).not.toBeNull();
    expect(commandTextProblem("x".repeat(2001))).not.toBeNull();
  });
});
