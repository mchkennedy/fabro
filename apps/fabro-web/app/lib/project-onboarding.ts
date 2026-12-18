// State of the project onboarding wizard: a pure reducer, the step guards
// derived from it, and a sessionStorage-backed store read through
// useSyncExternalStore, in the manner of `project-setup.ts`.

export const ONBOARDING_BASE_PATH = "/projects/new";

export const ONBOARDING_STEPS = [
  { id: "repository", label: "Repository" },
  { id: "workflows", label: "Workflows" },
  { id: "github", label: "GitHub" },
  { id: "slack", label: "Slack" },
  { id: "agents", label: "Coding agents" },
  { id: "done", label: "Done" },
] as const;

export type OnboardingStepId = (typeof ONBOARDING_STEPS)[number]["id"];

/** Steps a person may skip; the others must be completed. */
export const SKIPPABLE_STEPS: ReadonlySet<OnboardingStepId> = new Set(["slack", "agents"]);

export interface OnboardingRepository {
  slug:          string;
  defaultBranch: string;
  private:       boolean;
  emptyHint:     boolean;
}

export interface OnboardingState {
  repository:    OnboardingRepository | null;
  environmentId: string | null;
  /** Set once step 2 creates the project; later steps act on it. */
  projectId:     string | null;
  completed:     OnboardingStepId[];
  skipped:       OnboardingStepId[];
}

export type OnboardingAction =
  | { type: "select_repository"; repository: OnboardingRepository }
  | { type: "set_environment"; id: string }
  | { type: "project_created"; id: string }
  | { type: "complete"; step: OnboardingStepId }
  | { type: "skip"; step: OnboardingStepId };

export function initialOnboardingState(): OnboardingState {
  return {
    repository:    null,
    environmentId: null,
    projectId:     null,
    completed:     [],
    skipped:       [],
  };
}

function addOnce(steps: OnboardingStepId[], step: OnboardingStepId): OnboardingStepId[] {
  return steps.includes(step) ? steps : [...steps, step];
}

export function onboardingReducer(
  state: OnboardingState,
  action: OnboardingAction,
): OnboardingState {
  switch (action.type) {
    case "select_repository":
      // A different repository after the project exists would orphan it:
      // the project is fixed once created.
      if (state.projectId) return state;
      return {
        ...state,
        repository: action.repository,
        completed:  addOnce([], "repository"),
      };
    case "set_environment":
      if (state.projectId) return state;
      return { ...state, environmentId: action.id };
    case "project_created":
      return { ...state, projectId: action.id };
    case "complete":
      return {
        ...state,
        completed: addOnce(state.completed, action.step),
        skipped:   state.skipped.filter((step) => step !== action.step),
      };
    case "skip":
      if (!SKIPPABLE_STEPS.has(action.step)) return state;
      return {
        ...state,
        completed: addOnce(state.completed, action.step),
        skipped:   addOnce(state.skipped, action.step),
      };
  }
}

function isReachable(state: OnboardingState, step: OnboardingStepId): boolean {
  switch (step) {
    case "repository":
      return state.projectId === null;
    case "workflows":
      return state.repository !== null;
    case "github":
    case "slack":
    case "agents":
    case "done":
      return state.projectId !== null;
  }
}

function isStepId(value: string | undefined): value is OnboardingStepId {
  return ONBOARDING_STEPS.some((step) => step.id === value);
}

/**
 * The step to show for a requested one: the request when it is reachable,
 * otherwise the first step not yet completed that is.
 */
export function resolveOnboardingStep(
  state: OnboardingState,
  requested: string | undefined,
): OnboardingStepId {
  if (isStepId(requested) && isReachable(state, requested)) return requested;
  const next = ONBOARDING_STEPS.find(
    (step) => isReachable(state, step.id) && !state.completed.includes(step.id),
  );
  return next?.id ?? (state.projectId ? "done" : "repository");
}

export function nextOnboardingStep(step: OnboardingStepId): OnboardingStepId {
  const index = ONBOARDING_STEPS.findIndex((candidate) => candidate.id === step);
  return ONBOARDING_STEPS[Math.min(index + 1, ONBOARDING_STEPS.length - 1)].id;
}

export function previousOnboardingStep(
  state: OnboardingState,
  step: OnboardingStepId,
): OnboardingStepId | null {
  const index = ONBOARDING_STEPS.findIndex((candidate) => candidate.id === step);
  for (let i = index - 1; i >= 0; i -= 1) {
    const candidate = ONBOARDING_STEPS[i].id;
    if (isReachable(state, candidate)) return candidate;
  }
  return null;
}

export function onboardingHref(step: OnboardingStepId): string {
  return `${ONBOARDING_BASE_PATH}/${step}`;
}

export function parseOnboardingState(value: string | null): OnboardingState {
  if (!value) return initialOnboardingState();
  try {
    const parsed = JSON.parse(value) as Partial<OnboardingState>;
    const steps = (list: unknown): OnboardingStepId[] =>
      Array.isArray(list) ? list.filter((step): step is OnboardingStepId => isStepId(step)) : [];
    return {
      repository:    parsed.repository ?? null,
      environmentId: typeof parsed.environmentId === "string" ? parsed.environmentId : null,
      projectId:     typeof parsed.projectId === "string" ? parsed.projectId : null,
      completed:     steps(parsed.completed),
      skipped:       steps(parsed.skipped),
    };
  } catch {
    return initialOnboardingState();
  }
}

const STORAGE_KEY = "fabro.project-onboarding.v1";
const listeners = new Set<() => void>();
let memoryValue: string | null = null;
// Set once sessionStorage refuses a write (quota, private mode).
let memoryOnly = false;

function storage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.sessionStorage;
  } catch {
    return null;
  }
}

/** The wizard state, kept in sessionStorage for the tab's lifetime. */
export const onboardingStore = {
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
  read(): OnboardingState {
    return parseOnboardingState(onboardingStore.getSnapshot());
  },
  write(state: OnboardingState): void {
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
  /**
   * Drops the wizard state when it belongs to `projectId`: a deleted project
   * must not leave the wizard resuming on it.
   */
  forgetProject(projectId: string): void {
    if (onboardingStore.read().projectId === projectId) onboardingStore.clear();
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
