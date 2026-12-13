# Project setup in the web UI: implementation plan

Status: revision 3. Revision 2 followed an external review (Gemini 4 Neon,
section 9). Revision 3 applies the owner's decision that the wizard works only
with repositories that already exist: creating a repository is out of scope.

Companion to `docs/internal/project-init-plan.md`, which covers the CLI
(`fabro init`, `fabro repo analyze`) and the `fabro-scaffold` crate this plan
builds on.

## What was built

Phases 1 to 3 are implemented and uncommitted on `project-init`; phase 4 is
not started.

- **Scaffold** (`lib/components/fabro-scaffold`): `guard.rs` checks every
  path component with `symlink_metadata` and caps manifest reads at 1 MiB.
  Detection, `write_files` and the new `existing_file` use it. `dotstr` and
  the new `oneline` filter strip control characters, and the templates apply
  them to the default branch, project name and registry names.
  `overrides.rs` adds `CommandOverride`/`CommandSlot` and `apply_overrides`,
  with D1 validation. The canonical types gained serde derives.
- **GitHub** (`fabro-github/src/repositories.rs`): the D5 functions, each with
  a `_with_client` form, tested against a mock HTTP client.
- **Server**:
  - `repo_host.rs` holds the trait and `GithubRepoHost`.
  - `project_setup/` holds the jobs, cache, limits and listing in `mod.rs`,
    `analysis.rs`, `pipeline.rs` (preview and apply) and `validate.rs`. The
    CLI's `repo init` now calls `validate.rs`.
  - `git_checkout.rs` adds `GitIsolation` (no hooks, no symlinks, no system
    or global config, LFS smudge off, `protocol.file.allow=never`), cache
    eviction, and `push_initial_commit`, which never forces.
  - Handlers live in `server/handler/project_setup.rs`, with demo stubs in
    `demo/project_setup.rs`.
  - The OpenAPI spec has the six routes. The 14 `with_replacement` types are
    covered by `fabro-api/tests/project_setup_round_trip.rs`.
- **Web** (`apps/fabro-web`):
  - The wizard primitives moved to `app/components/wizard/`; `Stepper` now
    takes `steps` and `ariaLabel`. `RepositoryPicker` is there too.
  - The wizard is in `routes/repository-setup.tsx`, its state in
    `lib/project-setup.ts`, and the file review in
    `components/project-setup/file-review.tsx`.
  - Entry points: the Runs toolbar, the Runs empty state, and Settings →
    Integrations.
- **Docs**: `docs/public/getting-started/repository-setup.mdx`.

Departures from the plan:

- **API names.**
  - Replaced schemas are prefixed `Project*` (for example `ProjectProfile`),
    to avoid clashing with existing schema names.
  - The analysis request's `ref` is `branch`.
  - The repository list's emptiness flag is `empty_hint`, taken from GitHub's
    `size == 0`. Analysis decides emptiness through the API.
  - Diagnostics are `ProjectSetupDiagnostic { workflow, diagnostic: WorkflowDiagnostic }`.
- **Override text** also refuses `{%` and `{#`, not only `{{`. The toolchain
  slot cannot be overridden; it is shown read-only under "Advanced".
- **Size cap** is a constant in `ProjectSetupLimits` (2 GiB), not a setting.
- **Moved head.** Preview and apply fetch the branch and compare the resolved
  commit with `head_sha` (409 `head_moved`), instead of fetching by SHA.
- **Commit authorship.** Git Data commits omit the author, so an App's commits
  can show as verified. The `git init` path uses Fabro's default git identity.
- **Mode mismatch.** Apply also refuses a `mode` that does not match what the
  server finds (409).
- **Pull request failure.** A pull request that fails after its branch was
  created returns 502 `pull_request_failed`, naming the branch.
- **Module split.** `preview.rs` and `apply.rs` are one `pipeline.rs`,
  because they share every step but the commit.
- **Test isolation.** In-crate tests construct `ProjectSetup` with local
  transport allowed. The strict refusal of local remotes is tested in
  `git_checkout`.
- **Settings link.** The Settings → Integrations link is a plain anchor, so
  the existing route test, which renders without a router, stays unchanged.
- **Commands step.** It reads the base profile from a preview with no
  overrides, because preset stacks' commands live on the server.

Not done or not verified:

- None of the Phase 0 spikes ran (they need real credentials). Unverified
  against real GitHub:
  - Git Data commits with App and token credentials; verified-commit display;
    behavior under branch protection and signed-commit rules.
  - The `workflows` permission error for rendered paths.
  - The 409 emptiness check on real empty repositories.
  - `git init` + push with both credential kinds.
  - The contents-API seed alternative was not tried.
  - Listing cost for large or multiple installations.
- GitHub calls are covered only by mock tests; git by local bare
  repositories.
- Analysis jobs are in memory: they do not survive a restart or span
  replicas.

Code review (Gemini 4 Neon) and what followed:

- Fixed: the staging file of `write_files` is created exclusively, so a
  symlink at that name is never written through, and a non-file in the way is
  refused; directories named like template syntax or holding control
  characters are not searched by detection; a full analysis map evicts its
  oldest finished job instead of refusing for 30 minutes, and an expired job
  is no longer served; clones and checkouts left by an earlier server process
  are cleared on first use, and the sweep also runs before each checkout; the
  clone cache keys repositories case-insensitively; git runs with `LC_ALL=C`
  so push rejections are recognized in any locale; branch names git refuses
  (`.`, trailing `.`, `.lock` segments) are refused up front; raw git output
  is no longer traced, only which step failed; `pull_request_failed` is
  always 502.
- Fixed in the web app: a finished analysis is not polled again; polling
  errors are shown with "Try again"; a new analysis drops the stack and
  command edits chosen for the old one; "Start over" resets the repository
  form; the store keeps working when sessionStorage refuses writes; stored
  state is validated field by field; primary buttons are disabled while a
  step cannot be completed; the commands and apply steps handle a moved
  repository and preview errors; one `h1` per page; stack descriptions match
  the presets.
- Not changed: file access is checked per path component with
  `symlink_metadata`, not opened through directory handles, so a process that
  can change the directory between the check and the use could still win a
  race. On the server the checkout is private to the request and written with
  `core.symlinks=false`; in the CLI it is the user's own directory. The
  repository list lock is still held while the list is fetched, which makes
  concurrent callers share one fetch. Idle clones are swept on the next
  analysis or checkout, not on a timer. An initial commit can still land on
  the default branch if someone pushes only to another branch in the moment
  between the emptiness check and the push.

## 1. Goal

From the web UI, a signed-in user can set up a repository for Fabro without a
terminal:

- **Greenfield.** Pick an existing repository that holds no code yet, choose a
  stack and options, and have the workflow pack committed.
- **Brownfield.** Pick a repository that already holds a codebase. The server
  analyzes its build tooling, the user confirms or edits the detected commands,
  and the tailored workflow pack arrives as a pull request.

Both journeys are one guided wizard in `apps/fabro-web`, built from the same
components and tokens as the rest of the app. GitHub is the only provider in
this plan; the seams are placed so a second provider adds an implementation,
not a redesign.

Non-goals: creating repositories (the user creates the repository on the
provider first; the wizard only tells empty repositories from ones with a
project), a server-side "project" record (the server has none and this plan
does not add one), free-form editing of generated files in the browser,
`apps/fabro-web-v2`, and writing `.github/workflows/*` (the GitHub App
deliberately has no `workflows` permission).

## 2. What exists today (verified in source)

| Area | Fact | Where |
| --- | --- | --- |
| Scaffold | `detect(root: &Path) -> Profile` reads a local directory; `render(&ScaffoldRequest) -> Vec<RenderedFile>`; `write_files` | `lib/components/fabro-scaffold` |
| Scaffold gaps | `detect` follows symlinks and reads manifests with no size cap (`detect.rs:157`); `write_files` follows symlinks (`write.rs:32`); `default_branch` reaches DOT attributes without the `dotstr` filter and `private_registries` reaches a TOML comment raw; `dotstr` escapes only `\` and `"` (`render.rs:237`) | |
| Validation | Generated workflows are checked by bundling (`fabro_manifest::build_run_manifest`) and `fabro_server::manifest_validation::validate_manifest`. The CLI's `validate_rendered` already calls into `fabro-server`; it does blocking file I/O | `fabro-cli/src/commands/repo/init.rs:284` |
| Server checkout | `GitRepoCache::prepare_worktree` keeps a bare `--depth 1` clone per repo and adds a worktree the caller owns (worktrees are not cached; the cache has no eviction). `resolve_git_read_auth_config` gives a read-only token. Git runs with `GIT_TERMINAL_PROMPT=0` and no other isolation. The automation materializer already uses it | `fabro-server/src/git_checkout.rs:90-365`, `automation_materializer.rs:154,213` |
| GitHub client | Has: installation tokens with arbitrary permissions, `create_pull_request`, `find_open_pull_request` (matches only a known head SHA), `branch_head_sha`, `check_app_installed`, clone credentials. Lacks: list repositories, list installations, create repository, contents or tree read, Git Data API, branch ref creation. `installation_url(owner)` builds an organization-only URL | `lib/components/fabro-github/src/lib.rs` |
| Credentials | `GitHubCredentials::{App, Pat, Installation}`; App manifest grants `contents: write`, `pull_requests: write`, `metadata: read` and others, no `administration`, no `workflows` | `fabro-server/src/install.rs:2037` |
| Repo endpoint | `GET /api/v1/repos/github/{owner}/{name}` returns `accessible`, `default_branch`, `private`, `permissions`, `install_url`. Generated TS client has it; the web app does not use it | `handler/system.rs:445` |
| API conventions | Collections page with `page[limit]`/`page[offset]` and `{data, meta: {has_more, total?}}` | `fabro-api.yaml:816`, `:6322` |
| Async pattern | PR creation returns 202 with `Location` and `Retry-After`; a supervisor does the work; the client polls | `handler/pull_requests.rs:380`, `server/pull_request_supervisor.rs` |
| Auth | `RequiredUser` = any authenticated user. No roles | `principal_middleware.rs:62` |
| Web wizard | `app/install-app.tsx` holds an unexported `Stepper` (hardcoded steps and `aria-label`), `StepPanel`, `CardPicker`, `OptionCard`, `SummaryRow`, `Field`, `HelpDisclosure`, with a `useReducer` controller and one URL per step | `apps/fabro-web/app/install-app.tsx:1455-2170` |
| Web forms | `Panel`, `Row`, `Badge` in `components/settings-panel.tsx` (its `Toggle` is a read-only status label, not a control); `INPUT_CLASS`, button classes, `ErrorMessage`, `ConfirmDialog` in `components/ui.tsx`; `EmptyState`, `ErrorState`, `LoadingState` in `components/state.tsx` | |
| Web files | Diff viewers from `@pierre/diffs` in `routes/run-files.tsx`; `run-files/file-tree-sidebar.tsx` is tied to the run `FileDiff` shape; `components/collapsible-file.tsx` shows one file | |
| Web data | SWR reads in `lib/queries.ts`, writes inline in handlers through `apiData`; no direct `useEffect` (`docs/internal/react-effects-policy.md`) | |
| Repo picker | None. Automations take a text `owner/repo` field; `/automations/new` reads only `?from_run=` | `components/automation-form.tsx:426`, `routes/automations-new.tsx:34` |
| Demo mode | `X-Fabro-Demo: 1` routes to a demo router. Routes it does not list fall through (404); the conformance test does not cover the demo router, so parity is not enforced | `handler/mod.rs:90`, `demo/mod.rs` |

## 3. Design decisions

### D1. The wizard is stateless on the server, and the server never trusts a client profile

Wizard state lives in the browser, in a `useReducer` mirrored to
`sessionStorage`. The server offers list, analyze, preview and apply.

`preview` and `apply` do not accept a `Profile`. They take the repository, the
head SHA, the pack, gates, stack (empty repositories only) and a list of
**command overrides** `{root, kind, slot, run}`. The server re-runs detection
at that SHA, derives the repository facts (default branch, remote, private
registries, agent docs) itself, applies the overrides, and renders. So the
only client text that reaches a generated file is a command string, and the
server writes only what `fabro_scaffold::render` produces at paths the
scaffold chooses.

Override validation: `root` must match a detected ecosystem; `run` is a single
line, at most 2,000 characters, no control characters, and no `{{`
(so an edit cannot introduce a run-time `{{ secrets.* }}` reference).

### D2. Analysis is deterministic detection over a hardened server-side checkout

`fabro_scaffold::detect` runs against a worktree from a `GitRepoCache`.
Analysis is a small asynchronous job: `POST` returns 202 with an id, the client
polls. Jobs are held in memory with a TTL and a maximum count; a restart loses
them and the client re-requests.

Before any clone the server asks the provider for repository metadata and
refuses repositories over the size cap, and decides emptiness through the API
(`GET /repos/{o}/{r}/commits?per_page=1` answering 409), never by cloning.
Empty repositories skip the checkout entirely.

Hardening, done before the endpoint exists:

- `detect` and `write_files` use `symlink_metadata`, refuse symlinks on any
  path component, and cap each manifest read at 1 MiB.
- Server git commands for this feature run with `GIT_CONFIG_NOSYSTEM=1`,
  `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_LFS_SKIP_SMUDGE=1`,
  `-c core.symlinks=false`, `-c core.hooksPath=/dev/null`,
  `-c protocol.file.allow=never`.
- Project setup uses its own `GitRepoCache` under a dedicated cache root that
  the TTL sweep deletes, so it cannot grow the shared automation cache without
  bound.
- Templates: `default_branch` goes through `dotstr`; `dotstr` and the TOML
  comment path reject or strip control characters and newlines.

Rejected: reading manifests through the contents API (many round trips,
provider-specific) and running analysis as a sandboxed workflow run (minutes
instead of seconds, needs a working sandbox and model before anything is set
up). Agent-driven tuning stays an optional later step (phase 4).

### D3. Files are committed through the provider, not from a server working copy

The provider seam (D4) has a `commit_files` operation. For GitHub:

- **Non-empty repository:** the Git Data API: create blobs, a tree on top of
  the base tree, a commit, and a branch ref. No clone, no token on disk, no
  contention with the bare-clone cache, fast enough to stay synchronous, and
  commits made with an App installation token are marked verified, which
  matters for repositories that require signed commits. The branch is
  `fabro/project-setup`, with a numeric suffix when taken; then
  `create_pull_request`.
- **Empty repository:** the Git Data API refuses an empty repository. The
  server runs `git init` in a fresh temporary directory, commits with the
  Fabro checkpoint identity, and pushes to the default branch, passing
  credentials only through git's environment-based auth config (never in the
  URL) and redacting output with the existing `redact_git_output`. No pull
  request: there is nothing to diff against, and the review step says so.

Idempotency: the server never pushes onto or force-updates an existing branch.
`preview` reports any open pull request whose head starts with
`fabro/project-setup` (a new listing call, since `find_open_pull_request`
needs a known head SHA), and the review step shows it with a link so the user
can choose to use that one instead of opening another.

`apply` takes the `head_sha` from analysis (null for an empty repository). If
the branch moved, or an empty repository is no longer empty, the server
answers 409 and the client re-analyzes.

### D4. A narrow provider seam

A trait in `fabro-server` (not a new crate until a second provider exists):

```rust
#[async_trait]
trait RepoHost {
    fn id(&self) -> RepoHostId;                       // strum enum: Github
    async fn capabilities(&self) -> RepoHostCapabilities;
    async fn list_repositories(&self, query: RepoQuery) -> Result<Page<RepoSummary>>;
    async fn repository(&self, slug: &RepoSlug) -> Result<RepoDetail>; // default branch, size, empty?, head sha
    async fn read_credentials(&self, slug: &RepoSlug) -> Result<GitCloneCredentials>;
    async fn commit_files(&self, req: CommitFiles) -> Result<CommitRef>; // new branch or initial commit
    async fn open_setup_pull_requests(&self, slug: &RepoSlug) -> Result<Vec<PullRequestRef>>;
    async fn open_pull_request(&self, req: OpenPr) -> Result<PullRequestRef>;
}
```

A future host without a commit API can implement `commit_files` with
clone-and-push. Clone, detect, render and validate are provider neutral.

### D5. Existing repositories only; empty versus has a project

The wizard never creates a repository. It lists the repositories the
credential reaches and classifies the chosen one:

- **Empty**: no commits (the 409 emptiness check in D2). Greenfield journey:
  stack picker, initial commit.
- **Has a project**: at least one commit. Brownfield journey: analysis, pull
  request. A repository with commits but no detectable build tooling (for
  example only a README) is still this case; detection falls back to Generic
  and the user may pick a stack preset instead.

The repository step tells a user who has no repository yet to create one on
the provider and come back, with a link.

New `fabro-github` functions: list installations, list installation
repositories, list user repositories, repository detail, create
blob/tree/commit/ref, list open pull requests by head prefix. The host-level
install link is `https://github.com/apps/{slug}/installations/new` (the
existing `installation_url(owner)` is organization-only).

### D6. Type ownership

`Profile`, `Ecosystem`, `Commands`, `Command`, `EcosystemKind`,
`CommandSource`, `Confidence`, `RepoFacts`, `Gates`, `GatePolicy`, `Pack` and
`Stack` in `fabro-scaffold` are the canonical types. Add the missing
`Serialize`/`Deserialize` derives, describe them in OpenAPI, and reuse them
through `with_replacement(...)` in `fabro-api/build.rs`, each with a
type-identity and JSON-parity test. `fabro-api` already depends on a component
crate (`fabro-automation`), so the dependency direction is established.

### D7. Authorization

Any authenticated user may run the wizard, the same bar as starting a run that
opens a pull request. `apply` is logged with the acting principal.

## 4. API

New tag `Project setup` in `docs/public/api-reference/fabro-api.yaml`. All
routes require `RequiredUser`. Repository routes extend the existing
`/repos/github/...` namespace instead of adding a second one.

| Method and path | Purpose | Response |
| --- | --- | --- |
| `GET /api/v1/repo-hosts` | Configured hosts, strategy, capabilities, `install_url` | 200 list |
| `GET /api/v1/repos/{host}?query=&page[limit]=&page[offset]=` | Repositories the credential reaches | 200 `{data[{slug, private, default_branch, empty?, pushed_at}], meta}` |
| `POST /api/v1/project-setup/analyses` | Start analysis `{host, repository, ref?}` | 202 `{id}` + `Location`, `Retry-After` |
| `GET /api/v1/project-setup/analyses/{id}` | Poll | 200 `{status, head_sha?, empty, profile?, existing_fabro_files[], error?}`; 404 after TTL or restart |
| `POST /api/v1/project-setup/preview` | Render and validate `{host, repository, head_sha?, pack, stack?, gates, command_overrides[], overwrite}` | 200 `{files[{path, status: create\|overwrite\|skip, contents, existing_contents?}], diagnostics[], warnings[], open_setup_pull_requests[]}` |
| `POST /api/v1/project-setup/apply` | Preview body plus `mode: pull_request\|initial_commit` | 201 `{commit_sha, branch, pull_request?{number, html_url}}`; 409 `head_moved`; 422 on validation errors or when every file would be skipped |

Notes:

- The repository list is fetched from GitHub in full up to a cap (1,000),
  cached briefly per credential, and filtered and paged in memory, because
  GitHub's installation listing has no search.
- `owner` and `name` go through the existing `validate_github_slug`.
- `preview` and `apply` prepare a worktree from the setup cache (a delta fetch
  when the bare clone exists) and run detection, rendering and validation
  inside `spawn_blocking`.
- Diagnostics reuse the existing `Diagnostic` schema if its shape fits.
- Errors use `ApiError::with_code` with curated messages; internal errors keep
  their source chain and are logged.
- Demo router: stubs for all six routes with two repositories (one empty,
  one with a Rust and Node profile). Demo `apply` returns a fake pull request
  and writes nothing. The conformance test's `resolve_path` gains the new
  path parameters.

## 5. Server implementation

- `fabro-scaffold`: symlink and size hardening, template escaping fixes,
  missing serde derives, command-override application. These also benefit the
  CLI and land first.
- `fabro-github`: the functions listed in D5, each with a `_with_client`
  variant and mock-server tests like the existing ones.
- `fabro-server/src/repo_host.rs`: the trait and `GithubRepoHost`.
- `fabro-server/src/project_setup/`:
  - `analysis.rs`: bounded job map, TTL sweep that also deletes the setup
    cache, bounded concurrency, per-repo dedupe.
  - `preview.rs`: detection, overrides, `render`, per-file status, validation.
  - `apply.rs`: re-checks head and emptiness, calls `commit_files`, opens the
    pull request.
  - `validate.rs`: the body of the CLI's `validate_rendered`, moved here and
    called by both, so there is one implementation.
- `handler/project_setup.rs`, additions to the repos handler, merged in
  `handler/mod.rs`.
- Logging per `docs/internal/logging-strategy.md`: `info!` on analysis start
  and finish and on apply (repository, branch, mode, principal). Never log
  tokens or authenticated URLs.
- Limits: size cap checked through the API before cloning (setting, default
  2 GiB), 120 s analysis timeout.

Server tests: symlinked manifests and a symlinked `.fabro` are refused;
newline in a private-registry name and a quote in a branch name cannot alter
generated TOML or DOT; overrides with control characters or `{{` are refused;
git error output is redacted; oversized repositories are refused before
cloning; 409 when the head moved and when an empty repository gained a commit;
all-skip apply is refused; JSON parity for every `with_replacement`.

## 6. Web implementation (`apps/fabro-web`)

### 6.1 Shared wizard components

Extract from `install-app.tsx` into `app/components/wizard/`: `Stepper`
(now taking `steps` and `ariaLabel` props), `StepPanel`, `CardPicker`,
`OptionCard`, `SummaryRow`, `Field`, `HelpDisclosure`. The install wizard
imports them back; its behavior and tests do not change. A pure move, its own
commit.

### 6.2 Routes and entry points

- `/repositories/setup` (redirects to the first step) and
  `/repositories/setup/:step`, one URL per step, `handle.wide`.
- Entry points: a "Set up a repository" button on the Runs page header and in
  its empty state, and a link in the GitHub panel of Settings → Integrations.
  No new top-level navigation item, since there is no repository list page.
- With no repo host configured, the first step shows `EmptyState` linking to
  Settings → Integrations.

### 6.3 Steps

1. **Repository.** A headlessui `Combobox` over the list endpoint with
   debounced search, showing visibility and an "Empty" or "Has code" badge,
   then a branch field defaulted to the default branch (hidden for an empty
   repository). Two persistent lines under the picker: "Don't see your
   repository? Give the GitHub App access to it" linking to `install_url`,
   and "Need a new repository? Create it on GitHub, then come back" linking
   to GitHub. `RepositoryPicker` is a shared component so the automation form
   can adopt it later.
2. **Analysis.** Started by step 1's submit handler. Polls with SWR
   `refreshInterval` only; the status region is `aria-live="polite"`. A 404
   while polling (server restarted) restarts the analysis once, then shows an
   error with "Try again".
   - Empty repository: "This repository is empty", then a stack `CardPicker`.
   - Has a project: one `Panel` per detected ecosystem, plus warnings
     (private registries, existing `.fabro` files). When nothing is detected,
     say so and offer the stack `CardPicker`, with Generic preselected and an
     explanation of the two scripts the user will fill in.
3. **Workflow options.** Pack `CardPicker` (Delivery workflows / Minimal).
   For the delivery pack, three gates as headlessui `RadioGroup`s
   (Off / Optional / Required), each with a one-sentence description of when
   a person is asked to approve, matching the CLI wording and defaults. A note
   that automatic pull requests need a Docker or Daytona environment, linking
   to Settings → Environments.
4. **Commands.** Skipped for the Minimal pack, which uses none. A `Panel` with
   a `Row` per slot (setup, format check, build, lint, typecheck, test) per
   ecosystem: monospace input, `Badge` for source and confidence, evidence as
   helper text. Edits are sent as overrides. The toolchain installer sits
   under an "Advanced" disclosure, as the CLI does not offer it for editing.
   A missing test command shows the CLI's warning.
5. **Review.** Calls `preview`. Left: a small file list with a status badge
   per file (a new component fed by the preview response; the run file tree is
   tied to run diffs). Right: contents for new files, `@pierre/diffs` for
   overwrites. Above: diagnostics, warnings, and any setup pull request already
   open. Errors disable the primary button. A headlessui `Switch` for
   "Overwrite existing Fabro files" re-requests the preview.
6. **Apply.** "Open pull request", or for an empty repository "Commit to
   `<default branch>`" behind a `ConfirmDialog`. Result screen: the pull
   request link and commit, a clear statement that the workflows are usable on
   the default branch only after the pull request is merged, and the CLI
   commands to start the first run. On 409: explain and offer "Analyze again".

### 6.4 State and policy

- `useProjectSetupController()` holds the reducer. `sessionStorage` is read
  through `useSyncExternalStore` and written in event handlers. "Start over"
  clears it.
- Step guards derive from state during render and redirect to the earliest
  incomplete step.
- Reads are SWR hooks in `lib/queries.ts`; writes are in event handlers with
  `apiData`, toast on success, `ErrorMessage` on failure. `ReposApi` and the
  new API objects are instantiated in `lib/api-client.ts`.
- No direct `useEffect`.

### 6.5 Web tests

Colocated `*.test.tsx` with `bun test --isolate`: reducer transitions, step
guards, command edits become overrides, Minimal skips the commands step,
review disables apply on diagnostics and shows an existing setup pull request,
the empty-repository branch (stack picker, commit confirmation), 409 handling, recovery from a 404 while polling. The
extraction commit keeps the install wizard tests green unchanged.

## 7. Phases

**Phase 0: spikes.**
1. Git Data API with an App installation token and with a token: verified
   commits, behavior under branch protection and signed-commit rules, and the
   error when a rendered path would need the `workflows` permission.
2. Empty repository: confirm the 409 emptiness check; `git init` + push with
   both credential kinds. Try the alternative of one contents-API seed commit
   followed by a Git Data commit, which would remove server-side pushing
   entirely; adopt it if it works.
3. Repository listing: paging cost for large installations, and listing across
   several installations.

**Phase 1: foundations.** Scaffold hardening and escaping fixes (ships to the
CLI too); serde derives and `with_replacement`; shared validation module; git
isolation flags; wizard component extraction.

**Phase 2: brownfield.** GitHub client additions; repo host trait; analysis,
preview, apply in pull request mode; wizard with an existing repository; demo
stubs; docs page.

**Phase 3: greenfield.** Empty-repository path, stack picker, initial commit.

**Phase 4 (optional, separate decisions).** `RepositoryPicker` in the
automation form and a `?repo=` deep link from the result screen to a new
`deliver` automation. Agent-assisted tuning: a "Refine with an agent" action
that starts a real run of an embedded `onboard` workflow against the setup
branch, runs the generated checks in a sandbox, fixes commands that fail, and
pushes to the same pull request.

## 8. Risks and open questions

- **Write power.** Any signed-in user can open a pull request on, or push an
  initial commit to, any repository the integration reaches. The initial
  commit lands on a default branch without review; it is allowed only when the
  server itself finds the repository empty at apply time, behind a
  confirmation, and is logged.
- **In-memory analysis jobs** do not survive restart or span replicas.
  Acceptable for the single-tenant model.
- **Clone cost** for very large repositories even at depth 1; partial clone
  with sparse paths is the next step if the size cap proves too blunt.
- **No start-a-run page** in the web app (`routes/start.tsx` is a mockup), so
  the wizard ends by pointing at the CLI rather than at a first run.

## 9. Review outcome

Reviewed by Gemini 4 Neon against the source. Its factual claims that this
revision relies on were re-checked in the code.

Accepted:

- Symlink-following and uncapped reads in `detect`/`write_files`, and
  unisolated server git: hardening is now a precondition (D2, phase 1).
- A client-supplied `Profile` could inject into TOML and DOT. Went further
  than the suggestion: the client now sends only command overrides (D1), and
  the template escaping gaps are fixed at the source.
- Commit through the Git Data API instead of a server clone and push, for
  verified commits and no second clone; `git init` + push only for empty
  repositories (D3). The contradictory idempotency rule is replaced by "never
  touch an existing branch, show the open pull request".
- Emptiness and size are checked through the API before cloning; worktrees
  are not cached (the draft was wrong); the job map is bounded; project setup
  gets its own evictable clone cache instead of an LRU added to the shared one.
- Corrections to section 2: `Toggle` is a status label, the demo router falls
  through to 404 with no parity test, the supervisor's path, `?repo=` is not
  read by the automation page, the run file tree is not reusable as is, the
  install URL is organization-only.
- API: `page[limit]`/`page[offset]`, nullable `head_sha`, 201 on apply,
  refusing an all-skip apply, one `/repos` namespace, `spawn_blocking`.
- UX: pack before commands, commands skipped for Minimal, toolchain under
  Advanced, a persistent "don't see your repository" link, plain descriptions
  of the gates, the merge-first warning, parameterized `Stepper`, `aria-live`,
  `RadioGroup`, SWR polling only, `useSyncExternalStore`.
- Phasing: the demo-parity spike is dropped as answered; Git Data and token
  spikes added; hardening moved into its own first phase; test lists expanded.

Not accepted as proposed:

- Its points on repository creation are moot: the owner removed creation
  from scope in revision 3.
- Reading existing files for preview with `git ls-tree`/`git show` on the bare
  clone. Preview re-runs detection, which needs a directory, so it prepares a
  hardened worktree instead.
