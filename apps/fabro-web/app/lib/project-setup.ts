// State of the repository setup wizard: a pure reducer, the step guards
// derived from it, the conversion of command edits into overrides, and a
// sessionStorage-backed store read through useSyncExternalStore.

import type {
  ProjectCommandOverride,
  ProjectCommandSlot,
  ProjectEcosystem,
  ProjectGates,
  ProjectPullRequests,
  ProjectPack,
  ProjectProfile,
  ProjectSetupAnalysis,
  ProjectSetupApplyResult,
  ProjectSetupMode,
  ProjectSetupPreviewRequest,
  ProjectStack,
} from "@qltysh/fabro-api-client";

export const SETUP_BASE_PATH = "/repositories/setup";

export const SETUP_STEPS = [
  { id: "repository", label: "Repository" },
  { id: "analysis", label: "Analysis" },
  { id: "options", label: "Workflows" },
  { id: "commands", label: "Commands" },
  { id: "review", label: "Review" },
  { id: "apply", label: "Apply" },
] as const;

export type SetupStepId = (typeof SETUP_STEPS)[number]["id"];

export const EDITABLE_SLOTS: ReadonlyArray<{ slot: ProjectCommandSlot; label: string }> = [
  { slot: "setup", label: "Setup" },
  { slot: "format_check", label: "Format check" },
  { slot: "build", label: "Build" },
  { slot: "lint", label: "Lint" },
  { slot: "typecheck", label: "Typecheck" },
  { slot: "test", label: "Test" },
];

export const DEFAULT_GATES: ProjectGates = {
  spec:         "required",
  architecture: "optional",
  pre_pr:       "off",
};

/** Where the changelog can be kept beside the GitHub Releases, with the path to start from. */
export const CHANGELOG_MODES = [
  { id: "releases", label: "GitHub Releases only", path: null },
  { id: "file", label: "One file in the repository", path: "CHANGELOG.md" },
  { id: "files", label: "A file for each release", path: "docs/changelog/{version}.md" },
] as const;

export type ChangelogMode = (typeof CHANGELOG_MODES)[number]["id"];

/** How each workflow leaves the pull request it opens, unless told otherwise. */
export const DEFAULT_PULL_REQUESTS: ProjectPullRequests = "auto_merge";

export interface SelectedRepository {
  slug:          string;
  defaultBranch: string;
  emptyHint:     boolean;
  private:       boolean;
}

export interface SetupState {
  repository:       SelectedRepository | null;
  /** The branch to analyze; empty for the default branch. */
  branch:           string;
  analysisId:       string | null;
  /** How many times a lost analysis was started again. */
  analysisRestarts: number;
  analysis:         ProjectSetupAnalysis | null;
  stack:            ProjectStack | null;
  pack:             ProjectPack;
  gates:            ProjectGates;
  pullRequests:     ProjectPullRequests;
  /** Where the changelog is also kept; null keeps it in the GitHub Releases alone. */
  changelogPath:    string | null;
  /** Edited command text by `commandKey`. */
  commandEdits:     Record<string, string>;
  overwrite:        boolean;
  completed:        SetupStepId[];
  result:           ProjectSetupApplyResult | null;
}

export type SetupAction =
  | { type: "select_repository"; repository: SelectedRepository; branch: string }
  | { type: "analysis_started"; id: string }
  | { type: "analysis_restarted"; id: string }
  | { type: "analysis_finished"; analysis: ProjectSetupAnalysis }
  | { type: "set_stack"; stack: ProjectStack | null }
  | { type: "set_pack"; pack: ProjectPack }
  | { type: "set_gates"; gates: ProjectGates }
  | { type: "set_pull_requests"; pullRequests: ProjectPullRequests }
  | { type: "set_changelog_path"; path: string | null }
  | { type: "edit_command"; key: string; run: string }
  | { type: "reset_command"; key: string }
  | { type: "set_overwrite"; overwrite: boolean }
  | { type: "complete_step"; step: SetupStepId }
  | { type: "applied"; result: ProjectSetupApplyResult }
  | { type: "start_over" };

export function initialSetupState(): SetupState {
  return {
    repository:       null,
    branch:           "",
    analysisId:       null,
    analysisRestarts: 0,
    analysis:         null,
    stack:            null,
    pack:             "sdlc",
    gates:            DEFAULT_GATES,
    pullRequests:     DEFAULT_PULL_REQUESTS,
    changelogPath:    null,
    commandEdits:     {},
    overwrite:        false,
    completed:        [],
    result:           null,
  };
}

const STEP_ORDER: ReadonlyArray<SetupStepId> = SETUP_STEPS.map((step) => step.id);

/** Drop the completion of `step` and every step after it. */
function uncompleteFrom(completed: SetupStepId[], step: SetupStepId): SetupStepId[] {
  const index = STEP_ORDER.indexOf(step);
  return completed.filter((id) => STEP_ORDER.indexOf(id) < index);
}

export function setupReducer(state: SetupState, action: SetupAction): SetupState {
  switch (action.type) {
    case "select_repository":
      return {
        ...initialSetupState(),
        repository: action.repository,
        branch:     action.branch,
      };
    case "analysis_started":
      return {
        ...state,
        analysisId:       action.id,
        analysisRestarts: 0,
        analysis:         null,
        // A new analysis may find a different repository (an empty one that
        // gained code), so choices made for the old one do not carry over.
        stack:            null,
        commandEdits:     {},
        completed:        ["repository"],
        result:           null,
      };
    case "analysis_restarted":
      return {
        ...state,
        analysisId:       action.id,
        analysisRestarts: state.analysisRestarts + 1,
        analysis:         null,
      };
    case "analysis_finished": {
      if (action.analysis.id !== state.analysisId) return state;
      const empty = action.analysis.empty === true;
      const detected = (action.analysis.profile?.ecosystems.length ?? 0) > 0;
      // An empty repository or one with nothing detected starts on the
      // generic stack; a detected one starts on its own commands.
      const stack = empty || !detected ? (state.stack ?? "generic") : state.stack;
      return { ...state, analysis: action.analysis, stack };
    }
    case "set_stack":
      return {
        ...state,
        result:       null,
        stack:        action.stack,
        commandEdits: {},
        completed:    uncompleteFrom(state.completed, "analysis"),
      };
    case "set_pack":
      return {
        ...state,
        result:       null,
        pack:      action.pack,
        completed: uncompleteFrom(state.completed, "options"),
      };
    case "set_gates":
      return {
        ...state,
        result:       null,
        gates:     action.gates,
        completed: uncompleteFrom(state.completed, "options"),
      };
    case "set_pull_requests":
      return {
        ...state,
        result:       null,
        pullRequests: action.pullRequests,
        completed:    uncompleteFrom(state.completed, "options"),
      };
    case "set_changelog_path":
      return {
        ...state,
        result:        null,
        changelogPath: action.path,
        completed:     uncompleteFrom(state.completed, "options"),
      };
    case "edit_command":
      return {
        ...state,
        result:       null,
        commandEdits: { ...state.commandEdits, [action.key]: action.run },
        completed:    uncompleteFrom(state.completed, "commands"),
      };
    case "reset_command": {
      const { [action.key]: _dropped, ...commandEdits } = state.commandEdits;
      return {
        ...state,
        result:    null,
        commandEdits,
        completed: uncompleteFrom(state.completed, "commands"),
      };
    }
    case "set_overwrite":
      return {
        ...state,
        result:       null,
        overwrite: action.overwrite,
        completed: uncompleteFrom(state.completed, "review"),
      };
    case "complete_step":
      return state.completed.includes(action.step)
        ? state
        : { ...state, completed: [...state.completed, action.step] };
    case "applied":
      return { ...state, result: action.result, completed: [...STEP_ORDER] };
    case "start_over":
      return initialSetupState();
  }
}

/** Whether a step applies to the current choices. */
export function isStepSkipped(state: SetupState, step: SetupStepId): boolean {
  return step === "commands" && state.pack === "minimal";
}

/** The steps shown in the stepper. */
export function visibleSteps(state: SetupState) {
  return SETUP_STEPS.filter((step) => !isStepSkipped(state, step.id)).map((step) => ({
    ...step,
    href: `${SETUP_BASE_PATH}/${step.id}`,
  }));
}

/** Whether every step before `step` that applies is complete. */
function isReachable(state: SetupState, step: SetupStepId): boolean {
  if (step === "analysis") return state.repository !== null && state.analysisId !== null;
  const index = STEP_ORDER.indexOf(step);
  return STEP_ORDER.slice(0, index).every(
    (id) => isStepSkipped(state, id) || state.completed.includes(id),
  );
}

/**
 * The step to show for a requested URL step: the request when it can be
 * reached, otherwise the earliest incomplete step.
 */
export function resolveStep(state: SetupState, requested: string | undefined): SetupStepId {
  const wanted = STEP_ORDER.find((id) => id === requested);
  if (wanted && !isStepSkipped(state, wanted) && isReachable(state, wanted)) {
    return wanted;
  }
  for (const id of STEP_ORDER) {
    if (isStepSkipped(state, id)) continue;
    if (!state.completed.includes(id) && isReachable(state, id)) return id;
    if (!isReachable(state, id)) break;
  }
  const reachable = STEP_ORDER.filter(
    (id) => !isStepSkipped(state, id) && isReachable(state, id),
  );
  return reachable[reachable.length - 1] ?? "repository";
}

/** The step after `step` that applies. */
export function nextStep(state: SetupState, step: SetupStepId): SetupStepId {
  const index = STEP_ORDER.indexOf(step);
  return (
    STEP_ORDER.slice(index + 1).find((id) => !isStepSkipped(state, id)) ?? "apply"
  );
}

/** The step before `step` that applies. */
export function previousStep(state: SetupState, step: SetupStepId): SetupStepId | null {
  const index = STEP_ORDER.indexOf(step);
  return (
    STEP_ORDER.slice(0, index)
      .reverse()
      .find((id) => !isStepSkipped(state, id)) ?? null
  );
}

export function stepHref(step: SetupStepId): string {
  return `${SETUP_BASE_PATH}/${step}`;
}

export function commandKey(
  ecosystem: Pick<ProjectEcosystem, "root" | "kind">,
  slot: ProjectCommandSlot,
): string {
  return `${ecosystem.root}|${ecosystem.kind}|${slot}`;
}

/**
 * The overrides for the edits that differ from the base profile's commands.
 * An emptied command is an override with empty text, which removes it.
 */
export function commandOverrides(
  base: ProjectProfile | null | undefined,
  edits: Record<string, string>,
): ProjectCommandOverride[] {
  if (!base) return [];
  const overrides: ProjectCommandOverride[] = [];
  for (const ecosystem of base.ecosystems) {
    for (const { slot } of EDITABLE_SLOTS) {
      const key = commandKey(ecosystem, slot);
      if (!(key in edits)) continue;
      const edited = edits[key].trim();
      const current = ecosystem.commands[slot]?.run ?? "";
      if (edited === current.trim()) continue;
      overrides.push({ root: ecosystem.root, kind: ecosystem.kind, slot, run: edited });
    }
  }
  return overrides;
}

/** Why an edited command would be refused, matching the server's rules. */
export function commandTextProblem(text: string): string | null {
  if (text.length > 2000) return "Keep the command under 2,000 characters.";
  if (/[\u0000-\u001f\u007f]/.test(text)) return "Use a single line without control characters.";
  if (/\{\{|\{%|\{#/.test(text)) return "Template syntax such as {{ is not allowed.";
  return null;
}

/** A path with a placeholder in it names a file for each release. */
export function changelogMode(path: string | null): ChangelogMode {
  if (path === null) return "releases";
  return path.includes("{") ? "files" : "file";
}

/** Why a changelog path would be refused, matching the server's rules. */
export function changelogPathProblem(path: string | null): string | null {
  if (path === null) return null;
  const trimmed = path.trim();
  if (!trimmed) return "Enter the path of the changelog.";
  if (/[{}]/.test(trimmed.replaceAll("{date}", "").replaceAll("{version}", ""))) {
    return "The only placeholders are {date} and {version}.";
  }
  const outside = trimmed
    .split("/")
    .some((part) => ["", ".", "..", ".git"].includes(part.toLowerCase()));
  if (outside || /["\\\u0000-\u001f\u007f]/.test(trimmed)) {
    return "Enter the path of a file inside the repository, such as CHANGELOG.md.";
  }
  return null;
}

/** The mode the analysis implies. */
export function setupMode(state: SetupState): ProjectSetupMode {
  return state.analysis?.empty ? "initial_commit" : "pull_request";
}

/** The base request (no overrides) the commands step reads its profile from. */
export function baseRequest(state: SetupState): ProjectSetupPreviewRequest | null {
  if (!state.repository || !state.analysis || state.analysis.status !== "succeeded") {
    return null;
  }
  const detected = (state.analysis.profile?.ecosystems.length ?? 0) > 0;
  return {
    host:              "github",
    repository:        state.repository.slug,
    branch:            state.branch || null,
    head_sha:          state.analysis.head_sha ?? null,
    pack:              state.pack,
    // A detected repository keeps its own commands unless a stack is chosen
    // over them; generic means "no stack override" there.
    stack:             detected && state.stack === "generic" ? null : state.stack,
    gates:             state.gates,
    pull_requests:     state.pullRequests,
    changelog_path:    state.pack === "sdlc" ? state.changelogPath?.trim() || null : null,
    command_overrides: [],
    overwrite:         state.overwrite,
  };
}

/** The full request for preview and apply. */
export function previewRequest(
  state: SetupState,
  baseProfile: ProjectProfile | null | undefined,
): ProjectSetupPreviewRequest | null {
  const base = baseRequest(state);
  if (!base) return null;
  return {
    ...base,
    command_overrides:
      state.pack === "minimal" ? [] : commandOverrides(baseProfile, state.commandEdits),
  };
}

const STORAGE_KEY = "fabro.project-setup.v1";
const listeners = new Set<() => void>();
let memoryValue: string | null = null;
// Set once sessionStorage refuses a write (quota, private mode): from then
// on the state lives in memory, or every later change would be lost.
let memoryOnly = false;

function storage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.sessionStorage;
  } catch {
    return null;
  }
}

/** The wizard state, kept in sessionStorage for the tab's lifetime. */
export const setupStore = {
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  getSnapshot(): string | null {
    const store = storage();
    return store && !memoryOnly ? store.getItem(STORAGE_KEY) : memoryValue;
  },
  getServerSnapshot(): string | null {
    return null;
  },
  read(): SetupState {
    return parseSetupState(setupStore.getSnapshot());
  },
  write(state: SetupState): void {
    const value = JSON.stringify(state);
    const store = storage();
    memoryValue = value;
    if (store && !memoryOnly) {
      try {
        store.setItem(STORAGE_KEY, value);
      } catch {
        memoryOnly = true;
      }
    }
    for (const listener of listeners) listener();
  },
  clear(): void {
    try {
      storage()?.removeItem(STORAGE_KEY);
    } catch {
      memoryOnly = true;
    }
    memoryValue = null;
    for (const listener of listeners) listener();
  },
};

export function parseSetupState(raw: string | null): SetupState {
  if (!raw) return initialSetupState();
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!isRecord(parsed)) return initialSetupState();
    const initial = initialSetupState();
    const stored = parsed as Partial<SetupState>;
    // Stored state is only trusted field by field: anything of the wrong
    // shape falls back to its initial value instead of breaking a render.
    return {
      repository:
        isRecord(stored.repository) && typeof stored.repository.slug === "string"
          ? stored.repository
          : initial.repository,
      branch:           typeof stored.branch === "string" ? stored.branch : initial.branch,
      analysisId:       typeof stored.analysisId === "string" ? stored.analysisId : null,
      analysisRestarts:
        typeof stored.analysisRestarts === "number" ? stored.analysisRestarts : 0,
      analysis:
        isRecord(stored.analysis) && typeof stored.analysis.id === "string"
          ? stored.analysis
          : null,
      stack:            typeof stored.stack === "string" ? stored.stack : null,
      pack:             stored.pack === "minimal" ? "minimal" : "sdlc",
      gates:            isGates(stored.gates) ? stored.gates : initial.gates,
      pullRequests:     isPullRequests(stored.pullRequests)
        ? stored.pullRequests
        : initial.pullRequests,
      changelogPath:    typeof stored.changelogPath === "string" ? stored.changelogPath : null,
      commandEdits:     isStringRecord(stored.commandEdits) ? stored.commandEdits : {},
      overwrite:        stored.overwrite === true,
      completed:        Array.isArray(stored.completed)
        ? STEP_ORDER.filter((id) => (stored.completed as unknown[]).includes(id))
        : [],
      result:
        isRecord(stored.result) && Array.isArray(stored.result.files) ? stored.result : null,
    };
  } catch {
    return initialSetupState();
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringRecord(value: unknown): value is Record<string, string> {
  return isRecord(value) && Object.values(value).every((entry) => typeof entry === "string");
}

const GATE_POLICIES = ["off", "optional", "required"];

const PULL_REQUEST_MODES = ["auto_merge", "ready", "draft"];

function isPullRequests(value: unknown): value is ProjectPullRequests {
  return PULL_REQUEST_MODES.includes(value as string);
}

function isGates(value: unknown): value is ProjectGates {
  return (
    isRecord(value)
    && ["spec", "architecture", "pre_pr"].every((key) =>
      GATE_POLICIES.includes(value[key] as string),
    )
  );
}
