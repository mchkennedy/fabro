import { useCallback, useId, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Link, Navigate, useNavigate } from "react-router";
import { Radio, RadioGroup, Switch } from "@headlessui/react";
import { ArrowTopRightOnSquareIcon } from "@heroicons/react/16/solid";
import type {
  ProjectEcosystem,
  ProjectGatePolicy,
  ProjectGates,
  ProjectPullRequests,
  ProjectPack,
  ProjectSetupPreview,
  ProjectSetupPreviewRequest,
  ProjectStack,
  RepoSummary,
} from "@qltysh/fabro-api-client";

import { ApiError, apiData, projectSetupApi } from "../lib/api-client";
import {
  useProjectSetupAnalysis,
  useProjectSetupPreview,
  useRepoHosts,
} from "../lib/queries";
import {
  CHANGELOG_MODES,
  EDITABLE_SLOTS,
  baseRequest,
  changelogMode,
  changelogPathProblem,
  commandKey,
  commandTextProblem,
  nextStep,
  parseSetupState,
  previewRequest,
  previousStep,
  resolveStep,
  setupMode,
  setupReducer,
  setupStore,
  stepHref,
  visibleSteps,
  type ChangelogMode,
  type SetupAction,
  type SetupState,
  type SetupStepId,
} from "../lib/project-setup";
import {
  CardPicker,
  Field,
  HelpDisclosure,
  Spinner,
  StepPanel,
  Stepper,
  SummaryRow,
  type CardOption,
} from "../components/wizard";
import { RepositoryBadges, RepositoryPicker } from "../components/wizard/repository-picker";
import { FileReview } from "../components/project-setup/file-review";
import { Badge, Panel, Row } from "../components/settings-panel";
import { EmptyState, LoadingState } from "../components/state";
import { useToast } from "../components/toast";
import {
  ConfirmDialog,
  CopyButton,
  ErrorMessage,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";

export const handle = { wide: true, hideHeader: true };

export function meta() {
  return [{ title: "Set up a repository — Fabro" }];
}

/** The wizard state in sessionStorage, and a dispatch that writes it. */
export function useProjectSetupController() {
  const raw = useSyncExternalStore(
    setupStore.subscribe,
    setupStore.getSnapshot,
    setupStore.getServerSnapshot,
  );
  const state = useMemo(() => parseSetupState(raw), [raw]);
  const dispatch = useCallback((action: SetupAction) => {
    setupStore.write(setupReducer(setupStore.read(), action));
  }, []);
  const startOver = useCallback(() => setupStore.clear(), []);
  return { state, dispatch, startOver };
}

type Dispatch = (action: SetupAction) => void;

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof ApiError || error instanceof Error ? error.message : fallback;
}

function errorCode(error: unknown): string | null {
  if (!(error instanceof ApiError)) return null;
  const body = error.body as { errors?: Array<{ code?: unknown }> } | null;
  const code = body?.errors?.[0]?.code;
  return typeof code === "string" ? code : null;
}

async function startAnalysis(repository: string, branch: string): Promise<string> {
  const accepted = await apiData(() =>
    projectSetupApi.startProjectSetupAnalysis({
      host:       "github",
      repository,
      branch:     branch || null,
    }),
  );
  return accepted.id;
}

export default function RepositorySetup({ params }: { params?: { step?: string } }) {
  const { state, dispatch, startOver } = useProjectSetupController();
  const navigate = useNavigate();
  // Bumped by "Start over" so the step's own form state is dropped with it.
  const [resetCount, setResetCount] = useState(0);
  const current = resolveStep(state, params?.step);

  if (params?.step !== current) {
    return <Navigate to={stepHref(current)} replace />;
  }

  const steps = visibleSteps(state);
  const completed = new Set<string>(state.completed);

  return (
    <div className="mx-auto max-w-5xl space-y-8 pb-16">
      <div className="flex items-start justify-between gap-6">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-fg">Set up a repository</h1>
          <p className="mt-2 max-w-[64ch] text-sm/6 text-fg-3 text-pretty">
            Add Fabro's project files to a GitHub repository: as a pull request
            for a repository with code, or as the first commit of an empty one.
          </p>
        </div>
        {state.repository ? (
          <button
            type="button"
            className={SECONDARY_BUTTON_CLASS}
            onClick={() => {
              startOver();
              setResetCount((count) => count + 1);
              navigate(stepHref("repository"));
            }}
          >
            Start over
          </button>
        ) : null}
      </div>
      <Stepper
        steps={steps}
        ariaLabel="Repository setup progress"
        currentStep={current}
        completedSteps={completed}
      />
      {/* The commands and the file review need the room; the other steps read
          better at a narrower measure. */}
      <div className={current === "commands" || current === "review" ? "" : "max-w-3xl"}>
        <CurrentStep key={resetCount} step={current} state={state} dispatch={dispatch} />
      </div>
    </div>
  );
}

function CurrentStep({
  step,
  state,
  dispatch,
}: {
  step: SetupStepId;
  state: SetupState;
  dispatch: Dispatch;
}) {
  switch (step) {
    case "repository":
      return <RepositoryStep state={state} dispatch={dispatch} />;
    case "analysis":
      return <AnalysisStep state={state} dispatch={dispatch} />;
    case "options":
      return <OptionsStep state={state} dispatch={dispatch} />;
    case "commands":
      return <CommandsStep state={state} dispatch={dispatch} />;
    case "review":
      return <ReviewStep state={state} dispatch={dispatch} />;
    case "apply":
      return <ApplyStep state={state} dispatch={dispatch} />;
  }
}

function ExternalLink({ href, children }: { href: string; children: React.ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="inline-flex items-center gap-1 text-teal-300 hover:text-teal-500 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500 rounded"
    >
      {children}
      <ArrowTopRightOnSquareIcon className="size-3 shrink-0" />
    </a>
  );
}

function RepositoryStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const hosts = useRepoHosts();
  const github = hosts.data?.data.find((host) => host.id === "github");
  const [picked, setPicked] = useState<RepoSummary | null>(null);
  const [branch, setBranch] = useState(state.branch);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  if (hosts.isLoading && !hosts.data) return <LoadingState label="Loading repository hosts…" />;
  if (hosts.error) {
    return <ErrorMessage message={errorMessage(hosts.error, "The repository hosts could not be loaded.")} />;
  }
  if (!github?.configured) {
    return (
      <EmptyState
        title="GitHub is not connected"
        description="Repository setup uses this server's GitHub integration. Configure it first."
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
      description="Pick a GitHub repository this server can reach. Fabro reads it to detect its build commands; nothing is written until the last step."
      error={error}
      submitting={submitting}
      submittingLabel="Starting analysis..."
      submitLabel="Analyze"
      onSubmit={async () => {
        if (!selected) {
          setError("Choose a repository.");
          return;
        }
        setSubmitting(true);
        setError(null);
        try {
          const branchName = selected.empty_hint ? "" : branch.trim();
          const id = await startAnalysis(selected.slug, branchName);
          dispatch({
            type:       "select_repository",
            repository: {
              slug:          selected.slug,
              defaultBranch: selected.default_branch,
              emptyHint:     selected.empty_hint,
              private:       selected.private,
            },
            branch:     branchName,
          });
          dispatch({ type: "analysis_started", id });
          navigate(stepHref("analysis"));
        } catch (caught) {
          setError(errorMessage(caught, "The analysis could not be started."));
        } finally {
          setSubmitting(false);
        }
      }}
    >
      <div>
        <RepositoryPicker
          value={selected}
          onChange={(repository) => {
            setPicked(repository);
            setBranch("");
          }}
        />
        <div className="mt-3 space-y-1 text-xs/5 text-fg-3">
          {github.install_url ? (
            <p>
              Don't see your repository?{" "}
              <ExternalLink href={github.install_url}>Give the GitHub App access to it</ExternalLink>
            </p>
          ) : null}
          <p>
            Need a new repository?{" "}
            <ExternalLink href={github.new_repository_url}>Create it on GitHub</ExternalLink>, then
            come back.
          </p>
        </div>
      </div>
      {selected ? (
        <div className="flex items-center gap-2">
          <span className="font-mono text-sm text-fg-2">{selected.slug}</span>
          <RepositoryBadges repository={selected} />
        </div>
      ) : null}
      {selected && !selected.empty_hint ? (
        <Field label="Branch" hint="The pull request will target this branch.">
          <input
            name="branch"
            aria-label="Branch"
            className={`${INPUT_CLASS} font-mono`}
            value={branch}
            placeholder={selected.default_branch}
            onChange={(event) => setBranch(event.target.value)}
            spellCheck={false}
            autoComplete="off"
          />
        </Field>
      ) : null}
    </StepPanel>
  );
}

const STACK_OPTIONS: ReadonlyArray<CardOption<ProjectStack>> = [
  { id: "rust", title: "Rust", body: "cargo fmt, clippy, build and test." },
  { id: "node", title: "Node", body: "npm install, then the build, lint and test scripts." },
  { id: "python", title: "Python", body: "uv sync, ruff and pytest." },
  { id: "go", title: "Go", body: "gofmt, go vet, go build and go test." },
  {
    id:    "generic",
    title: "Other",
    body:  "No fixed commands: the checks run .fabro/checks.sh, which the implement workflow writes.",
  },
];

function AnalysisStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const [lostError, setLostError] = useState<string | null>(null);
  const restarting = useRef(false);

  async function restart() {
    if (!state.repository || restarting.current) return;
    restarting.current = true;
    setLostError(null);
    try {
      const id = await startAnalysis(state.repository.slug, state.branch);
      dispatch({ type: "analysis_restarted", id });
    } catch (caught) {
      setLostError(errorMessage(caught, "The analysis could not be started."));
    } finally {
      restarting.current = false;
    }
  }

  // A finished analysis is kept in the wizard state; asking the server for
  // it again would only risk losing it to the server's short memory.
  const analysisQuery = useProjectSetupAnalysis(state.analysis ? null : state.analysisId, {
    onFinished: (analysis) => dispatch({ type: "analysis_finished", analysis }),
    onLost: () => {
      if (state.analysisRestarts < 1) {
        void restart();
      } else {
        setLostError("The server lost track of the analysis. Try again.");
      }
    },
  });

  const analysis = state.analysis ?? analysisQuery.data ?? null;
  const done = analysis?.status === "succeeded" || analysis?.status === "failed";
  const slug = state.repository?.slug ?? "";
  const pollError =
    !done && analysisQuery.error && !isNotFound(analysisQuery.error)
      ? errorMessage(analysisQuery.error, "The analysis could not be read.")
      : null;
  const failure = lostError ?? pollError;

  let body: React.ReactNode;
  if (failure) {
    body = (
      <div className="space-y-3">
        <ErrorMessage message={failure} />
        <button
          type="button"
          className={SECONDARY_BUTTON_CLASS}
          onClick={async () => {
            try {
              const id = await startAnalysis(slug, state.branch);
              dispatch({ type: "analysis_started", id });
              setLostError(null);
            } catch (caught) {
              setLostError(errorMessage(caught, "The analysis could not be started."));
            }
          }}
        >
          Try again
        </button>
      </div>
    );
  } else if (!done) {
    body = (
      <p className="flex items-center gap-2 text-sm text-fg-3">
        <Spinner className="text-teal-300" />
        Analyzing <span className="font-mono text-fg-2">{slug}</span>…
      </p>
    );
  } else if (analysis.status === "failed") {
    body = (
      <ErrorMessage message={analysis.error?.message ?? "The analysis failed."} />
    );
  } else if (analysis.empty) {
    body = (
      <div className="space-y-5">
        <p className="text-sm/6 text-fg-2">
          This repository is empty. Choose the stack you will build it with; Fabro
          writes the project files as its first commit.
        </p>
        <CardPicker
          legend="Stack"
          options={STACK_OPTIONS}
          value={state.stack ?? "generic"}
          onChange={(stack) => dispatch({ type: "set_stack", stack })}
        />
      </div>
    );
  } else {
    body = <DetectedProfile state={state} dispatch={dispatch} />;
  }

  return (
    <StepPanel
      titleAs="h2"
      title="Repository analysis"
      description="Fabro checks out the repository on the server, without running any of its code, and detects how it is built and checked."
      error={null}
      submitting={false}
      submitDisabled={analysis?.status !== "succeeded" || failure !== null}
      backHref={stepHref("repository")}
      onSubmit={async () => {
        if (analysis?.status !== "succeeded") return;
        dispatch({ type: "complete_step", step: "analysis" });
        navigate(stepHref(nextStep(state, "analysis")));
      }}
    >
      <div aria-live="polite" className="space-y-5">
        {body}
      </div>
    </StepPanel>
  );
}

function DetectedProfile({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const analysis = state.analysis;
  if (!analysis) return null;
  const ecosystems = analysis.profile?.ecosystems ?? [];
  return (
    <div className="space-y-5">
      {ecosystems.length === 0 ? (
        <div className="space-y-5">
          <p className="text-sm/6 text-fg-2">
            No build tooling was detected. Pick a stack for its usual commands, or
            keep Other: the checks then run <code className="font-mono">.fabro/checks.sh</code>{" "}
            and the setup runs <code className="font-mono">.fabro/setup.sh</code>, two
            scripts the implement workflow creates and you fill in.
          </p>
          <CardPicker
            legend="Stack"
            options={STACK_OPTIONS}
            value={state.stack ?? "generic"}
            onChange={(stack) => dispatch({ type: "set_stack", stack })}
          />
        </div>
      ) : (
        ecosystems.map((ecosystem) => (
          <EcosystemPanel key={`${ecosystem.kind}:${ecosystem.root}`} ecosystem={ecosystem} />
        ))
      )}
      <Notes
        warnings={[
          ...analysis.warnings,
          ...(analysis.profile?.repo.private_registries.length
            ? [
                `Private package registries are configured (${analysis.profile.repo.private_registries.join(", ")}). Runs need credentials for them.`,
              ]
            : []),
          ...(analysis.existing_fabro_files.length
            ? [
                `The repository already has ${analysis.existing_fabro_files.length} file(s) under .fabro/. They are kept unless you choose to replace them at review.`,
              ]
            : []),
        ]}
      />
    </div>
  );
}

const KIND_LABELS: Record<string, string> = {
  rust:        "Rust",
  node:        "Node",
  python:      "Python",
  go:          "Go",
  task_runner: "Task runner",
};

/** "Rust — repository root", "Node — apps/web". */
function projectTitle(ecosystem: Pick<ProjectEcosystem, "kind" | "root">): string {
  const where = ecosystem.root === "." ? "repository root" : ecosystem.root;
  return `${KIND_LABELS[ecosystem.kind] ?? ecosystem.kind} — ${where}`;
}

/** A settings-style panel whose title keeps the case of the path in it. */
function ProjectPanel({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="overflow-hidden rounded-md border border-line bg-panel/40">
      <header className="border-b border-line bg-overlay px-4 py-2.5">
        <h3 className="text-xs font-medium text-fg-3">{title}</h3>
      </header>
      <div className="divide-y divide-line">{children}</div>
    </section>
  );
}

function EcosystemPanel({ ecosystem }: { ecosystem: ProjectEcosystem }) {
  return (
    <ProjectPanel title={projectTitle(ecosystem)}>
      {ecosystem.package_manager ? (
        <Row title="Package manager">
          <span className="font-mono text-xs text-fg-2">{ecosystem.package_manager}</span>
        </Row>
      ) : null}
      {EDITABLE_SLOTS.map(({ slot, label }) => {
        const command = ecosystem.commands[slot];
        return command ? (
          <Row key={slot} title={label} help={command.evidence ?? undefined}>
            <span className="font-mono text-xs text-fg-2 break-all">{command.run}</span>
          </Row>
        ) : null;
      })}
    </ProjectPanel>
  );
}

function Notes({ warnings }: { warnings: string[] }) {
  if (warnings.length === 0) return null;
  return (
    <ul className="space-y-2">
      {warnings.map((warning) => (
        <li
          key={warning}
          className="rounded-md bg-amber/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-amber/40"
        >
          {warning}
        </li>
      ))}
    </ul>
  );
}

const PACK_OPTIONS: ReadonlyArray<CardOption<ProjectPack>> = [
  {
    id:    "sdlc",
    title: "Delivery workflows",
    body:  "Spec, architecture review, implement, test and review, chained by deliver, and a workflow that publishes releases.",
  },
  { id: "minimal", title: "Minimal", body: "One hello workflow to try Fabro." },
];

const GATES: ReadonlyArray<{ key: keyof ProjectGates; label: string; body: string }> = [
  {
    key:   "spec",
    label: "Human approval of each spec",
    body:  "A person approves the written spec before any design or code.",
  },
  {
    key:   "architecture",
    label: "Human approval of each plan",
    body:  "A person approves the architecture plan before implementation.",
  },
  {
    key:   "pre_pr",
    label: "Human approval before each pull request",
    body:  "A person reviews the finished change before Fabro opens the pull request.",
  },
];

const POLICIES: ReadonlyArray<{ id: ProjectGatePolicy; label: string }> = [
  { id: "required", label: "Required: always ask" },
  { id: "optional", label: "Optional: ask unless a run turns it off" },
  { id: "off", label: "Off: never ask" },
];

const PULL_REQUEST_MODES: ReadonlyArray<{ id: ProjectPullRequests; label: string }> = [
  { id: "auto_merge", label: "Merge automatically" },
  { id: "ready", label: "Ready for review: a person merges" },
  { id: "draft", label: "Draft: a person marks it ready and merges" },
];

const RADIO_CLASS =
  "cursor-pointer rounded-md bg-overlay px-3 py-1.5 text-xs text-fg-2 outline-1 -outline-offset-1 outline-white/10 hover:bg-overlay-strong data-checked:bg-teal-500/10 data-checked:text-fg data-checked:outline-teal-500/60 data-focus:outline-2 data-focus:outline-teal-500";

function PullRequestsField({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  return (
    <fieldset>
      <legend className="text-sm font-medium text-fg">Pull requests</legend>
      <p className="mt-1 text-xs/5 text-fg-3">
        What happens to the pull request a successful run opens. Merging automatically waits
        for the checks and reviews the repository requires, and merges at once when it
        requires none.
      </p>
      <RadioGroup
        value={state.pullRequests}
        onChange={(pullRequests: ProjectPullRequests) =>
          dispatch({ type: "set_pull_requests", pullRequests })
        }
        aria-label="Pull requests"
        className="mt-2 flex flex-wrap gap-2"
      >
        {PULL_REQUEST_MODES.map((mode) => (
          <Radio key={mode.id} value={mode.id} className={RADIO_CLASS}>
            {mode.label}
          </Radio>
        ))}
      </RadioGroup>
    </fieldset>
  );
}

/** Only the team knows whether its readers look in the repository, so it is asked. */
function ChangelogField({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const id = useId();
  const mode = changelogMode(state.changelogPath);
  const problem = changelogPathProblem(state.changelogPath);
  return (
    <fieldset>
      <legend className="text-sm font-medium text-fg">Changelog</legend>
      <p className="mt-1 text-xs/5 text-fg-3">
        Every release puts its entry in a GitHub Release. Keep it in the repository too, and each
        release opens a pull request with its entry and is published when that merges.
      </p>
      <RadioGroup
        value={mode}
        onChange={(chosen: ChangelogMode) =>
          dispatch({
            type: "set_changelog_path",
            path: CHANGELOG_MODES.find((option) => option.id === chosen)?.path ?? null,
          })
        }
        aria-label="Changelog"
        className="mt-2 flex flex-wrap gap-2"
      >
        {CHANGELOG_MODES.map((option) => (
          <Radio key={option.id} value={option.id} className={RADIO_CLASS}>
            {option.label}
          </Radio>
        ))}
      </RadioGroup>
      {state.changelogPath !== null ? (
        <div className="mt-3">
          <label htmlFor={id} className="text-xs font-medium text-fg-2">
            Path in the repository
          </label>
          <input
            id={id}
            type="text"
            value={state.changelogPath}
            onChange={(event) =>
              dispatch({ type: "set_changelog_path", path: event.target.value })
            }
            aria-invalid={problem !== null}
            aria-describedby={`${id}-help`}
            className={`${INPUT_CLASS} mt-1 font-mono`}
            spellCheck={false}
          />
          <p
            id={`${id}-help`}
            className={`mt-1 text-xs/5 ${problem ? "text-coral" : "text-fg-3"}`}
          >
            {problem
              ?? "Put {version} or {date} in it to write a file for each release."}
          </p>
        </div>
      ) : null}
    </fieldset>
  );
}

function OptionsStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const invalid = state.pack === "sdlc" && changelogPathProblem(state.changelogPath) !== null;
  return (
    <StepPanel
      titleAs="h2"
      title="Workflows"
      description="Choose which workflows the project starts with, and where a person approves the work."
      error={null}
      submitting={false}
      submitDisabled={invalid}
      backHref={stepHref("analysis")}
      onSubmit={async () => {
        if (invalid) return;
        dispatch({ type: "complete_step", step: "options" });
        navigate(stepHref(nextStep(state, "options")));
      }}
    >
      <CardPicker
        legend="Workflows"
        options={PACK_OPTIONS}
        value={state.pack}
        onChange={(pack) => dispatch({ type: "set_pack", pack })}
      />
      {state.pack === "sdlc" ? (
        <div className="space-y-5">
          {GATES.map((gate) => (
            <fieldset key={gate.key}>
              <legend className="text-sm font-medium text-fg">{gate.label}</legend>
              <p className="mt-1 text-xs/5 text-fg-3">{gate.body}</p>
              <RadioGroup
                value={state.gates[gate.key]}
                onChange={(policy: ProjectGatePolicy) =>
                  dispatch({ type: "set_gates", gates: { ...state.gates, [gate.key]: policy } })
                }
                aria-label={gate.label}
                className="mt-2 flex flex-wrap gap-2"
              >
                {POLICIES.map((policy) => (
                  <Radio
                    key={policy.id}
                    value={policy.id}
                    className={RADIO_CLASS}
                  >
                    {policy.label}
                  </Radio>
                ))}
              </RadioGroup>
            </fieldset>
          ))}
        </div>
      ) : null}
      <PullRequestsField state={state} dispatch={dispatch} />
      {state.pack === "sdlc" ? <ChangelogField state={state} dispatch={dispatch} /> : null}
      <p className="text-xs/5 text-fg-3">
        Automatic pull requests need runs in a Docker, Daytona or Boat environment.{" "}
        <Link to="/settings/environments" className="text-teal-300 hover:text-teal-500">
          Check your environments
        </Link>
        .
      </p>
    </StepPanel>
  );
}

/** The base preview (no overrides) and the full one for the current edits. */
function useSetupPreviews(state: SetupState) {
  const base = useProjectSetupPreview(state.pack === "sdlc" ? baseRequest(state) : null);
  const request: ProjectSetupPreviewRequest | null =
    state.pack === "sdlc"
      ? base.data
        ? previewRequest(state, base.data.profile)
        : null
      : previewRequest(state, null);
  const full = useProjectSetupPreview(request);
  return { base, full, request };
}

const SOURCE_LABELS: Record<string, string> = {
  user:              "edited",
  task_runner:       "task runner",
  manifest_script:   "project script",
  ecosystem_default: "usual default",
  preset:            "preset",
};

const NO_TEST_WARNING =
  "No test command was detected. The checks fail until you add one to `workflows/_shared/checks.fabro`.";

function CommandsStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const base = useProjectSetupPreview(baseRequest(state));
  const ecosystems = base.data?.profile.ecosystems ?? [];

  const problems = ecosystems.flatMap((ecosystem) =>
    EDITABLE_SLOTS.flatMap(({ slot, label }) => {
      const text = state.commandEdits[commandKey(ecosystem, slot)];
      const problem = text === undefined ? null : commandTextProblem(text);
      return problem ? [`${projectTitle(ecosystem)} · ${label}`] : [];
    }),
  );
  const problemSummary =
    problems.length === 0
      ? null
      : `Fix ${problems.length === 1 ? "1 invalid command" : `${problems.length} invalid commands`} (${problems.join("; ")}) before continuing.`;
  const hasTest = ecosystems.some((ecosystem) => {
    const edited = state.commandEdits[commandKey(ecosystem, "test")];
    return (edited ?? ecosystem.commands.test?.run ?? "").trim() !== "";
  });

  if (base.error && isConflict(base.error)) {
    return (
      <ConflictNotice
        state={state}
        dispatch={dispatch}
        message={errorMessage(base.error, "The repository changed since it was analyzed.")}
      />
    );
  }

  return (
    <StepPanel
      titleAs="h2"
      title="Project commands"
      description="The commands the workflows run to set up and check the project. Edit any that are wrong; an empty field removes the command."
      error={
        base.error
          ? errorMessage(base.error, "The commands could not be loaded.")
          : problemSummary
      }
      submitting={false}
      submitDisabled={problems.length > 0 || !base.data}
      backHref={stepHref("options")}
      onSubmit={async () => {
        if (problems.length > 0 || !base.data) return;
        dispatch({ type: "complete_step", step: "commands" });
        navigate(stepHref("review"));
      }}
    >
      {base.isLoading && !base.data ? <LoadingState label="Loading commands…" /> : null}
      {base.data && ecosystems.length === 0 ? (
        <p className="text-sm/6 text-fg-3">
          No build tooling is set, so the checks run{" "}
          <code className="font-mono">.fabro/checks.sh</code>. There are no commands to edit.
        </p>
      ) : null}
      {ecosystems.map((ecosystem) => (
        <ProjectPanel key={`${ecosystem.kind}:${ecosystem.root}`} title={projectTitle(ecosystem)}>
          {EDITABLE_SLOTS.map(({ slot, label }) => {
            const key = commandKey(ecosystem, slot);
            const command = ecosystem.commands[slot];
            const original = command?.run ?? "";
            const value = state.commandEdits[key] ?? original;
            const problem = commandTextProblem(value);
            const edited = key in state.commandEdits && value.trim() !== original.trim();
            const problemId = `${key}-problem`;
            return (
              <Row
                key={slot}
                title={
                  <span className="inline-flex flex-wrap items-center gap-2">
                    {label}
                    {edited ? (
                      <Badge>edited</Badge>
                    ) : command ? (
                      <Badge>{SOURCE_LABELS[command.source] ?? command.source}</Badge>
                    ) : null}
                    {!edited && command?.confidence === "low" ? <Badge>a guess</Badge> : null}
                  </span>
                }
                help={
                  edited ? (
                    <>
                      {original ? (
                        <>
                          Was <code className="font-mono wrap-anywhere">{original}</code>.{" "}
                        </>
                      ) : null}
                      <button
                        type="button"
                        className="rounded text-teal-300 hover:text-teal-500 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500"
                        onClick={() => dispatch({ type: "reset_command", key })}
                      >
                        Reset
                      </button>
                    </>
                  ) : command?.evidence ? (
                    `From ${command.evidence}`
                  ) : undefined
                }
              >
                <input
                  aria-label={`${ecosystem.kind} ${label} command in ${ecosystem.root}`}
                  aria-invalid={problem ? true : undefined}
                  aria-describedby={problem ? problemId : undefined}
                  className={`${INPUT_CLASS} font-mono [font-variant-ligatures:none] ${problem ? "outline-coral focus:outline-coral" : ""}`}
                  autoCorrect="off"
                  autoCapitalize="off"
                  value={value}
                  placeholder="None"
                  spellCheck={false}
                  autoComplete="off"
                  onChange={(event) =>
                    dispatch({ type: "edit_command", key, run: event.target.value })
                  }
                />
                {problem ? (
                  <p id={problemId} role="alert" className="mt-1.5 text-xs/5 text-coral">
                    {problem}
                  </p>
                ) : null}
              </Row>
            );
          })}
          {ecosystem.commands.toolchain ? (
            <div className="px-4 py-3">
              <HelpDisclosure summary="Advanced">
                <p>Toolchain installer, run when the toolchain is missing (not editable here):</p>
                <pre className="overflow-x-auto rounded bg-panel-alt p-2 font-mono text-[11px] text-fg-2">
                  {ecosystem.commands.toolchain.run}
                </pre>
              </HelpDisclosure>
            </div>
          ) : null}
        </ProjectPanel>
      ))}
      {base.data && ecosystems.length > 0 && !hasTest ? <Notes warnings={[NO_TEST_WARNING]} /> : null}
    </StepPanel>
  );
}

function ConflictNotice({
  state,
  dispatch,
  message,
}: {
  state: SetupState;
  dispatch: Dispatch;
  message: string;
}) {
  const navigate = useNavigate();
  const [error, setError] = useState<string | null>(null);
  return (
    <div className="space-y-3">
      <ErrorMessage message={message} />
      {error ? <ErrorMessage message={error} /> : null}
      <button
        type="button"
        className={SECONDARY_BUTTON_CLASS}
        onClick={async () => {
          if (!state.repository) return;
          try {
            const id = await startAnalysis(state.repository.slug, state.branch);
            dispatch({ type: "analysis_started", id });
            navigate(stepHref("analysis"));
          } catch (caught) {
            setError(errorMessage(caught, "The analysis could not be started."));
          }
        }}
      >
        Analyze again
      </button>
    </div>
  );
}

function isNotFound(error: unknown): boolean {
  return error instanceof ApiError && error.status === 404;
}

function isConflict(error: unknown): boolean {
  return error instanceof ApiError && error.status === 409;
}

function hasErrors(preview: ProjectSetupPreview): boolean {
  return preview.diagnostics.some((entry) => entry.diagnostic.severity === "error");
}

function plural(count: number, one: string, many: string): string {
  return `${count} ${count === 1 ? one : many}`;
}

function joinParts(parts: string[]): string {
  if (parts.length <= 1) return parts.join("");
  if (parts.length === 2) return parts.join(" and ");
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

/** What applying will do, counted from the preview. */
function reviewSummary(preview: ProjectSetupPreview | undefined, mode: string): string {
  if (!preview) return "These are the files Fabro will write. Nothing has been written yet.";
  const count = (status: string) => preview.files.filter((file) => file.status === status).length;
  const parts = [`add ${plural(count("create"), "new file", "new files")}`];
  if (count("overwrite") > 0) {
    parts.push(`replace ${plural(count("overwrite"), "existing file", "existing files")}`);
  }
  if (count("skip") > 0) {
    parts.push(`leave ${plural(count("skip"), "existing file", "existing files")} unchanged`);
  }
  const what = mode === "initial_commit" ? "The first commit" : "The pull request";
  return `${what} will ${joinParts(parts)}. Nothing has been written yet.`;
}

function ReviewStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const navigate = useNavigate();
  const { base, full } = useSetupPreviews(state);
  const error = base.error ?? full.error;
  const preview = full.data;
  const back = previousStep(state, "review") ?? "options";

  if (error && isConflict(error)) {
    return (
      <ConflictNotice
        state={state}
        dispatch={dispatch}
        message={errorMessage(error, "The repository changed since it was analyzed.")}
      />
    );
  }

  const blocked =
    !preview
    || hasErrors(preview)
    || preview.files.every((file) => file.status === "skip");
  const existingPaths =
    preview?.files.filter((file) => file.status !== "create").map((file) => file.path) ?? [];
  const hasExisting = existingPaths.length > 0;

  return (
    <StepPanel
      titleAs="h2"
      title="Review the files"
      description={reviewSummary(preview, setupMode(state))}
      error={error ? errorMessage(error, "The preview could not be created.") : null}
      submitting={false}
      submitDisabled={blocked}
      backHref={stepHref(back)}
      onSubmit={async () => {
        if (blocked) return;
        dispatch({ type: "complete_step", step: "review" });
        navigate(stepHref("apply"));
      }}
    >
      {!preview && !error ? <LoadingState label="Rendering and checking the files…" /> : null}
      {preview ? (
        <div className="space-y-5">
          {preview.open_setup_pull_requests.length > 0 ? (
            <div className="rounded-md bg-teal-500/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-teal-500/40">
              A setup pull request is already open:{" "}
              {preview.open_setup_pull_requests.map((pr, index) => (
                <span key={pr.number}>
                  {index > 0 ? ", " : null}
                  <ExternalLink href={pr.html_url}>
                    #{pr.number} {pr.title}
                  </ExternalLink>
                </span>
              ))}
              . Merge or close it before opening another.
            </div>
          ) : null}
          {hasErrors(preview) ? (
            <div className="space-y-2">
              <ErrorMessage message="The generated workflows did not validate, so they cannot be written." />
              <ul className="space-y-1 text-sm text-fg-3">
                {preview.diagnostics
                  .filter((entry) => entry.diagnostic.severity === "error")
                  .map((entry) => (
                    <li key={`${entry.workflow}:${entry.diagnostic.rule}:${entry.diagnostic.message}`}>
                      <span className="font-mono text-fg-2">{entry.workflow}</span>:{" "}
                      {entry.diagnostic.message}
                    </li>
                  ))}
              </ul>
            </div>
          ) : null}
          <Notes warnings={preview.warnings} />
          {hasExisting ? (
            <label className="flex items-start gap-3 text-sm text-fg-2">
              <Switch
                checked={state.overwrite}
                onChange={(overwrite: boolean) => dispatch({ type: "set_overwrite", overwrite })}
                aria-label="Replace the files that already exist"
                className="group relative mt-0.5 inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full bg-overlay-strong outline-1 -outline-offset-1 outline-line-strong transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500 data-checked:bg-teal-500"
              >
                <span className="pointer-events-none inline-block size-4 translate-x-0.5 rounded-full bg-fg shadow-sm transition-transform duration-150 group-data-checked:translate-x-[1.125rem]" />
              </Switch>
              <span>
                Replace the {plural(existingPaths.length, "file", "files")} that already{" "}
                {existingPaths.length === 1 ? "exists" : "exist"}:{" "}
                <span className="font-mono text-xs text-fg-3">{existingPaths.join(", ")}</span>
                <span className="mt-0.5 block text-xs/5 text-fg-3">
                  Only these are affected. Nothing else in the repository is changed or removed.
                </span>
              </span>
            </label>
          ) : null}
          {preview.files.every((file) => file.status === "skip") ? (
            <ErrorMessage message="Every setup file already exists. Turn on the switch above to replace them." />
          ) : null}
          <FileReview files={preview.files} />
        </div>
      ) : null}
    </StepPanel>
  );
}

function ApplyStep({ state, dispatch }: { state: SetupState; dispatch: Dispatch }) {
  const { base, full, request } = useSetupPreviews(state);
  const previewError = base.error ?? full.error;
  const toast = useToast();
  const [confirming, setConfirming] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<{ message: string; conflict: boolean } | null>(null);
  const mode = setupMode(state);
  const defaultBranch =
    full.data?.default_branch ?? state.analysis?.default_branch ?? state.repository?.defaultBranch ?? "main";

  if (state.result) return <ResultScreen state={state} />;

  async function apply() {
    if (!request || !full.data) return;
    setSubmitting(true);
    setError(null);
    try {
      const result = await apiData(() =>
        projectSetupApi.applyProjectSetup({ ...request, mode }),
      );
      setConfirming(false);
      dispatch({ type: "applied", result });
      toast.push({
        message: result.pull_request ? "Pull request opened" : `Committed to ${result.branch}`,
      });
    } catch (caught) {
      setConfirming(false);
      setError({
        message:  errorMessage(caught, "The setup could not be applied."),
        conflict: isConflict(caught) || errorCode(caught) === "repository_no_longer_empty",
      });
    } finally {
      setSubmitting(false);
    }
  }

  if (error?.conflict) {
    return <ConflictNotice state={state} dispatch={dispatch} message={error.message} />;
  }
  if (previewError && isConflict(previewError)) {
    return (
      <ConflictNotice
        state={state}
        dispatch={dispatch}
        message={errorMessage(previewError, "The repository changed since it was analyzed.")}
      />
    );
  }

  const fileCount = full.data?.files.filter((file) => file.status !== "skip").length ?? 0;
  const openPulls = mode === "initial_commit" ? [] : (full.data?.open_setup_pull_requests ?? []);

  return (
    <StepPanel
      titleAs="h2"
      title={mode === "initial_commit" ? "Commit the files" : "Open the pull request"}
      description={
        mode === "initial_commit"
          ? `The repository is empty, so the files become its first commit on ${defaultBranch}.`
          : "Fabro commits the files to a new branch and opens a pull request. No existing branch is changed."
      }
      error={
        error?.message
        ?? (previewError ? errorMessage(previewError, "The files could not be prepared.") : null)
      }
      submitting={submitting}
      submitDisabled={!full.data || openPulls.length > 0}
      submittingLabel={mode === "initial_commit" ? "Committing..." : "Opening pull request..."}
      submitLabel={mode === "initial_commit" ? `Commit to ${defaultBranch}` : "Open pull request"}
      backHref={stepHref("review")}
      onSubmit={async () => {
        if (mode === "initial_commit") {
          setConfirming(true);
          return;
        }
        await apply();
      }}
    >
      {openPulls.length > 0 ? (
        <div
          role="status"
          className="mb-4 rounded-md bg-teal-500/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-teal-500/40"
        >
          A setup pull request is already open:{" "}
          {openPulls.map((pr, index) => (
            <span key={pr.number}>
              {index > 0 ? ", " : null}
              <ExternalLink href={pr.html_url}>
                #{pr.number} {pr.title}
              </ExternalLink>
            </span>
          ))}
          . Merge or close it, then come back to open a new one.
        </div>
      ) : null}
      <dl className="divide-y divide-line border-y border-line">
        <SummaryRow label="Repository" value={state.repository?.slug ?? ""} mono />
        <SummaryRow
          label={mode === "initial_commit" ? "Branch" : "Pull request into"}
          value={full.data?.base_branch ?? defaultBranch}
          mono
        />
        <SummaryRow label="Workflows" value={state.pack === "sdlc" ? "Delivery workflows" : "Minimal"} />
        <SummaryRow label="Files" value={String(fileCount)} />
      </dl>
      <ConfirmDialog
        open={confirming}
        title={`Commit to ${defaultBranch}?`}
        description={
          <>
            The files are pushed straight to <span className="font-mono">{defaultBranch}</span> of{" "}
            <span className="font-mono">{state.repository?.slug}</span>, without a pull request.
            The server checks again that the repository is still empty and never
            overwrites existing commits.
          </>
        }
        confirmLabel="Commit"
        pendingLabel="Committing…"
        tone="primary"
        pending={submitting}
        onConfirm={() => void apply()}
        onCancel={() => setConfirming(false)}
      />
    </StepPanel>
  );
}

function ResultScreen({ state }: { state: SetupState }) {
  const result = state.result;
  if (!result) return null;
  const command =
    state.pack === "sdlc"
      ? 'fabro run deliver -I slug=<name> -I request="<what you want>"'
      : "fabro run hello";
  return (
    <div className="space-y-8">
      <header>
        <h2 className="text-2xl font-semibold tracking-tight text-fg">
          {result.pull_request ? "Pull request opened" : "Files committed"}
        </h2>
        <p className="mt-3 max-w-[56ch] text-sm/6 text-fg-3 text-pretty">
          {result.pull_request
            ? "Nothing in the repository changes until the pull request is merged."
            : `The workflows are on ${result.branch} and ready to use.`}
        </p>
      </header>
      <dl className="divide-y divide-line border-y border-line">
        <SummaryRow label="Repository" value={result.repository} mono />
        {result.pull_request ? (
          <SummaryRow
            label="Pull request"
            value={`#${result.pull_request.number} ${result.pull_request.title}`}
            action={<ExternalLink href={result.pull_request.html_url}>Open</ExternalLink>}
          />
        ) : null}
        <SummaryRow label="Branch" value={result.branch} mono />
        <SummaryRow label="Commit" value={result.commit_sha.slice(0, 12)} mono />
        <SummaryRow label="Files" value={String(result.files.length)} />
      </dl>
      <div>
        <p className="text-sm font-medium text-fg">What to do next</p>
        <ol className="mt-2 list-decimal space-y-2 pl-5 text-sm/6 text-fg-2">
          {result.pull_request ? (
            <li>
              Review and merge pull request #{result.pull_request.number} on GitHub. The
              workflows cannot be run from{" "}
              <span className="font-mono text-xs">{state.analysis?.default_branch ?? "the default branch"}</span>{" "}
              until it is merged.
            </li>
          ) : null}
          <li>
            Start the first run from a checkout of the repository
            {state.pack === "sdlc"
              ? ", replacing <name> with a short name for the change, such as add-search:"
              : ":"}
            <div className="mt-2 flex items-start justify-between gap-2 rounded-md bg-panel-alt px-3 py-2 outline-1 -outline-offset-1 outline-white/10">
              <code className="font-mono text-sm text-fg-2 break-all">{command}</code>
              <CopyButton value={command} label="Copy command" />
            </div>
          </li>
        </ol>
      </div>
      <div className="flex justify-end gap-3">
        <Link to="/runs" className={result.pull_request ? SECONDARY_BUTTON_CLASS : PRIMARY_BUTTON_CLASS}>
          Go to runs
        </Link>
        {result.pull_request ? (
          <a
            href={result.pull_request.html_url}
            target="_blank"
            rel="noopener noreferrer"
            className={PRIMARY_BUTTON_CLASS}
          >
            Open pull request on GitHub
            <ArrowTopRightOnSquareIcon className="size-4 shrink-0" />
          </a>
        ) : null}
      </div>
    </div>
  );
}

