import { useCallback } from "react";
import useSWR, { type SWRConfiguration } from "swr";
import type {
  DiagnosticsCheck,
  AcpAgent,
  AcpAgentListResponse,
  ApiQuestion,
  AuthConfigResponse,
  AuthMeResponse,
  AuthSessionsResponse,
  SlackLinkListResponse,
  UserAcpCredentialListResponse,
  Automation,
  AutomationListResponse,
  BoardColumn,
  CommandLogResponse,
  Environment,
  EnvironmentListResponse,
  ListRunsDirectionEnum,
  ListRunsSortEnum,
  McpServer,
  McpServerListResponse,
  Model,
  PaginatedReleaseList,
  PaginatedRunCommitList,
  PaginatedRunFileList,
  PaginatedRunList,
  PaginatedRunStageList,
  PaginatedWorkflowListResponse,
  PaginatedRepoSummaryList,
  ProjectSetupAnalysis,
  ProjectSetupPreview,
  ProjectSetupPreviewRequest,
  Project,
  ProjectListResponse,
  ProjectWorkflowCatalog,
  ProjectIntegrations,
  SlackChannelListResponse,
  SlackAppManifest,
  AttentionListResponse,
  Release,
  ReleaseDeployments,
  ReleaseMetrics,
  ReleaseTrackListResponse,
  RepoHostList,
  PlannedItemListResponse,
  ProviderList,
  PullRequestResponse,
  RunAgentDefault,
  RunModelDefault,
  RunArtifactListResponse,
  RunGraphFilesResponse,
  RunProjection,
  Run,
  RunStreamItem,
  RunUsage,
  SandboxDetails,
  SecretListResponse,
  SandboxFileListResponse,
  SandboxServiceListResponse,
  SandboxMetrics,
  SandboxProviderAccount,
  SandboxSizeListResponse,
  ServerSettings,
  StageContextWindow,
  SystemInfoResponse,
  SystemIntegrationsResponse,
  SystemResourcesResponse,
  UnreleasedChanges,
  Variable,
  VariableListResponse,
  VncPreviewResponse,
  WorkflowDetailResponse,
  WorkflowSettings,
} from "@qltysh/fabro-api-client";

import {
  acpAgentsApi,
  apiData,
  apiNullableData,
  apiResponse,
  authApi,
  automationsApi,
  environmentsApi,
  fetchAllPages,
  generatedAxios,
  humanInTheLoopApi,
  sandboxesApi,
  insightsApi,
  mcpServersApi,
  modelsApi,
  projectSetupApi,
  projectsApi,
  releasesApi,
  reposApi,
  runInternalsApi,
  runOutputsApi,
  runsApi,
  secretsApi,
  settingsApi,
  systemApi,
  usersApi,
  variablesApi,
  workflowsApi,
  type PaginatedEnvelope,
} from "./api-client";
import {
  queryKeys,
  runFileScopeSelection,
  type RunFileSelection,
  type RunGraphDirection,
} from "./query-keys";
import { changesUnfollowed, isDeploying } from "./releases";
import { isTerminalRunStatus } from "./run-actions";
import { readRunStream } from "./run-stream";

const immutableOptions: SWRConfiguration = {
  revalidateIfStale: false,
  revalidateOnFocus: false,
  revalidateOnReconnect: false,
};

export interface RunsListFilters {
  status?: BoardColumn[];
  sort?: ListRunsSortEnum;
  direction?: ListRunsDirectionEnum;
  includeArchived?: boolean;
}

export interface RunsPageOptions extends RunsListFilters {
  limit?: number;
  offset?: number;
  parentId?: string;
  /** A project id: only that project's runs. */
  project?: string;
}

export function useAuthConfig() {
  return useSWR<AuthConfigResponse>(
    queryKeys.auth.config(),
    () => apiData(() => authApi.getAuthConfig()),
    immutableOptions,
  );
}

export function useAuthMe() {
  return useSWR<AuthMeResponse>(
    queryKeys.auth.me(),
    () => apiData(() => authApi.getAuthMe()),
    { dedupingInterval: 10_000 },
  );
}

export function useAuthSessions() {
  return useSWR<AuthSessionsResponse>(
    queryKeys.auth.sessions(),
    () => apiData(() => authApi.listAuthSessions()),
  );
}

/** The caller's own ACP credentials, by agent: which slots they set and
 * whether each agent can start for them. Never a value. */
export function useUserAcpCredentials() {
  return useSWR<UserAcpCredentialListResponse>(
    queryKeys.user.acpCredentials(),
    () => apiData(() => usersApi.listUserAcpCredentials()),
  );
}

/** The Slack users linked to the caller: runs they start act for them. */
export function useUserSlackLinks() {
  return useSWR<SlackLinkListResponse>(
    queryKeys.user.slackLinks(),
    () => apiData(() => usersApi.listUserSlackLinks()),
  );
}

export function useSystemInfo(refreshInterval?: number) {
  return useSWR<SystemInfoResponse>(
    queryKeys.system.info(),
    () => apiData(() => systemApi.getSystemInfo()),
    refreshInterval ? { ...immutableOptions, refreshInterval } : immutableOptions,
  );
}

export function useSystemIntegrations() {
  return useSWR<SystemIntegrationsResponse>(
    queryKeys.system.integrations(),
    () => apiData(() => systemApi.getSystemIntegrations()),
    { refreshInterval: 5_000 },
  );
}

/** The channels the Slack bot is a member of; only fetched when `enabled`. */
export function useSlackChannels(enabled: boolean) {
  return useSWR<SlackChannelListResponse>(
    enabled ? queryKeys.system.slackChannels() : null,
    () => apiData(() => systemApi.listSlackChannels()),
    { revalidateOnFocus: false, shouldRetryOnError: false },
  );
}

/** The Slack app manifest and its "create app" link. */
export function useSlackAppManifest() {
  return useSWR<SlackAppManifest>(
    queryKeys.system.slackManifest(),
    () => apiData(() => systemApi.getSlackAppManifest()),
    { revalidateOnFocus: false },
  );
}

export function useSystemResources() {
  return useSWR<SystemResourcesResponse>(
    queryKeys.system.resources(),
    () => apiData(() => systemApi.getSystemResources()),
    { refreshInterval: 5_000 },
  );
}

export function useRepoHosts() {
  return useSWR<RepoHostList>(
    queryKeys.repos.hosts(),
    () => apiData(() => reposApi.listRepoHosts()),
    { revalidateOnFocus: false },
  );
}

/** Repositories the GitHub credential reaches whose slug contains `query`. */
export function useRepositories(query: string, enabled = true) {
  return useSWR<PaginatedRepoSummaryList>(
    enabled ? queryKeys.repos.list("github", query) : null,
    () =>
      apiData(() => reposApi.listRepositories("github", query || undefined, 20, 0)),
    { keepPreviousData: true, revalidateOnFocus: false },
  );
}

const ANALYSIS_POLL_MS = 1_000;

/**
 * Poll a repository analysis until it finishes. `onLost` runs when the
 * server no longer knows the analysis (it expired, or the server restarted).
 */
export function useProjectSetupAnalysis(
  id: string | null,
  {
    onFinished,
    onLost,
  }: {
    onFinished?: (analysis: ProjectSetupAnalysis) => void;
    onLost?: () => void;
  } = {},
) {
  return useSWR<ProjectSetupAnalysis>(
    id ? queryKeys.projectSetup.analysis(id) : null,
    () => apiData(() => projectSetupApi.getProjectSetupAnalysis(id!)),
    {
      refreshInterval: (data) =>
        data && (data.status === "succeeded" || data.status === "failed")
          ? 0
          : ANALYSIS_POLL_MS,
      revalidateOnFocus: false,
      shouldRetryOnError: false,
      onSuccess: (data) => {
        if (data.status === "succeeded" || data.status === "failed") onFinished?.(data);
      },
      onError: (error) => {
        if (error instanceof Object && "status" in error && error.status === 404) onLost?.();
      },
    },
  );
}

/** Render and validate the setup files for `request`, without writing. */
export function useProjectSetupPreview(request: ProjectSetupPreviewRequest | null) {
  return useSWR<ProjectSetupPreview>(
    request ? ["project-setup", "preview", JSON.stringify(request)] : null,
    () => apiData(() => projectSetupApi.previewProjectSetup(request!)),
    { revalidateOnFocus: false, shouldRetryOnError: false },
  );
}

export function useAllRuns(filters: RunsListFilters = {}, enabled = true) {
  return useSWR<PaginatedEnvelope<Run>>(
    enabled ? queryKeys.runs.all(filters) : null,
    () =>
      fetchAllPages("runs", (limit, offset) =>
        apiData(() =>
          runsApi.listRuns(
            limit,
            offset,
            filters.includeArchived ?? false,
            undefined,
            filters.status,
            filters.sort,
            filters.direction,
          ),
        ),
      ),
  );
}

export function useRunsPage(opts: RunsPageOptions = {}, enabled = true) {
  return useSWR<PaginatedRunList>(
    enabled ? queryKeys.runs.page(opts) : null,
    () =>
      apiData(() =>
        runsApi.listRuns(
          opts.limit,
          opts.offset,
          opts.includeArchived ?? false,
          opts.parentId,
          opts.status,
          opts.sort,
          opts.direction,
          opts.project,
        ),
      ),
    { keepPreviousData: true },
  );
}

export function useRun(id: string | undefined, refreshInterval?: number) {
  const pollingInterval = useCallback(
    (run: Run | null | undefined) =>
      refreshInterval &&
      run?.timestamps.started_at &&
      !isTerminalRunStatus(run.lifecycle.status.kind)
        ? refreshInterval
        : 0,
    [refreshInterval],
  );

  return useSWR<Run | null>(
    id ? queryKeys.runs.detail(id) : null,
    () => apiNullableData(() => runsApi.retrieveRun(id!)),
    refreshInterval ? { refreshInterval: pollingInterval } : undefined,
  );
}

export function useRunState(id: string | undefined) {
  return useSWR<RunProjection | null>(
    id ? queryKeys.runs.state(id) : null,
    () => apiNullableData(() => runInternalsApi.getRunState(id!)),
  );
}

export function useRunFiles(
  id: string | undefined,
  selection: RunFileSelection = runFileScopeSelection("committed"),
) {
  return useSWR<PaginatedRunFileList | null>(
    id ? queryKeys.runs.files(id, selection) : null,
    () =>
      apiNullableData(() =>
        selection.kind === "scope"
          ? runOutputsApi.listRunFiles(
              id!,
              undefined,
              undefined,
              selection.scope,
            )
          : runOutputsApi.listRunFiles(
              id!,
              undefined,
              undefined,
              undefined,
              selection.fromSha,
              selection.toSha,
            ),
      ),
    { keepPreviousData: true },
  );
}

export function useRunCommits(id: string | undefined) {
  return useSWR<PaginatedRunCommitList | null>(
    id ? queryKeys.runs.commits(id) : null,
    () => apiNullableData(() => runOutputsApi.listRunCommits(id!, 100)),
    { keepPreviousData: true },
  );
}

export function useRunStages(id: string | undefined) {
  return useSWR<PaginatedRunStageList | null>(
    id ? queryKeys.runs.stages(id) : null,
    () => apiNullableData(() => runInternalsApi.listRunStages(id!)),
  );
}

/**
 * The run's rendered graph SVG. `expand` is the comma-separated list of
 * subworkflow prefixes to draw as clusters (or `all`); omitted draws every
 * subworkflow collapsed. The previous SVG stays while an expand/collapse
 * refetches, so the graph never blanks.
 */
export function useRunGraph(
  id: string | undefined,
  direction?: RunGraphDirection,
  expand?: string,
) {
  // The collapsed render keeps the shared key, which run events invalidate.
  const key = id
    ? expand
      ? ([...queryKeys.runs.graph(id, direction), expand] as const)
      : queryKeys.runs.graph(id, direction)
    : null;
  return useSWR<string | null>(
    key,
    () => apiNullableData(() => runsApi.retrieveRunGraph(id!, direction, expand)),
    { keepPreviousData: true },
  );
}

/** Every workflow file the run's graph was built from: the root first, then imports. */
export function useRunGraphFiles(id: string | undefined) {
  return useSWR<RunGraphFilesResponse | null>(
    id ? ([...queryKeys.runs.graphSource(id), "files"] as const) : null,
    () => apiNullableData(() => runsApi.listRunGraphFiles(id!)),
  );
}

export function useRunGraphSource(id: string | undefined, enabled: boolean) {
  return useSWR<string | null>(
    id && enabled ? queryKeys.runs.graphSource(id) : null,
    () => apiNullableData(() => runsApi.retrieveRunGraphSource(id!)),
  );
}

export function useRunLogs(id: string | undefined, refreshInterval?: number) {
  return useSWR<string | null>(
    id ? queryKeys.runs.logs(id) : null,
    () => apiNullableData(() => runInternalsApi.getRunLogs(id!)),
    refreshInterval ? { refreshInterval } : undefined,
  );
}

export function useRunArtifacts(id: string | undefined) {
  return useSWR<RunArtifactListResponse | null>(
    id ? queryKeys.runs.artifacts(id) : null,
    () => apiNullableData(() => runInternalsApi.listRunArtifacts(id!)),
  );
}

export function useRunSettings<T = WorkflowSettings>(id: string | undefined) {
  return useSWR<T>(
    id ? queryKeys.runs.settings(id) : null,
    () => apiData(() => runInternalsApi.retrieveRunSettings(id!)) as Promise<T>,
    immutableOptions,
  );
}

export function useRunUsage(id: string | undefined) {
  return useSWR<RunUsage>(
    id ? queryKeys.runs.usage(id) : null,
    () => apiData(() => runOutputsApi.retrieveRunUsage(id!)),
  );
}

/** A provider's named machine sizes; fetched only when `kind` has them. */
export function useSandboxProviderSizes(kind: string | null) {
  return useSWR<SandboxSizeListResponse>(
    kind ? queryKeys.sandboxProviders.sizes(kind) : null,
    () => apiData(() => sandboxesApi.listSandboxProviderSizes(kind!)),
  );
}

/** The last hour of a running sandbox's load, read again every 30 seconds. */
export function useRunSandboxMetrics(id: string | undefined) {
  return useSWR<SandboxMetrics>(
    id ? queryKeys.runs.sandboxMetrics(id) : null,
    () => apiData(() => sandboxesApi.retrieveRunSandboxMetrics(id!, "1h")),
    { refreshInterval: 30_000, shouldRetryOnError: false },
  );
}

/** The state of a provider's account and its 31-day spend on Fabro's runs. */
export function useSandboxProviderAccount(kind: string | null) {
  return useSWR<SandboxProviderAccount>(
    kind ? queryKeys.sandboxProviders.account(kind) : null,
    () => apiData(() => sandboxesApi.retrieveSandboxProviderAccount(kind!)),
    { shouldRetryOnError: false },
  );
}

export function useRunSandboxDetails(id: string | undefined) {
  return useSWR<SandboxDetails | null>(
    id ? queryKeys.runs.sandbox(id) : null,
    () => apiNullableData(() => humanInTheLoopApi.retrieveRunSandbox(id!)),
  );
}

export function useSandboxFiles(
  id: string | undefined,
  path: string | undefined,
  depth?: number,
) {
  return useSWR<SandboxFileListResponse>(
    id && path ? queryKeys.runs.sandboxFiles(id, path, depth) : null,
    () => apiData(() => humanInTheLoopApi.listSandboxFiles(id!, path!, depth)),
    { keepPreviousData: true },
  );
}

export function useSandboxServices(id: string | undefined) {
  return useSWR<SandboxServiceListResponse>(
    id ? queryKeys.runs.sandboxServices(id) : null,
    () => apiData(() => humanInTheLoopApi.listSandboxServices(id!)),
    { keepPreviousData: true },
  );
}

export function useSandboxVncPreview(id: string | undefined, enabled: boolean) {
  return useSWR<VncPreviewResponse>(
    id && enabled ? queryKeys.runs.sandboxVnc(id) : null,
    () => apiData(() => humanInTheLoopApi.createSandboxVncPreview(id!)),
    { revalidateOnFocus: false, revalidateOnReconnect: false, shouldRetryOnError: false },
  );
}

export function useSandboxFile(
  id: string | undefined,
  path: string | null | undefined,
) {
  return useSWR<ArrayBuffer>(
    id && path ? queryKeys.runs.sandboxFile(id, path) : null,
    async () => {
      const url = `/api/v1/runs/${encodeURIComponent(id!)}/sandbox/file`;
      const response = await apiResponse(() =>
        generatedAxios.get<ArrayBuffer>(url, {
          params:       { path: path! },
          responseType: "arraybuffer",
        }),
      );
      return response.data;
    },
    { revalidateOnFocus: false, revalidateOnReconnect: false },
  );
}

export function useRunQuestions(id: string | undefined, enabled: boolean) {
  return useSWR<ApiQuestion[]>(
    id && enabled ? queryKeys.runs.questions(id, 25, 0) : null,
    async () => {
      const payload = await apiNullableData(() => humanInTheLoopApi.listRunQuestions(id!, 25, 0));
      return payload?.data ?? [];
    },
  );
}

// Fetches live pull request details from GitHub.
export function useRunPullRequest(
  id: string | undefined,
  options?: {
    refreshInterval?:   number | ((latest: PullRequestResponse | null | undefined) => number);
    dedupingInterval?:  number;
    revalidateOnFocus?: boolean;
  },
) {
  return useSWR<PullRequestResponse | null>(
    id ? queryKeys.runs.pullRequest(id) : null,
    () => apiNullableData(() => runsApi.getRunPullRequest(id!)),
    options,
  );
}

export function useRunStageContextWindow(
  id: string | undefined,
  stageId: string | undefined,
) {
  return useSWR<StageContextWindow | null>(
    id && stageId ? queryKeys.runs.stageContextWindow(id, stageId) : null,
    () => apiNullableData(() => runInternalsApi.getRunStageContextWindow(id!, stageId!)),
  );
}

const STREAM_PAGE_LIMIT = 1000;

/**
 * Every item of a run's stream (`GET /runs/{id}/events`). The first read
 * pages from the start; later ones ask only for what follows the last
 * `stream_seq` read, until a rewind resets it (`run-stream.ts`).
 */
export function fetchRunStream(id: string): Promise<RunStreamItem[]> {
  return readRunStream(id, (after) =>
    apiData(() => runInternalsApi.listRunEvents(id, STREAM_PAGE_LIMIT, after)),
  );
}

/** A run's stream: Petri's events and Fabro's platform records, in order. */
export function useRunStream(id: string | undefined) {
  return useSWR<RunStreamItem[]>(
    id ? queryKeys.runs.stream(id) : null,
    () => fetchRunStream(id!),
    // An unchanged stream is the same array, so identity is the comparison;
    // the default would hash every item on every revalidation.
    { compare: Object.is },
  );
}

function fetchRunCommandLog(
  id: string,
  stageId: string,
  offset: number,
  limit?: number,
) {
  return apiData<CommandLogResponse>(() =>
    runInternalsApi.getRunStageCommandLog(id, stageId, offset, limit),
  );
}

export function useRunStageLog(
  id: string | undefined,
  stageId: string | undefined,
  enabled: boolean,
) {
  return useSWR<CommandLogResponse>(
    enabled && id && stageId ? queryKeys.runs.stageLog(id, stageId) : null,
    () => apiData(() => runInternalsApi.getRunStageCommandLog(id!, stageId!)),
  );
}

export function useProjects() {
  return useSWR<ProjectListResponse>(
    queryKeys.projects.list(),
    () => apiData(() => projectsApi.listProjects()),
  );
}

export function useProject(id: string | undefined) {
  return useSWR<Project | null>(
    id ? queryKeys.projects.detail(id) : null,
    () => apiNullableData(() => projectsApi.retrieveProject(id!)),
  );
}

export interface AttentionOptions {
  mine?: boolean;
  refreshInterval?: number;
}

/** What needs a response on one project. */
export function useProjectAttention(id: string | undefined, opts: AttentionOptions = {}) {
  const mine = opts.mine ?? false;
  return useSWR<AttentionListResponse | null>(
    id ? queryKeys.projects.attention(id, mine) : null,
    () => apiNullableData(() => projectsApi.listProjectAttention(id!, mine)),
    { keepPreviousData: true, refreshInterval: opts.refreshInterval },
  );
}

/** What needs a response across every project. */
export function useAttention(opts: AttentionOptions = {}) {
  const mine = opts.mine ?? false;
  return useSWR<AttentionListResponse>(
    queryKeys.projects.allAttention(mine),
    () => apiData(() => projectsApi.listAttention(mine)),
    { refreshInterval: opts.refreshInterval },
  );
}

/** Everything a project's integration panels show. */
export function useProjectIntegrations(id: string | undefined) {
  return useSWR<ProjectIntegrations | null>(
    id ? queryKeys.projects.integrations(id) : null,
    () => apiNullableData(() => projectsApi.getProjectIntegrations(id!)),
    { revalidateOnFocus: false },
  );
}

/** The workflows on the project's default branch. */
export function useProjectWorkflows(id: string | undefined) {
  return useSWR<ProjectWorkflowCatalog | null>(
    id ? queryKeys.projects.workflows(id) : null,
    () => apiNullableData(() => projectsApi.listProjectWorkflows(id!)),
    { revalidateOnFocus: false },
  );
}

export interface ProjectRunsOptions {
  limit?: number;
  offset?: number;
  status?: BoardColumn[];
  sort?: ListRunsSortEnum;
  direction?: ListRunsDirectionEnum;
  refreshInterval?: number;
}

/** A page of the runs on a project's repository. */
export function useProjectRuns(id: string | undefined, opts: ProjectRunsOptions = {}) {
  const { refreshInterval, ...key } = opts;
  return useSWR<PaginatedRunList | null>(
    id ? queryKeys.projects.runs(id, key) : null,
    () =>
      apiNullableData(() =>
        projectsApi.listProjectRuns(
          id!,
          opts.limit,
          opts.offset,
          false,
          opts.status,
          opts.sort,
          opts.direction,
        ),
      ),
    { keepPreviousData: true, refreshInterval },
  );
}

export interface ReleasesPageOptions {
  limit: number;
  offset: number;
  /** One track's releases. Every track's without it. */
  track?: string;
}

/** Reading releases asks GitHub, so a refusal is shown rather than retried. */
const RELEASE_READ_OPTIONS = { shouldRetryOnError: false } as const;

/**
 * How often releases are read while one of them changes without a run to
 * follow: its pull request is merged on GitHub, the server cuts it, or a
 * deployment of it is going.
 */
const UNFOLLOWED_REFRESH_MS = 30_000;

function unfollowedRefresh(releases: readonly Release[]): number {
  return releases.some((release) => changesUnfollowed(release)) ? UNFOLLOWED_REFRESH_MS : 0;
}

/**
 * A page of a project's releases: the open ones first, then the history. The
 * list leaves out each release's changes and notes.
 */
export function useReleases(id: string | undefined, opts: ReleasesPageOptions) {
  return useSWR<PaginatedReleaseList>(
    id ? queryKeys.projects.releases(id, opts) : null,
    () =>
      apiData(() => releasesApi.listReleases(id!, opts.track, undefined, opts.limit, opts.offset)),
    {
      ...RELEASE_READ_OPTIONS,
      keepPreviousData: true,
      refreshInterval: (list) => unfollowedRefresh(list?.data ?? []),
    },
  );
}

/** One release, by its id or its tag, with its changes. Null when there is none. */
export function useRelease(id: string | undefined, release: string | undefined) {
  return useSWR<Release | null>(
    id && release ? queryKeys.projects.release(id, release) : null,
    () => apiNullableData(() => releasesApi.retrieveRelease(id!, release!)),
    {
      ...RELEASE_READ_OPTIONS,
      refreshInterval: (data) => unfollowedRefresh(data ? [data] : []),
    },
  );
}

/** Every deployment of a release. Read only once `wanted`. */
export function useReleaseDeployments(id: string, release: string, wanted: boolean) {
  return useSWR<ReleaseDeployments>(
    wanted ? queryKeys.projects.releaseDeployments(id, release) : null,
    () => apiData(() => releasesApi.listReleaseDeployments(id, release)),
    {
      ...RELEASE_READ_OPTIONS,
      refreshInterval: (list) =>
        list?.data.some((deployment) => isDeploying(deployment)) ? UNFOLLOWED_REFRESH_MS : 0,
    },
  );
}

/**
 * A track's release metrics over the last `days`, or one release's own
 * figures with `release`.
 */
export function useReleaseMetrics(
  id: string | undefined,
  opts: { track?: string; days?: number; release?: string },
) {
  return useSWR<ReleaseMetrics>(
    id ? queryKeys.projects.releaseMetrics(id, opts) : null,
    () => apiData(() => releasesApi.getReleaseMetrics(id!, opts.track, opts.days, opts.release)),
    { ...RELEASE_READ_OPTIONS, keepPreviousData: true },
  );
}

/** What is on the default branch and in no release of `track`, or of the default track. */
export function useUnreleased(id: string | undefined, track?: string) {
  return useSWR<UnreleasedChanges>(
    id ? queryKeys.projects.unreleased(id, track) : null,
    () => apiData(() => releasesApi.getUnreleasedChanges(id!, track)),
    RELEASE_READ_OPTIONS,
  );
}

/** The work intended for the project's releases, and what may be done with it. */
export function usePlannedItems(id: string | undefined) {
  return useSWR<PlannedItemListResponse>(
    id ? queryKeys.projects.plannedItems(id) : null,
    () => apiData(() => releasesApi.listPlannedItems(id!)),
    RELEASE_READ_OPTIONS,
  );
}

/** How a project tags and versions its releases. */
export function useReleaseTracks(id: string | undefined) {
  return useSWR<ReleaseTrackListResponse>(
    id ? queryKeys.projects.releaseTracks(id) : null,
    () => apiData(() => releasesApi.listReleaseTracks(id!)),
    { revalidateOnFocus: false },
  );
}

export function useAutomations() {
  return useSWR<AutomationListResponse>(
    queryKeys.automations.list(),
    () => apiData(() => automationsApi.listAutomations()),
  );
}

export function useAutomation(id: string | undefined) {
  return useSWR<Automation | null>(
    id ? queryKeys.automations.detail(id) : null,
    () => apiNullableData(() => automationsApi.retrieveAutomation(id!)),
  );
}

export interface AutomationRunsPageOptions {
  limit?:  number;
  offset?: number;
}

export function useAutomationRuns(id: string | undefined, opts: AutomationRunsPageOptions = {}) {
  return useSWR<PaginatedRunList | null>(
    id ? queryKeys.automations.runs(id, opts) : null,
    () => apiNullableData(() => automationsApi.listAutomationRuns(id!, opts.limit, opts.offset)),
    { keepPreviousData: true },
  );
}

export function useEnvironments() {
  return useSWR<EnvironmentListResponse>(
    queryKeys.environments.list(),
    () => apiData(() => environmentsApi.listEnvironments()),
  );
}

export function useEnvironment(id: string | undefined) {
  return useSWR<Environment | null>(
    id ? queryKeys.environments.detail(id) : null,
    id ? () => apiNullableData(() => environmentsApi.retrieveEnvironment(id)) : null,
  );
}

export function useMcpServers() {
  return useSWR<McpServerListResponse>(
    queryKeys.mcpServers.list(),
    () => apiData(() => mcpServersApi.listMcpServers()),
  );
}

export function useMcpServer(id: string | undefined) {
  return useSWR<McpServer | null>(
    id ? queryKeys.mcpServers.detail(id) : null,
    id ? () => apiNullableData(() => mcpServersApi.retrieveMcpServer(id)) : null,
  );
}

export function useAcpAgents() {
  return useSWR<AcpAgentListResponse>(
    queryKeys.acpAgents.list(),
    () => apiData(() => acpAgentsApi.listAcpAgents()),
  );
}

export function useAcpAgent(id: string | undefined) {
  return useSWR<AcpAgent | null>(
    id ? queryKeys.acpAgents.detail(id) : null,
    id ? () => apiNullableData(() => acpAgentsApi.retrieveAcpAgent(id)) : null,
  );
}

/**
 * The shared ACP credentials check: on a server with GitHub sign-in, each
 * account credential more than one person can reach.
 */
export function useAcpSharedCredentialsCheck() {
  return useSWR<DiagnosticsCheck>(
    queryKeys.acpAgents.sharedCredentials(),
    () => apiData(() => acpAgentsApi.checkAcpSharedCredentials()),
  );
}

export function useRunAgentDefault() {
  return useSWR<RunAgentDefault>(
    queryKeys.acpAgents.runDefault(),
    () => apiData(() => acpAgentsApi.retrieveRunAgentDefault()),
  );
}

export function useWorkflows() {
  return useSWR<PaginatedWorkflowListResponse | null>(
    queryKeys.workflows.list(),
    () => apiNullableData(() => workflowsApi.listWorkflows()),
    immutableOptions,
  );
}

export function useWorkflow(name: string | undefined) {
  return useSWR<WorkflowDetailResponse | null>(
    name ? queryKeys.workflows.detail(name) : null,
    () => apiNullableData(() => workflowsApi.retrieveWorkflow(name!)),
    immutableOptions,
  );
}

export function useWorkflowRuns(name: string | undefined) {
  return useSWR<PaginatedRunList | null>(
    name ? queryKeys.workflows.runs(name) : null,
    () => apiNullableData(() => workflowsApi.listWorkflowRuns(name!)),
  );
}

export function useInsightsQueries() {
  return useSWR(
    queryKeys.insights.queries(),
    () => apiData(() => insightsApi.listSavedQueries()),
    immutableOptions,
  );
}

export function useInsightsHistory() {
  return useSWR(
    queryKeys.insights.history(),
    () => apiData(() => insightsApi.listQueryHistory()),
    immutableOptions,
  );
}

export function useServerSettings() {
  return useSWR<ServerSettings>(
    queryKeys.settings.server(),
    () => apiData(() => settingsApi.retrieveServerSettings()),
    immutableOptions,
  );
}

/** The provider catalog; `enabled: false` skips the request. */
export function useProviders({ enabled = true }: { enabled?: boolean } = {}) {
  return useSWR<ProviderList>(
    enabled ? queryKeys.providers.list() : null,
    () => apiData(() => modelsApi.listProviders()),
    immutableOptions,
  );
}

export function useModels(provider: string, query: string) {
  return useSWR<PaginatedEnvelope<Model>>(
    queryKeys.models.list(provider, query),
    () =>
      fetchAllPages("models", (limit, offset) =>
        apiData(() =>
          modelsApi.listModels(
            provider || undefined,
            query || undefined,
            limit,
            offset,
          ),
        ),
      ),
    immutableOptions,
  );
}

export function useRunModelDefault() {
  return useSWR<RunModelDefault>(
    queryKeys.models.runDefault(),
    () => apiData(() => modelsApi.retrieveRunModelDefault()),
  );
}

/// Every `useModels` list, whatever its provider filter and query: the
/// predicate the default model's mutations revalidate with.
export function isModelListKey(key: unknown): boolean {
  return Array.isArray(key) && key[0] === "models" && key[1] === "list";
}

export function useSecrets() {
  return useSWR<SecretListResponse>(
    queryKeys.secrets.list(),
    () => apiData(() => secretsApi.listSecrets()),
  );
}

export function useVariables() {
  return useSWR<VariableListResponse>(
    queryKeys.variables.list(),
    () => apiData(() => variablesApi.listVariables()),
  );
}

export function useVariable(name: string | undefined) {
  return useSWR<Variable | null>(
    name ? queryKeys.variables.detail(name) : null,
    () => apiNullableData(() => variablesApi.getVariable(name!)),
  );
}
