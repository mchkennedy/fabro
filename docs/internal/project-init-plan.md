# Project init and brownfield onboarding: implementation plan

Status: phase 1 is implemented on the `project-init` branch. Revision 2 of
the plan followed an independent review by Gemini 4 Neon; section 9 lists
what that review changed, and "What was built" below lists where the
implementation departs from the plan that follows it.

Petri paths below are in the pinned checkout
`~/.cargo/git/checkouts/petri-*/e24b77f/crates/`.

## What was built

User guide: `docs/public/getting-started/project-init.mdx`.

- `lib/components/fabro-scaffold`: packs under `packs/`, `detect`, `preset`,
  `render`, `write`.
- `fabro repo init [PATH] --pack --stack --gates --yes --dry-run --force`,
  the `fabro init` alias, and `fabro repo analyze`.
- The `sdlc` pack: `spec`, `architecture`, `implement`, `test`, `review`,
  `deliver`, and the shared `setup` and `checks` fragments.

Decisions made after revision 2:

- **Requirements audit.** `architecture` begins by auditing the spec for
  clear technical requirements. When it finds gaps it writes suggested
  requirements to `docs/specs/<slug>.gaps.md` and stops for a person,
  whatever the gate settings. The person accepts the suggestions, proceeds
  without them, stops, or types answers.
- **`repo init` offers a choice.** In a terminal with no `--pack`, it asks
  which pack to write. Without a terminal it writes `minimal`, so scripts
  and the existing snapshots behave as before.
- **One `slug` input names a piece of work.** Stages find
  `docs/specs/<slug>.md` and `docs/plans/<slug>.md` by it, and a command node
  rejects any slug that is not lowercase letters, digits and dashes.

Phase 0 results, from validation and real local runs:

- `deliver` importing sibling stages with `../<stage>/workflow.fabro` works.
- A `goal_gate` with `retry_target` works inside an imported fragment, and a
  directory with no `workflow.toml` (`_shared/`) is importable and is not
  listed as a workflow.
- `@file` prompts do **not** work in an imported sibling: the path gains a
  `..` that the engine does not normalize. Every prompt in the pack is
  inline for that reason.
- The gate switch follows its input, and a hostile input stays data
  (`tests/it/workflow/sdlc_pack.rs`, which executes the generated nodes).
- Not checked: whether an imported node named `plan` still feeds the PR body.

Departures from the plan below:

- **No `--trust-detected`.** Detection emits only fixed commands and fills in
  script, target and version names that pass `preset::is_safe_name`, so no
  free text from a repository file reaches a script. GitHub Actions files
  are not read at all.
- **Two shared fragments, not one.** Setup must run before the agent works
  and the checks after, so `_shared/setup.fabro` and `_shared/checks.fabro`
  are separate.
- **`generic` stack.** With no known tooling the checks run the repository's
  own `.fabro/checks.sh`, which `implement` creates. This lets a new project
  with no stack run end to end. The cost is that a run can edit its own
  checks; `.fabro/README.md` says to move the commands into the fragment
  once they settle.
- **Preset setup commands are guarded** by a manifest check, since a new
  project has no manifest on its first run.
- **JavaScript workspace members** supply the checks when the root declares
  none, using the root's package manager.
- **Enabling `custom_syntax`** changes `minijinja::SyntaxConfig` from a unit
  struct, so `fabro-template` now builds it with `SyntaxConfig::default()`.

Not done from phase 1: fixing the stale pages listed in section 7, the
telemetry sanitizer test, and a scenario test that runs `deliver` end to end.
The setup scripts that install toolchains in the sandbox are untested
against a real Docker image.

## 1. Goal

1. **Greenfield.** One command creates a project workspace with a ready set of
   workflows: write a work spec, review the architecture, implement, test,
   review, open a pull request. Human review gates are optional.
2. **Brownfield.** The same command, run in an existing repository, analyzes
   the build and test setup and tailors the same workflow templates to it.

## 2. What exists today

| Area | State | Where |
|---|---|---|
| `fabro repo init` | Requires a git repo. Writes `.fabro/project.toml` and a one-node `hello` workflow from string literals, then checks GitHub access through the server. Only option is `--server`. Snapshot-tested. | `fabro-cli/src/commands/repo/init.rs`, `tests/it/cmd/repo_init.rs` |
| `fabro repo deinit` | `remove_dir_all(".fabro")` with no confirmation. | `commands/repo/deinit.rs:20` |
| `fabro workflow create` | One-node scaffold built with `format!`. | `commands/workflow/create.rs` |
| Template packs, embedded workflows, build detection | None. | n/a |
| Offline validation | `fabro_server::manifest_validation::validate_manifest` and `validate_collected_workflow`, no server needed. They live in an app crate. | `fabro-server/src/manifest_validation.rs:24,78` |
| Run-time templating | Petri renders at run creation. `script` tokens `{{ inputs.X }}`, `{{ vars.X }}`, `{{ goal }}` are each replaced by one **already shell-quoted** word. | Petri `attractor/frontend/src/template.rs:303-343` |
| Environments | Server-managed in SQLite. REST CRUD at `/api/v1/environments`, web UI at `/settings/environments`. No CLI command; `fabro-client` wraps only list and retrieve. | `fabro-server/src/server/handler/environments.rs` |
| Triggers | Automations: `api` and cron `schedule` only. `fabro-tracker` is unused. | `fabro-automation/src/model.rs:176` |
| Server project model | None. `/api/v1/workflows*` is `not_implemented` outside demo mode. | `server/handler/mod.rs:180` |

## 3. Constraints that shape the design

- **C1. Project-level run settings are not sent.** `[run]` and
  `[environments]` in `.fabro/project.toml` are ignored by `fabro run` and
  automations. Every generated `workflow.toml` carries its own `[run.*]`.
- **C2. No per-gate skip.** Conditions read only `outcome`, `preferred_label`
  and context keys; they cannot read inputs. `--auto-approve` is run-wide.
  Unanswered gates fail closed. A gate timeout with no
  `human.default_choice` fails with a retry class: it re-asks up to
  `max_retries` times (default 0), then fails (Petri `steps/src/human.rs:493`).
- **C3. A command node can set routing context.** With
  `output_schema="routing"` its `context_updates` become keys that
  `condition="context.key=value"` reads.
- **C4. Compose with `import`, not `stack.child_workflow`.**
  - `stack.child_workflow` cannot reach a sibling workflow directory today.
    Fabro's bundler resolves the path relative to the parent file, and
    Petri's lookup does not normalize `..` (`lower/nested.rs:110-128`). It
    also ignores the child's `workflow.toml`, shows as one opaque node, and
    cannot be forked into.
  - `import="../spec/workflow.fabro"` normalizes `..`, expands into the
    displayed graph, and sees the root's inputs.
  - Cost: an imported file needs exactly one edge out of `start` and one into
    `exit`, neither with `condition` or `label` (`lower/imports.rs:270-313`).
    The imported graph's `workflow.toml` and stylesheet are not used.
- **C5. The PR is opened after the graph exits**
  (`FabroHooks::finalize_run`). A review stage inside the run reviews a diff,
  not a PR. The PR body is generated from the goal, the diff, and the first
  node whose id starts with `plan` (`fabro-workflow/src/pull_request.rs:244`).
- **C6. Automatic PRs need a clone-based environment and a GitHub target.**
  Local environments reject `run.pull_request.enabled = true`
  (`run_intent.rs`, `AutomaticPullRequestUnsupported`). Without a GitHub
  remote, a Docker run starts with an empty workspace.
- **C7. Sandbox facts.** Default image is `buildpack-deps:noble`. The Docker
  provider ignores `image.dockerfile`. Commands run in a non-login bash, so
  installers that edit shell profiles do not put tools on `PATH`. The `fabro`
  binary is not in the sandbox. Command nodes time out at 10 minutes by
  default.
- **C8. Workflow files already contain `{{ ... }}`**, so scaffold-time
  rendering needs different delimiters. minijinja 2.19 supports this behind
  the `custom_syntax` feature, which is not enabled in the workspace yet.

## 4. Design

### 4.1 Command surface

One noun. Everything lives under `fabro repo`, with `fabro init` as a
top-level alias for `fabro repo init`.

```
fabro init [PATH]                  (alias of: fabro repo init)
    --pack <id>          minimal (default when no flags are given) | sdlc
    --stack <id>         rust | node | python | go | generic   (skips detection)
    --gates <spec>       spec=required,architecture=optional,pre-pr=off
    --yes                accept preset and ecosystem-default commands only
    --trust-detected     with --yes, also accept commands read from repo files
    --dry-run --json --force --server <url>

fabro repo analyze [--json]        print the detected profile, write nothing
```

- `fabro repo init` with no new flags produces today's output exactly. The
  existing snapshots are the regression test.
- `PATH` missing or empty: greenfield. Creates the directory, runs
  `git init`, writes the pack, an `AGENTS.md` stub, `docs/specs/`,
  `docs/plans/`.
- `PATH` has content: brownfield. Runs detection first.
- Already initialized: additive. New workflows are written beside existing
  ones; an existing file is never overwritten without `--force`; the command
  lists what it skipped and exits non-zero only if nothing could be written.
  It warns when `project.toml` holds `[run]` keys that C1 makes inert.
- Input goes through one trait with interactive and flag-driven
  implementations, modelled on `InstallInputSource` (`install.rs:374`).
- Register the new command name in `Commands::name()` for telemetry and add a
  `sanitize.rs` test that `PATH` and `--gates` values are redacted.

### 4.2 New crate `lib/components/fabro-scaffold`

No dependency on the server or CLI.

- **Templates.** Embedded with `rust-embed`. Rendered by minijinja with
  `custom_syntax` (`<< >>`, `<% %>`). The list of files in a pack is a Rust
  table, not a manifest format. No user-supplied packs in the first release.
- **Filters.** `dotstr` escapes a value for a DOT quoted attribute. `sh` is
  `shlex::try_quote`. All output uses LF line endings; CRLF inside a `script`
  breaks bash in a Linux sandbox.
- **Validation is injected.** The write API takes a validator callback. The
  CLI supplies one backed by `manifest_validation`. Validation runs in a temp
  directory outside the repository, with `user_settings_path: None`, so no
  ancestor `project.toml` or user settings leak in.
- **Write path.** Render in memory, validate in the temp directory, then
  write each file into the repository through a same-directory temp file and
  rename. Nothing is written if any workflow fails validation.
- **Conventions.** Typed `thiserror` errors with `#[source]`. String-mapped
  enums (`Pack`, `Stack`, `GatePolicy`, `Confidence`) derive strum aligned
  with serde. Sync file I/O needs `#[expect(clippy::disallowed_methods)]`
  with a reason, or use `tokio::fs`. Fixture builders go in a `test_support`
  module behind the `test-support` feature.

### 4.3 The `sdlc` pack

All hand-offs between stages are files in the repository, so each stage can
run alone.

| Workflow | Input | Shape | Output |
|---|---|---|---|
| `spec` | `-I request=...` | gather context, draft, critique, revise, gate | `docs/specs/<slug>.md` |
| `architecture` | `-I spec=<path>` | draft design, parallel reviewers (feasibility, security, compatibility, testability), fan-in, bounded revise loop, gate | `docs/plans/<slug>.md` |
| `implement` | `-I plan=<path>` | setup, preflight, implement, simplify, checks | code |
| `test` | `-I spec=<path>` | map acceptance criteria to tests, write missing tests, checks | tests |
| `review` | none | parallel reviewers on the diff, fan-in, fix, checks, gate | fixes on the branch |
| `deliver` | `-I request=...` | imports the five above | one PR |

Rules every stage follows so `deliver` can import it (C4):

- One unconditional edge out of `start`, one unconditional edge into `exit`.
- Reject and unrecoverable failure route to a command node that exits 1 with
  `on_failure="exit"`, never to `exit`.
- Every loop has `max_visits`. Every command node has an explicit `timeout`.
- `deliver/workflow.toml` declares all inputs the stages use, because an
  imported stage's own `workflow.toml` is not loaded.

**Shared checks fragment.** Project commands live in one file,
`.fabro/workflows/_shared/checks.fabro`: `start -> setup -> verify -> done ->
exit`, with `verify -> fixup -> verify` inside it. `implement`, `test` and
`review` import it. Changing the test command is a one-file edit and needs no
regeneration tool. An unset command renders as
`echo 'set the test command in .fabro/workflows/_shared/checks.fabro' >&2; exit 1`,
never a vacuous pass. If the empirical check in Phase 0 shows a `goal_gate`
cannot sit inside an imported fragment, the fallback is the same node inlined
in each stage.

**Per-`workflow.toml` settings (C1, C6, C7).**

- `[run.pull_request] enabled` is true only when a GitHub `origin` exists at
  init time. Otherwise it is false, and init prints the two ways forward:
  push to GitHub, or run on a Local environment.
- `[run.checkpoint] exclude_globs` per stack (`target/**`, `node_modules/**`,
  `.venv/**`, `dist/**`).
- `[run.integrations.github.permissions]` at the minimum each stage needs.
- Commented placeholders for `[run.environment.env]` with
  `{{ secrets.NAME }}` when detection finds a private registry
  (`.npmrc`, `pip.conf`, `.cargo/config.toml`).

**Models and backend.** Templates set no model, provider or node
`permissions`. That keeps them valid on a single-provider install and on a
server whose default backend is ACP, which rejects restricted permissions.
"Critique" is a fresh-context node on the same model; a commented stylesheet
shows how to move it to a second model.

**PR body.** The review summary cannot reach the PR body today (C5). The
`architecture` stage's plan can, if its node id still starts with `plan`
after import prefixing; Phase 0 checks this. Surfacing the review summary is
a separate, small change to `pull_request.rs` and is not in the first
release.

### 4.4 Human gates

Three gate points: `spec`, `architecture`, `pre-pr`. Policy is chosen at init
with `--gates`.

- `off`: the gate is not rendered.
- `required`: a hexagon with Approve, Revise (freeform, loops back with
  `human.gate.text`, bounded by `max_visits`) and Reject (routes to the
  failing node).
- `optional`: the gate sits behind a policy node.

```dot
gate_spec_policy [shape=parallelogram, output_schema="routing",
  on_failure="exit", max_retries=0,
  script="case {{ inputs.gate_spec }} in on) v=on;; *) v=off;; esac; printf '{\"context_updates\":{\"gate_spec\":\"%s\"}}' \"$v\""]
gate_spec_policy -> gate_spec [condition="context.gate_spec=on"]
gate_spec_policy -> after_gate_spec
```

The token is **not** wrapped in quotes: Petri already shell-quotes it, and
adding quotes would cancel that and allow injection. `on_failure="exit"`
stops a failed policy node from falling through and skipping the gate.
`gate_spec = "on"` is the default in `[run.inputs]`; `-I gate_spec=off` skips
it for one run. `--auto-approve` remains the run-wide bypass, and the PR is
the final human gate through `draft` and `auto_merge`.

### 4.5 Brownfield detection

`fabro-scaffold::detect` is read-only and never executes repository content.

First release detectors: Rust, JS/TS (npm, pnpm, yarn, bun), Python
(pyproject with uv, poetry, hatch), Go, plus task runners (`Makefile`,
`justfile`) and repository facts (GitHub remote, default branch, `AGENTS.md`,
`CLAUDE.md`, `CONTRIBUTING.md`, private-registry config, toolchain pins).

Profile:

```
ecosystems[]  { kind, root, package_manager, toolchain_version,
                commands { setup, build, format_check, lint, test }
                each { run, source, confidence } }
repo          { github_remote, default_branch, agent_docs[] }
```

- Commands are per ecosystem. The checks fragment joins them in order, each
  in its root (`cargo test && (cd apps/web && bun test)`), so a mixed
  repository such as this one is covered.
- Ranking: task runner over manifest script over ecosystem default.
- GitHub Actions `run:` steps are read as hints only. They are never rated
  above `low` when they contain `${{`, `GITHUB_`, or deploy steps, and they
  are never auto-accepted.
- Confirmation: interactive mode shows each command with its source and lets
  the user edit it. `--yes` accepts presets and ecosystem defaults.
  `--yes --trust-detected` also accepts commands read from repository files.
  Anything not accepted becomes the failing placeholder.
- The profile is printed by `repo analyze` and used once at render time. It
  is not written to the repository.

### 4.6 Environment

- The `setup` node installs toolchains and links them into `/usr/local/bin`,
  as `implement-plan` does today, because profile-based installers do not
  survive the non-login shell.
- Init recommends a prebuilt image per stack (`rust:<pin>`, `node:<pin>`,
  `python:<pin>`) and prints the web UI path to register it. It does not
  generate a Dockerfile, since the Docker provider ignores one.
- Later: `fabro environment create`, by adding `create_environment` to
  `fabro-client` over the existing `POST /api/v1/environments`.

### 4.7 `onboard` workflow (second release)

Verifies the tailoring by running it, in the sandbox rather than on the
developer's machine.

1. Run the checks fragment's commands.
2. On failure, an agent reads the repository, edits
   `.fabro/workflows/_shared/checks.fabro` directly, and re-runs the corrected
   commands with its own shell tool. The run's own command nodes are fixed at
   admission, so the agent cannot re-run them changed.
3. A final command node runs `git diff --name-only` against the base and
   fails if anything outside `.fabro/` and `AGENTS.md` changed. Nothing else
   limits what the agent edits.
4. The run opens a PR, "Adopt Fabro workflows".

It does not call `fabro` inside the sandbox (C7).

### 4.8 Security

- Detection reads files only.
- Repository-derived commands are untrusted input. They are shown with their
  source, need confirmation or `--trust-detected`, and are escaped with
  `dotstr`.
- Run inputs reach a shell only as Petri's quoted tokens, unwrapped, as in
  4.4. A test passes `-I gate_spec="on; echo PWNED"`.
- Running generated workflows on an untrusted repository exposes the
  sandbox's GitHub token and model access to that repository's build
  scripts. The docs say so.

## 5. Phases

**Phase 0: empirical checks (half a day).** The review settled most
questions from code. Four remain and need a twin run:
1. `deliver` importing two stages with `../<stage>/workflow.fabro`, including
   a gate with Revise.
2. The policy node in 4.4, with the gate on, off, and a hostile input.
3. A `goal_gate` with `retry_target` inside an imported fragment, and whether
   the bundler accepts an import from a directory with no `workflow.toml`.
4. The id of an imported node named `plan`, for the PR body.

**Phase 1: first release.**
- `fabro-scaffold`: embedded templates, render, injected validation, safe
  write.
- `minimal` pack with byte-identical `repo init` output; `fabro init` alias;
  additive re-run.
- `sdlc` pack: `spec`, `architecture`, `implement`, `test`, `review`,
  `deliver`, the checks fragment, three gate policies.
- Stack presets and the four ecosystem detectors; `repo analyze`.
- Docs.

Order inside the phase: scaffold engine and `minimal` first, then `spec`,
`implement`, `review` and `deliver` end to end on one preset, then
`architecture` and `test`, then detection.

**Phase 2.** `onboard`. `pr-review` for existing PRs (the `pr-simplify`
pattern, PR creation off). `fabro environment create`. Review summary in the
PR body. A confirmation prompt on `repo deinit` when `.fabro/` holds more
than the minimal pack.

**Phase 3.** More detectors (JVM, .NET, Ruby, GitLab CI, CircleCI).
`workflow create --template`. A generated GitHub Action that fires an
automation `api` trigger for `pr-review`. Template upgrades, only if users
ask. Issue-driven triggers through `fabro-tracker`. Web onboarding.

## 6. Testing

Following `docs/internal/testing-strategy.md`:

- Unit: each detector on a small fixture tree; ranking; `dotstr` against
  `fabro_dot::WorkflowGraph::parse` with `\`, `"`, newline, `$`, backticks.
- Golden: every pack × stack × gate policy renders and passes offline
  validation.
- `tests/it/cmd/`: `init` snapshots for greenfield, brownfield fixtures,
  `--dry-run`, `--json`, re-run, no GitHub remote. `repo_init.rs` unchanged.
- `tests/it/workflow/`: `deliver` on the twin with `--auto-approve`; the
  policy node on, off, and with a hostile input; a recorded Revise answer.
- `tests/it/scenario/`: `init`, then `validate`, then `run`.

## 7. Docs

New `getting-started/project-init.mdx`; update `quick-start.mdx` and
`reference/cli.mdx`; changelog. Fix the pages that still describe
project-level `[run]` layering (`workflows/variables.mdx:216`,
`agents/hooks.mdx:142,390`, `integrations/github.mdx:35,311`).

## 8. Side findings, outside this feature

- `.fabro/workflows/implement-issue` uses
  `stack.child_workflow="fabro/workflows/implement-plan/workflow.fabro"`,
  which the reviewer traced as unresolvable by Fabro's bundler. Not run to
  confirm.
- The test at `manifest_validation.rs:181` covers a child workflow path but
  omits `shape=house`, so per the reviewer it does not exercise child
  resolution. Not confirmed.

## 9. What the review changed

| Revision 1 | Revision 2 | Why |
|---|---|---|
| Policy node wrapped the input token in quotes | Token unquoted, `on_failure="exit"` | Petri pre-quotes tokens; wrapping allowed injection, and a failed node skipped the gate. Confirmed in `template.rs`. |
| `deliver` used `stack.child_workflow` | `import`, with single-entry, single-exit stages | Sibling paths do not resolve; children are opaque and cannot be forked. |
| `onboard` ran `fabro project sync` in the sandbox | Agent edits the checks fragment; path guard node | No `fabro` binary in the sandbox; node scripts are fixed at admission. |
| Review summary in the PR body | Deferred as a separate change | PR body reads only goal, diff and a `plan*` node. |
| PRs enabled in every workflow | Enabled only with a GitHub remote | Local and remote-less runs are rejected or start empty. |
| Generated `.fabro/Dockerfile`, mise in `setup` | Prebuilt image advice, link tools into `/usr/local/bin` | Docker ignores Dockerfiles; non-login shell. |
| Scaffold crate called server validation | Validator injected by the CLI | Component crates cannot depend on an app crate. |
| Lock file, `project sync`, `profile.toml`, pack manifest, user packs | Cut. One shared checks fragment instead | Upgrade tooling before any upgrade exists; the fragment removes the need to regenerate. |
| CI steps ranked highest | CI steps are low-confidence hints | They carry CI-only syntax that fails in a sandbox. |
| `--yes` accepted detected commands | Needs `--trust-detected` | Repository files are untrusted input. |
| `fabro init`, `fabro project`, `fabro repo` | `fabro repo` only, `fabro init` alias | Three nouns for one concept. |
| One flat command set | Commands per ecosystem | Mixed repositories. |
| Eight workflows in one phase | Six, built in a stated order; `onboard` and `pr-review` later | Prove one path end to end first. |

Not adopted: the review suggested dropping `architecture` and `test` from the
first release. They stay because the request names both stages; they are
built after the core path works.

## 10. Open questions

1. Default gate policy. Plan assumes `spec=required`,
   `architecture=optional`, `pre-pr=off`, with draft PRs.
2. Spec and plan locations. Plan assumes `docs/specs/` and `docs/plans/`.
3. Should `fabro repo init` with no flags stay `minimal`, or become an
   interactive choice between `minimal` and `sdlc` when run in a terminal?
