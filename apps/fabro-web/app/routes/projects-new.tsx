import { useCallback, useMemo, useState, useSyncExternalStore } from "react";
import { Link, Navigate, useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { ArrowTopRightOnSquareIcon } from "@heroicons/react/16/solid";
import type { Project, ProjectIntegrations, RepoSummary } from "@qltysh/fabro-api-client";

import { ProjectEnvironmentSelect } from "../components/projects/environment-select";
import { GithubPanel } from "../components/projects/github-panel";
import { McpPanel } from "../components/projects/mcp-panel";
import { SlackPanel } from "../components/projects/slack-panel";
import { WorkflowsPanel } from "../components/projects/workflows-panel";
import { SlackWorkspaceForm } from "../components/slack-workspace-form";
import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { useToast } from "../components/toast";
import { ErrorMessage, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../components/ui";
import { Field } from "../components/wizard/field";
import { RepositoryBadges, RepositoryPicker } from "../components/wizard/repository-picker";
import { StepPanel } from "../components/wizard/step-panel";
import { Stepper } from "../components/wizard/stepper";
import { SummaryRow } from "../components/wizard/summary-row";
import { ApiError, apiData, projectsApi } from "../lib/api-client";
import { githubChecks } from "../lib/project-settings";
import {
  ONBOARDING_STEPS,
  nextOnboardingStep,
  onboardingHref,
  onboardingReducer,
  onboardingStore,
  parseOnboardingState,
  previousOnboardingStep,
  resolveOnboardingStep,
  type OnboardingAction,
  type OnboardingState,
  type OnboardingStepId,
} from "../lib/project-onboarding";
import { defaultProjectEnvironmentId } from "../lib/projects";
import {
  useEnvironments,
  useProject,
  useProjectIntegrations,
  useRepoHosts,
  useSystemIntegrations,
} from "../lib/queries";
import { queryKeys } from "../lib/query-keys";

export function meta() {
  return [{ title: "New project — Fabro" }];
}

type Dispatch = (action: OnboardingAction) => void;

function useOnboardingController() {
  const raw = useSyncExternalStore(
    onboardingStore.subscribe,
    onboardingStore.getSnapshot,
    onboardingStore.getServerSnapshot,
  );
  const state = useMemo(() => parseOnboardingState(raw), [raw]);
  const dispatch = useCallback((action: OnboardingAction) => {
    onboardingStore.write(onboardingReducer(onboardingStore.read(), action));
  }, []);
  const startOver = useCallback(() => onboardingStore.clear(), []);
  return { state, dispatch, startOver };
}

export default function ProjectsNew({ params }: { params?: { step?: string } }) {
  const { state, dispatch, startOver } = useOnboardingController();
  const navigate = useNavigate();
  const [resetCount, setResetCount] = useState(0);
  const current = resolveOnboardingStep(state, params?.step);
  const restart = () => {
    startOver();
    setResetCount((count) => count + 1);
    navigate(onboardingHref("repository"));
  };

  if (params?.step !== current) {
    return <Navigate to={onboardingHref(current)} replace />;
  }

  const steps = ONBOARDING_STEPS.map((step) => ({ ...step, href: onboardingHref(step.id) }));

  return (
    <div className="mx-auto max-w-3xl space-y-8 pb-16">
      <div className="flex items-start justify-between gap-6">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-fg">Add a project</h1>
          <p className="mt-2 max-w-[64ch] text-sm/6 text-fg-3 text-pretty">
            Register a GitHub repository so your team can start briefs and explorations from the
            web, GitHub, Slack and coding agents.
          </p>
        </div>
        {state.repository ? (
          <button
            type="button"
            className={SECONDARY_BUTTON_CLASS}
            onClick={restart}
          >
            {state.projectId ? "Add another" : "Start over"}
          </button>
        ) : null}
      </div>
      <Stepper
        steps={steps}
        ariaLabel="Project setup progress"
        currentStep={current}
        completedSteps={new Set<string>(state.completed)}
      />
      <CurrentStep
        key={resetCount}
        step={current}
        state={state}
        dispatch={dispatch}
        onRestart={restart}
      />
    </div>
  );
}

function CurrentStep({
  step,
  state,
  dispatch,
  onRestart,
}: {
  step: OnboardingStepId;
  state: OnboardingState;
  dispatch: Dispatch;
  onRestart: () => void;
}) {
  switch (step) {
    case "repository":
      return <RepositoryStep state={state} dispatch={dispatch} />;
    case "workflows":
      return <WorkflowsStep state={state} dispatch={dispatch} onRestart={onRestart} />;
    case "github":
    case "slack":
    case "agents":
    case "done":
      return <ProjectStep step={step} state={state} dispatch={dispatch} onRestart={onRestart} />;
  }
}

/** The project the wizard was set up for no longer exists on the server. */
function isProjectGone(error: unknown): boolean {
  return error instanceof ApiError && error.status === 404;
}

/**
 * Shown when the wizard resumes on a project that was deleted since: its saved
 * state can only be discarded, so the one action is to start again.
 */
function ProjectGone({ onRestart }: { onRestart: () => void }) {
  return (
    <EmptyState
      title="This project no longer exists"
      description="The project this setup was for has been deleted. Start again to add a project."
      action={
        <button type="button" className={PRIMARY_BUTTON_CLASS} onClick={onRestart}>
          Start over
        </button>
      }
    />
  );
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof ApiError && error.message ? error.message : fallback;
}

function ExternalLink({ href, children }: { href: string; children: React.ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="inline-flex items-center gap-1 text-teal-300 hover:text-teal-500"
    >
      {children}
      <ArrowTopRightOnSquareIcon className="size-3 shrink-0" />
    </a>
  );
}

function RepositoryStep({ state, dispatch }: { state: OnboardingState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const hosts = useRepoHosts();
  const { mutate } = useSWRConfig();
  const github = hosts.data?.data.find((host) => host.id === "github");
  const [picked, setPicked] = useState<RepoSummary | null>(null);
  const [error, setError] = useState<string | null>(null);

  if (hosts.isLoading && !hosts.data) return <LoadingState label="Loading repository hosts…" />;
  if (hosts.error) {
    return (
      <ErrorMessage
        message={errorMessage(hosts.error, "The repository hosts could not be loaded.")}
      />
    );
  }
  if (!github?.configured) {
    return (
      <EmptyState
        title="GitHub is not connected"
        description="Projects use this server's GitHub integration. Configure it first."
        action={
          <Link to="/settings/integrations" className={SECONDARY_BUTTON_CLASS}>
            Open integrations
          </Link>
        }
      />
    );
  }

  const selected =
    picked
    ?? (state.repository
      ? {
          slug:           state.repository.slug,
          owner:          state.repository.slug.split("/")[0] ?? "",
          name:           state.repository.slug.split("/")[1] ?? "",
          private:        state.repository.private,
          default_branch: state.repository.defaultBranch,
          empty_hint:     state.repository.emptyHint,
          archived:       false,
        }
      : null);

  return (
    <StepPanel
      titleAs="h2"
      title="Choose a repository"
      description="Pick the GitHub repository the project runs on. Nothing is created until the next step."
      error={error}
      submitting={false}
      onSubmit={async () => {
        if (!selected) {
          setError("Choose a repository.");
          return;
        }
        dispatch({
          type:       "select_repository",
          repository: {
            slug:          selected.slug,
            defaultBranch: selected.default_branch,
            private:       selected.private,
            emptyHint:     selected.empty_hint,
          },
        });
        navigate(onboardingHref("workflows"));
      }}
    >
      <div>
        <RepositoryPicker value={selected} onChange={setPicked} />
        {github.install_url ? (
          <p className="mt-3 text-xs/5 text-fg-3">
            Don't see your repository?{" "}
            <ExternalLink href={github.install_url}>Give the GitHub App access to it</ExternalLink>,
            then{" "}
            <button
              type="button"
              onClick={() =>
                void mutate((key) => Array.isArray(key) && key[0] === "repos" && key[1] === "list")
              }
              className="text-teal-300 hover:text-teal-500"
            >
              refresh the list
            </button>
            .
          </p>
        ) : null}
      </div>
      {selected ? (
        <div className="flex items-center gap-2">
          <span className="font-mono text-sm text-fg-2">{selected.slug}</span>
          <RepositoryBadges repository={selected} />
        </div>
      ) : null}
    </StepPanel>
  );
}

function WorkflowsStep({
  state,
  dispatch,
  onRestart,
}: {
  state: OnboardingState;
  dispatch: Dispatch;
  onRestart: () => void;
}) {
  const navigate = useNavigate();
  const environments = useEnvironments();
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const project = useProject(state.projectId ?? undefined);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const environmentId =
    state.environmentId ?? defaultProjectEnvironmentId(environments.data?.data);
  const repository = state.repository;
  if (!repository) return null;

  if (state.projectId) {
    if (isProjectGone(project.error)) return <ProjectGone onRestart={onRestart} />;
    return (
      <StepPanel
        titleAs="h2"
        title="Choose the workflows"
        description="The project is created. Switch on the workflows GitHub and Slack may start; anyone can start any of them from the web."
        error={null}
        submitting={false}
        onSubmit={async () => {
          dispatch({ type: "complete", step: "workflows" });
          navigate(onboardingHref("github"));
        }}
      >
        {project.data ? (
          <WorkflowsPanel project={project.data} />
        ) : project.error ? (
          <ErrorState
            title="Couldn't load the project"
            description="Try again in a moment."
            onRetry={() => void project.mutate()}
          />
        ) : (
          <LoadingState label="Loading project…" />
        )}
      </StepPanel>
    );
  }

  return (
    <StepPanel
      titleAs="h2"
      title="Pick an environment"
      description="Where the project's runs execute. Creating the project reads the workflows on the default branch; you choose which ones GitHub and Slack may start next."
      error={error}
      submitting={submitting}
      submittingLabel="Creating..."
      submitLabel="Create project"
      submitDisabled={environmentId === ""}
      backHref={onboardingHref("repository")}
      onSubmit={async () => {
        setSubmitting(true);
        setError(null);
        try {
          const created = await apiData(() =>
            projectsApi.createProject({
              repository:     repository.slug,
              default_branch: repository.defaultBranch,
              environment_id: environmentId,
            }),
          );
          await mutate(queryKeys.projects.list());
          dispatch({ type: "project_created", id: created.id });
          toast.push({ message: `Project “${created.name}” created.` });
        } catch (caught) {
          setError(errorMessage(caught, "Couldn't create the project. Please try again."));
        } finally {
          setSubmitting(false);
        }
      }}
    >
      <Field label="Repository">
        <span className="font-mono text-sm text-fg-2">
          {repository.slug} · {repository.defaultBranch}
        </span>
      </Field>
      <Field label="Environment" hint="Docker, Daytona or Boat">
        <ProjectEnvironmentSelect
          value={environmentId}
          onChange={(id) => dispatch({ type: "set_environment", id })}
          environments={environments.data?.data}
          loading={environments.isLoading}
          error={Boolean(environments.error)}
        />
      </Field>
    </StepPanel>
  );
}

const STEP_COPY: Record<"github" | "slack" | "agents", { title: string; description: string }> = {
  github: {
    title:       "Connect GitHub",
    description: "Check that the GitHub App can work on the repository and choose how people start runs from it. Changes save as you make them.",
  },
  slack: {
    title:       "Connect Slack",
    description: "Optional. Bind a channel so the team can ask about runs, start workflows and answer questions there. Changes save as you make them.",
  },
  agents: {
    title:       "Connect coding agents",
    description: "Optional. Let Claude Code, Cursor or Windsurf list projects, see what is waiting and start runs through Fabro's MCP server.",
  },
};

function ProjectStep({
  step,
  state,
  dispatch,
  onRestart,
}: {
  step: "github" | "slack" | "agents" | "done";
  state: OnboardingState;
  dispatch: Dispatch;
  onRestart: () => void;
}) {
  const navigate = useNavigate();
  const project = useProject(state.projectId ?? undefined);
  const integrations = useProjectIntegrations(state.projectId ?? undefined);
  const [checking, setChecking] = useState(false);

  if (isProjectGone(project.error)) return <ProjectGone onRestart={onRestart} />;
  if (project.error) {
    return (
      <ErrorState
        title="Couldn't load the project"
        description="Try again in a moment."
        onRetry={() => void project.mutate()}
      />
    );
  }
  if (!project.data) return <LoadingState label="Loading project…" />;
  const data = integrations.data ?? undefined;

  if (step === "done") {
    return <DoneStep project={project.data} state={state} integrations={data} />;
  }

  const copy = STEP_COPY[step];
  const previous = previousOnboardingStep(state, step);
  const skippable = step !== "github";
  const advance = (action: "complete" | "skip") => {
    dispatch({ type: action, step });
    navigate(onboardingHref(nextOnboardingStep(step)));
  };

  return (
    <StepPanel
      titleAs="h2"
      title={copy.title}
      description={copy.description}
      error={null}
      submitting={false}
      backHref={previous ? onboardingHref(previous) : undefined}
      secondaryAction={
        skippable ? (
          <button type="button" onClick={() => advance("skip")} className={SECONDARY_BUTTON_CLASS}>
            Skip
          </button>
        ) : null
      }
      onSubmit={async () => advance("complete")}
    >
      {step === "github" ? (
        <GithubPanel
          project={project.data}
          github={data?.github}
          checking={checking}
          onCheck={() => {
            setChecking(true);
            void integrations.mutate().finally(() => setChecking(false));
          }}
        />
      ) : step === "slack" ? (
        <SlackStepPanel
          project={project.data}
          integrations={data}
          onChanged={() => void integrations.mutate()}
        />
      ) : (
        <McpPanel project={project.data} mcp={data?.mcp} />
      )}
    </StepPanel>
  );
}

function SlackStepPanel({
  project,
  integrations,
  onChanged,
}: {
  project: Project;
  integrations: ProjectIntegrations | undefined;
  onChanged: () => void;
}) {
  const system = useSystemIntegrations();
  const workspace = system.data?.data.find((status) => status.provider === "slack");
  return (
    <SlackPanel
      project={project}
      slack={integrations?.slack}
      onChanged={onChanged}
      workspaceForm={
        workspace ? <SlackWorkspaceForm status={workspace} onSaved={onChanged} /> : undefined
      }
    />
  );
}

function DoneStep({
  project,
  state,
  integrations,
}: {
  project: Project;
  state: OnboardingState;
  integrations: ProjectIntegrations | undefined;
}) {
  const github = integrations?.github;
  const githubReady = github ? githubChecks(github).every((check) => check.ok) : false;
  const slackChannel = project.settings.slack?.channel_name ?? project.settings.slack?.channel_id;
  const skipped = (step: OnboardingStepId) => state.skipped.includes(step);
  const projectHref = `/projects/${encodeURIComponent(project.id)}`;

  return (
    <div className="space-y-8">
      <header>
        <h2 className="text-2xl font-semibold tracking-tight text-fg">{project.name} is ready</h2>
        <p className="mt-3 max-w-[56ch] text-sm/6 text-fg-3 text-pretty">
          Anything skipped or still needing attention can be finished in the project's settings.
        </p>
      </header>
      <dl className="divide-y divide-line">
        <SummaryRow
          label="Repository"
          value={`${project.repository} · ${project.default_branch}`}
          mono
        />
        <SummaryRow label="Environment" value={project.environment_id} mono />
        <SummaryRow
          label="GitHub"
          value={github ? (githubReady ? "Ready" : "Needs attention") : "Checking…"}
        />
        <SummaryRow
          label="Slack"
          value={skipped("slack") ? "Skipped" : slackChannel ? `#${slackChannel}` : "No channel"}
        />
        <SummaryRow
          label="Coding agents"
          value={skipped("agents") ? "Skipped" : "Instructions shown"}
        />
      </dl>
      <div className="flex items-center justify-end gap-3">
        <Link to={`${projectHref}/settings`} className={SECONDARY_BUTTON_CLASS}>
          Open settings
        </Link>
        <Link to={projectHref} className={PRIMARY_BUTTON_CLASS}>
          Go to the project
        </Link>
      </div>
    </div>
  );
}
