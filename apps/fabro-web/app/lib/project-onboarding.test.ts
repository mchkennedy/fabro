import { describe, expect, test } from "bun:test";

import {
  initialOnboardingState,
  nextOnboardingStep,
  onboardingReducer,
  onboardingStore,
  parseOnboardingState,
  previousOnboardingStep,
  resolveOnboardingStep,
  type OnboardingAction,
  type OnboardingState,
} from "./project-onboarding";

const repository = {
  slug: "acme/web-app",
  defaultBranch: "main",
  private: true,
  emptyHint: false,
};

function apply(...actions: OnboardingAction[]): OnboardingState {
  return actions.reduce(onboardingReducer, initialOnboardingState());
}

describe("project onboarding state", () => {
  test("a fresh wizard starts at the repository and cannot jump ahead", () => {
    const state = initialOnboardingState();
    expect(resolveOnboardingStep(state, undefined)).toBe("repository");
    expect(resolveOnboardingStep(state, "github")).toBe("repository");
    expect(resolveOnboardingStep(state, "nonsense")).toBe("repository");
  });

  test("picking a repository opens the workflows step", () => {
    const state = apply({ type: "select_repository", repository });
    expect(resolveOnboardingStep(state, undefined)).toBe("workflows");
    expect(resolveOnboardingStep(state, "workflows")).toBe("workflows");
    expect(resolveOnboardingStep(state, "slack")).toBe("workflows");
  });

  test("once the project exists the repository is fixed and later steps open", () => {
    const state = apply(
      { type: "select_repository", repository },
      { type: "project_created", id: "web-app" },
      { type: "select_repository", repository: { ...repository, slug: "acme/other" } },
      { type: "set_environment", id: "other" },
    );
    expect(state.repository?.slug).toBe("acme/web-app");
    expect(state.environmentId).toBeNull();
    expect(resolveOnboardingStep(state, "repository")).toBe("workflows");
    expect(resolveOnboardingStep(state, "slack")).toBe("slack");
    expect(previousOnboardingStep(state, "workflows")).toBeNull();
  });

  test("only Slack and coding agents can be skipped", () => {
    const state = apply(
      { type: "select_repository", repository },
      { type: "project_created", id: "web-app" },
      { type: "complete", step: "workflows" },
      { type: "skip", step: "github" },
      { type: "skip", step: "slack" },
    );
    expect(state.skipped).toEqual(["slack"]);
    expect(resolveOnboardingStep(state, undefined)).toBe("github");

    const done = [
      { type: "complete", step: "github" },
      { type: "skip", step: "agents" },
    ].reduce(
      (current, action) => onboardingReducer(current, action as OnboardingAction),
      state,
    );
    expect(resolveOnboardingStep(done, undefined)).toBe("done");
    expect(onboardingReducer(done, { type: "complete", step: "slack" }).skipped).toEqual(["agents"]);
  });

  test("steps advance in order and stop at done", () => {
    expect(nextOnboardingStep("workflows")).toBe("github");
    expect(nextOnboardingStep("agents")).toBe("done");
    expect(nextOnboardingStep("done")).toBe("done");
  });

  test("stored state survives a round trip and bad input resets it", () => {
    const state = apply(
      { type: "select_repository", repository },
      { type: "project_created", id: "web-app" },
    );
    expect(parseOnboardingState(JSON.stringify(state))).toEqual(state);
    expect(parseOnboardingState("{not json")).toEqual(initialOnboardingState());
    expect(
      parseOnboardingState(JSON.stringify({ completed: ["repository", "bogus"] })).completed,
    ).toEqual(["repository"]);
  });

  test("deleting the wizard's project drops its state; another project's does not", () => {
    const state = apply(
      { type: "select_repository", repository },
      { type: "project_created", id: "web-app" },
    );
    onboardingStore.write(state);
    onboardingStore.forgetProject("other");
    expect(onboardingStore.read()).toEqual(state);
    onboardingStore.forgetProject("web-app");
    expect(onboardingStore.read()).toEqual(initialOnboardingState());
  });
});
