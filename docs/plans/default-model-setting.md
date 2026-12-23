# Plan: Show and set the default model in Settings → Models

Spec: none. The requirements are in this plan.

Status: built on `feat/default-model-setting` (steps 1 to 10), from `main` at
`72b62ff98`. Draft 2 was written from `db504ecab`; draft 1 was reviewed by
Gemini 4 Neon, and the Review section at the end records what changed. What
the build did differently is under Deviations.

## Problem

Settings → Models (`apps/fabro-web/app/routes/settings-models.tsx`) lists the
configured providers and their models. It does not say which model a run uses
when nothing names one, and it has no way to choose one.

- The page already shows a "Default" label on a model row (`:577`), but that
  flag is the provider's own default (`fabro-llm/src/api.rs:82`). With three
  providers configured, three rows say "Default".
- The page shows a "Priority" label on one provider (`:141`) and never says
  what it means. It is in fact the tie-breaker: the default model is the
  `default_model` of the ready provider with the highest `priority`
  (`fabro-llm/src/selection.rs:196`, `select_default`).
- The only ways to change the default are `[run.model]` or `[llm]` in
  `settings.toml` (or `fabro server start --model/--provider`), or a
  workflow's own files. Nothing in the web UI or the CLI sets it.

The page next door already solves the same problem for the agent backend:
Settings → ACP agents has a "Default for runs" panel
(`routes/settings-acp-agents.tsx`) backed by a one-row SQLite table laid over
`settings.toml` (`run_agent_default.rs`, `/api/v1/settings/run-agent`).

## Requirements

1. Settings → Models states, in one place, which provider and model a run uses
   when the workflow and the run name none, and where that choice comes from
   (chosen here, `settings.toml`, or automatic).
2. At most one model row is marked as the default for runs, and exactly one
   when the default is usable. A provider's own default is worded differently
   so the two cannot be confused.
3. A signed-in user can choose the default from the usable models, on the
   page, and can go back to the file's or the automatic choice.
4. The chosen default is what a new run's stages use when nothing more
   specific names a model. A stage that names its own model is not affected in
   any way, including its provider.
5. Ask Fabro, pull request text and the completions endpoint use the chosen
   default when they are given no model.
6. A default whose provider has no working credential is shown as not usable
   on the page, with what happens until it is fixed.
7. `fabro model list` marks the default.
8. A change to the model that `settings.toml` names wins over a value saved
   earlier from the web, as `[run.agent]` does today.

## Non-goals

- A per-user or per-project default. There is no users table
  (`docs/internal/user-flags-plan.md`), and a project's settings in the
  database have no model field. Both can be added on top of this later.
- Choosing the small model used for run titles. It stays the catalog's
  `small_default`; the page explains the existing "Small" label.
- Changing a provider's `default_model` or `priority` from the web.
- The model chips on the new-chat composer
  (`components/chats/composer-chips.tsx`), which are a hard-coded mock.
- ACP agents. `[run.model]` never reaches an ACP agent; its model is the
  agent's own setting on Settings → ACP agents.
- `fabro exec`, a local command with its own `[cli.exec.model]`.

## Approach

### 1. Store the choice: a one-row table over `[run.model]`

- Migration `run_model_default(singleton INTEGER PRIMARY KEY CHECK (singleton
  = 1), provider TEXT NOT NULL, model TEXT NOT NULL, updated_at_ms INTEGER NOT
  NULL)`. `provider` and `model` are canonical catalog ids.
- A type `RunModelDefaultSetting { provider: ProviderId, model: ModelId }` in
  `fabro-types`, beside `RunAgentDefaultSetting` (`acp_agent_store.rs:247`).
- A `RunModelDefaultStore` in `fabro-server`. `manifest_run_defaults()`
  (`server.rs:1731`) and `effective_manifest_run_defaults` (`:2976`) are
  synchronous, so the store must answer without I/O: it loads the row into an
  `RwLock<Option<RunModelDefaultSetting>>` at startup, serializes writes with
  a `tokio::sync::Mutex`, and updates the lock after the commit. This is how
  `AcpAgentStore` holds the default run agent
  (`fabro-acp-agent-store/src/store.rs:23`, `:343`). Do not copy
  `integration_settings.rs`, whose reads are async.
- `run_model_default::overlay(file, stored)`, a sibling of
  `run_agent_default::overlay` (`run_agent_default.rs:25`). When a value is
  stored, `[run.model]` becomes:

  | Key | Value | Why |
  |---|---|---|
  | `name` | `"<provider>/<model>"` | A qualified selector pins the route |
  | `provider` | unset | See below |
  | `controls` | unset | They were written for the file's model; `reasoning_effort = "xhigh"` or `speed = "fast"` on a model that has neither fails at the provider (`fallback.rs:861` passes them verbatim on the primary route) |
  | `fallbacks` | the file's | Keyed by model name across the workflow, and a route to itself is already skipped (`fallback.rs:875`) |

  **Why `provider` must stay unset.** Petri's node lowering
  (`crates/attractor/frontend/src/lower/nodes.rs:384` in the fork) gives the
  run settings' `provider` to any node that has none, including a node that
  named its own model. With `provider = "anthropic"` in the server layer, a
  node that says `model="gpt-5.4"` would be lowered as `anthropic/gpt-5.4`
  and refused at admission. A qualified `name` reaches only nodes that name no
  model (`:373`), and Petri's `canonical_model` (`fallback.rs:793`) resolves
  it.

- Wire the store into `effective_manifest_run_defaults`, startup
  (`server.rs:3235`), `replace_runtime_settings` (`:2270`) and
  `TestAppStateBuilder`. `manifest_run_defaults()` is computed on every call,
  so a write takes effect at once; after a write also call
  `refresh_manifest_run_settings_from_catalogs` (`:1793`), which rebuilds the
  cached copy that `GET /system/info` reads.
- `settings_reconcile.rs`: a new scope whose fingerprint is **only** the
  file's `{ provider, name }` (as `RunAgentDefaultFingerprint`, `:175`, hashes
  only the agent's identity). Editing the file's fallbacks or controls does
  not clear the saved default; changing the model it names does
  (requirement 8). `fabro server start --model/--provider` feeds the same file
  defaults (`serve.rs:232`), so a changed flag clears it too.

The value lands in the server layer of `[run.model]`, so every way a run is
created picks it up with no further change: the web, the CLI, Slack,
automations, GitHub triggers, releases and child runs all go through
`manifest_run_defaults()`. Precedence is unchanged: a node or stylesheet rule,
then launch flags, then the graph's `default_model`, then `workflow.toml`,
then this. A retry or a fork keeps the model its source run was admitted with.

### 2. One function for "the default model"

```rust
pub struct DefaultModel {
    pub provider: Option<ProviderId>, // None: nothing resolves
    pub model:    Option<ModelId>,
    pub source:   DefaultModelSource, // Web, SettingsFile, Automatic
    pub ready:    bool,               // the provider has a working credential
}
```

`AppState::default_model()` reads the overlaid `[run.model]` and resolves it
with what `fabro-llm` already has, so aliases and bare names work:

- `[run.model]` names a model or a provider: resolve `(provider, name)` with
  `selection::resolve_selection` against the ready providers. If that fails,
  resolve with `resolve_selection_with_catalog_fallback`: a hit means the
  model exists and its provider is not ready (`ready: false`). If neither
  resolves (a typo in the file, or a pass-through id), `provider` and `model`
  are `None`, `ready` is false, and the raw text is returned for display.
- `[run.model]` names nothing: `select_default`, source `Automatic`.

The file may say `name = "sonnet"` (an alias, no provider), so the function
must resolve, not copy.

### 3. The callers that are not runs

Runs need nothing here: they get the overlaid `[run.model]`.
`petri_check::launch` (`petri_check.rs:41`) keeps its own logic. It works on
the fully layered settings and deliberately sends no default provider; routing
it through `default_model()` would override a workflow's own choice.

These pick a model themselves today, always the automatic one, and change to
`default_model()` when they are given no model and no provider:

| Caller | Where |
|---|---|
| Ask Fabro readiness, the `default_model` the web shows | `server.rs:1932`, `ask_fabro_readiness` |
| Ask Fabro session creation | `handler/sessions.rs:864`, `canonical_session_model`, which `create_run_session` (`:183`) calls; and `selected_session_model` (`:834`), the fallback for a stored session with no model |
| Completions | `handler/completions.rs:169`, `resolve_request_model` |
| Pull request text, from the server | `handler/pull_requests.rs:376` |
| Pull request text, from the worker at the end of a run | `fabro-cli/src/commands/run/publish.rs:209`, `:225` |

Three details keep the chosen provider from being lost on the way:

- The web sends Ask Fabro's `default_model` back as the session's model
  (`app/lib/ask-fabro-runtime.ts:251`). Today that is a bare id, which would
  be routed by priority again. `ask_fabro_readiness` returns the qualified
  `provider/model`, which `canonical_session_model` already accepts.
- `pull_requests.rs:377` stores a bare id for
  `build_pr_content_with_client`. Store the qualified selector.
- `publish.rs:209` reads `settings.model.name` and ignores
  `settings.model.provider`. With the overlay the name is qualified, which is
  enough for a default saved here. A file that sets `provider` and `name`
  separately still loses its provider there; fix that in the same place by
  joining the two when both are set.

**When the default is not ready**, these callers fall back to the automatic
choice, as they would have used before this change. They must not start
failing because of a setting whose purpose is runs. See section 5 for what the
user is told.

Run titles keep `small_default_for(ready)`.

### 4. API

In `fabro-api.yaml`, following the API workflow in `CLAUDE.md`:

- `GET /api/v1/settings/run-model` → `RunModelDefault`:
  `{ provider, model, configured, source, ready, in_use }`.
  `provider` and `model` are the resolved ids, or null. `configured` is the
  text `[run.model]` holds, for showing a value that does not resolve.
  `source` is `web`, `settings_file` or `automatic`. `in_use` is the
  `{ provider, model }` the non-run callers get right now: the same pair when
  `ready`, the automatic choice when not, null when no provider is ready.
- `PUT /api/v1/settings/run-model` with `{ provider, model }`. The server
  resolves the pair against the listed providers (`catalog.listed_providers()`,
  as `GET /providers` does) and stores the canonical ids. 422 when it does not
  resolve, and 422 with the reason when the provider is not ready: the page
  offers only usable models, so an unusable default can come only from a key
  being removed later, or from the file.
- `DELETE /api/v1/settings/run-model` clears the stored row.
- `Model` gains `run_default: boolean`, true for the row whose `provider` and
  `id` both match the resolved default (several providers can offer the same
  model id). The description of the existing `default` is reworded to "the
  default model of its provider".

`Model` is a replaced type (`fabro-api/build.rs:620`), so `run_default` is
added to `fabro_types::catalog_api::Model` with `#[serde(default)]`, and set
in `handler/models.rs`, where the app state is in reach, not in
`fabro-llm/src/api.rs`, which has only the catalog.

All three routes take `RequiredUser`. `models::routes()` is merged into the
demo router (`handler/mod.rs:321`), so the two mutations go in a separate
`models::settings_routes()` merged only into the real routes, as
`acp_agents::routes()` is (`:351`). The demo router gets a read-only `GET`.

### 5. Web

In `settings-models.tsx`:

- A **"Default model"** panel above the providers list, modelled on
  `RunAgentDefaultPanel`: a provider select, a model select, a source label
  (`saved here`, `settings.toml`, `automatic`), "Save", and "Reset" (to the
  file's value, or to automatic when the file names none).
  - The selects offer the ready providers and their models, from an
    unfiltered `useModels`. The current value is always an option, even when
    it is not ready or does not resolve (as `unknownAgentId` is handled in
    `settings-acp-agents.tsx:142`), so the panel can show what is in force.
  - Help text: "The model a run's stages use when the workflow names none. Ask
    Fabro and pull request text use it too." When the source is `automatic`:
    "Automatic: the default of the highest-priority provider that has a
    working key."
  - The panel is keyed on the server's value, as the agent panel is
    (`settings-acp-agents.tsx:62`), so loaded data seeds the form with no
    effect (`docs/internal/react-effects-policy.md`).
- **Not ready.** A warning in the panel: "`<provider>` has no working key.
  Runs that rely on the default will fail. Ask Fabro and pull request text
  are using `<in_use>` until this is fixed." with a link to add the secret.
- **ACP.** When the default run agent is an ACP agent (`useRunAgentDefault`),
  an info notice in the panel: "Runs use the ACP agent `<name>` by default.
  This model applies to stages that run on the API." with a link to
  Settings → ACP agents.
- **The table.** The row with `run_default` gets a "Default for runs" label.
  The existing per-provider label becomes "Provider default". The "Small"
  label gets a tooltip: "Used for generated run titles." The table has no
  per-row actions today; add a last column with a "Set as default" button on
  every row that is not the default, which calls the same `PUT`. The table
  lists only models of ready providers (`:251`), so when the default is not
  ready no row is labelled, and the panel says why.
- The "Priority" label on a provider gets a tooltip that says what it does.
- `app/lib/queries.ts`: `useRunModelDefault`. Mutations are called with
  `apiData(...)` from the component, as the agent panel does
  (`settings-acp-agents.tsx:148`). After one, revalidate the default and every
  models list with a predicate on the key (`key[0] === "models" && key[1] ===
  "list"`), because `useModels` is keyed by provider and query
  (`query-keys.ts:144`) and uses immutable options.

### 6. CLI

`fabro model list` marks the default: its MODEL cell is followed by
`(default)`. `model_row` (`commands/model.rs:109`) is shared with
`fabro model test`, so the marker is added in the list's table only. The mock
payloads in `fabro-cli/tests/it/cmd/model.rs:124` and `:155` gain a row with
`"run_default": true`. No `set-default` command in this plan.

### 7. Docs

- `docs/public/core-concepts/models.mdx`: describe the panel. Fix the
  precedence sentence at `:321`, which is wrong twice (it puts run
  configuration above launch flags, and omits the graph's `default_model`).
- `docs/public/execution/run-configuration.mdx:681`: it puts `workflow.toml`
  above the graph's `default_model` and omits the server default. The code's
  order is: node or stylesheet, launch flags, graph `default_model`,
  `workflow.toml`, the server's `[run.model]`, the automatic choice.
- `docs/public/reference/user-configuration.mdx`: the `[run.model]` section
  is generated (`{/* generated:options */}`) from the doc comments on
  `RunModelLayer` (`fabro-config/src/layers/run.rs:149`). Edit the comments
  and run `cargo dev docs refresh`; do not edit the MDX.
- `docs/public/administration/server-configuration.mdx:83` and
  `reference/cli.mdx:47` also describe `[run.model]`; add that the web can
  override it and that a later change to the file wins.

## Alternatives rejected

- **Overlay `provider` and `name` as two keys** (draft 1). It breaks every
  workflow that names a model of another provider without naming the
  provider. See section 1.
- **A stored `[llm]` overlay that changes a provider's `default_model` or
  `priority`.** It would move every caller at once. But a single preferred
  model would have to be expressed by raising one provider's priority, which
  also changes how bare model names route, and it rebuilds the catalog on
  every save. It answers "which model per provider", not "which model".
- **Changing Petri** so the settings' provider applies only with the
  settings' model. It is the more thorough fix for the hazard in section 1,
  which exists today for a file that sets `provider`. It is a change to the
  fork for something the qualified name already avoids; worth raising there
  separately.
- **Writing `settings.toml` from the web.** Nothing writes that file after
  install, and reconciliation treats it as the operator's.
- **Browser storage.** It would not reach a run started from the CLI, Slack or
  an automation.
- **Make a not-ready default fail everywhere**, or **fall back everywhere.**
  Failing would break Ask Fabro on a server whose file names a provider with
  no key, which works today. Falling back for runs would mean skipping the
  overlay on a credential check inside a synchronous settings path, and would
  make a run quietly use and bill another provider. Runs keep the file's
  behaviour (a pin is a pin); the helpers keep theirs (always something that
  works); the page says both.

## Assumptions

The owner accepted these on 2026-12-22, including the policy for a default
that is not ready (non-run callers fall back to the automatic choice; runs
keep it pinned).

1. "Default" means server-wide, for every user of the server. This is the
   only scope that exists today.
2. Any signed-in user may change it. There are no roles yet.
   `docs/plans/acp-user-credentials.md` adds an admin and limits the default
   run agent to it; if that lands first, put this setting behind the same
   check.
3. Ask Fabro, pull request text and completions follow the chosen default.
   If they should stay on the automatic choice, drop section 3; the rest
   stands, and `default_model()` is then used only for display.
4. Only a usable model can be saved from the web.
5. The small model for run titles is out of scope.

## Changes

| File | Change |
|---|---|
| `lib/foundation/fabro-db/migrations/<date>_run_model_default.sql` | New table |
| `lib/foundation/fabro-types/src/` | `RunModelDefaultSetting`; `run_default` on `catalog_api::Model` |
| `lib/apps/fabro-server/src/run_model_default.rs` (new) | Preloaded store and `overlay` |
| `lib/apps/fabro-server/src/server.rs` | The overlay in `effective_manifest_run_defaults`; store wiring at startup, in `replace_runtime_settings` and the test builder; `default_model()`; `ask_fabro_readiness` |
| `lib/apps/fabro-server/src/settings_reconcile.rs` | New scope, fingerprint of `{ provider, name }` |
| `lib/apps/fabro-server/src/server/handler/{sessions,completions,pull_requests}.rs` | Use `default_model()`; qualified selector for PR text |
| `lib/apps/fabro-cli/src/commands/run/publish.rs` | Join `provider` and `name` when both are set |
| `lib/apps/fabro-server/src/server/handler/models.rs`, `handler/mod.rs`, `demo/` | Routes (mutations in the real router only); `run_default`; demo `GET` |
| `docs/public/api-reference/fabro-api.yaml` | Path, `RunModelDefault`, `Model.run_default` |
| `lib/foundation/fabro-api/tests/` | Round-trip for the new schema; `model_round_trip.rs` for `run_default` |
| `lib/packages/fabro-api-client` | Regenerate |
| `apps/fabro-web/app/routes/settings-models.tsx`, `app/lib/queries.ts`, `app/lib/query-keys.ts` | Panel, labels, action column, hook |
| `apps/fabro-web/app/routes/settings-models.test.tsx` (new) | Tests |
| `lib/apps/fabro-cli/src/commands/model.rs`, `tests/it/cmd/model.rs` | Marker in the list; fixture and snapshot |
| `lib/foundation/fabro-config/src/layers/run.rs` | Doc comments on `RunModelLayer`, then `cargo dev docs refresh` |
| `docs/public/core-concepts/models.mdx`, `execution/run-configuration.mdx`, `administration/server-configuration.mdx`, `reference/cli.mdx` | As above |

## Steps

1. Migration, type, preloaded store, `overlay`, with unit tests: the overlay
   writes a qualified name, unsets `provider` and `controls`, keeps
   `fallbacks`.
2. Wire the store into `effective_manifest_run_defaults`, startup, settings
   reload and the test builder. Store-level test: with a stored value, a run
   created with no model resolves to it.
3. The multi-provider regression test (see Tests, criterion 4). It is the
   test that draft 1's design would have failed.
4. Reconcile scope. Test modelled on `settings_reconcile.rs:1376`.
5. `AppState::default_model()` and its unit tests: web value, file value with
   a provider, file alias with no provider, provider only, nothing, not
   ready, unresolvable.
6. OpenAPI, `cargo build -p fabro-api`, handlers, the two routers, the
   conformance test, regenerate the TS client. HTTP test: `PUT`, then create a
   run in the same process.
7. The non-run callers, one commit each, with their existing tests kept
   green.
8. Web panel, labels, action column, tests.
9. CLI marker, fixture and snapshot (`cargo insta pending-snapshots` before
   accepting).
10. Docs, with `cargo dev docs refresh` and `cargo dev docs check`.

## Tests

| Acceptance criterion | Test |
|---|---|
| 1: the page states the default and its source | `settings-models.test.tsx`: each of the three sources renders. Server `tests/it/api`: `GET /settings/run-model` returns `automatic` with the priority provider's default on a fresh server; `settings_file` when the file names a model, including an alias with no provider |
| 2: one row marked | Server: with three providers ready, `GET /models` has exactly one `run_default: true`; two providers offering the same model id mark only the chosen provider's row. Web: one "Default for runs" label; provider defaults read "Provider default" |
| 3: set and reset | Server: `PUT` then `GET` returns `web` and canonical ids (an alias in the request is stored as the id); `DELETE` returns to the file's value; `PUT` of an unknown model and of a not-ready provider are 422; each route refuses an unauthenticated caller (as `tests/it/api/acp_agents.rs:702` does); the demo router has no `PUT`. Web: Save, Reset and "Set as default" call the right requests |
| 4: runs use it, and nothing else changes | Server: after `PUT anthropic/<a>`, a workflow with node A (no model) and node B (`model="<an OpenAI model>"`, no provider) is admitted, A lowered to the Anthropic model and B to OpenAI. A workflow whose `workflow.toml` names a model keeps its own. A file with `[run.model.controls]` does not pass them to the saved model |
| 5: the other callers | One server test each for Ask Fabro readiness (returns the qualified selector), session creation, completions and server PR text. A worker `publish.rs` unit test: a qualified `settings.model.name` is used as given, and `provider` plus `name` are joined |
| 6: not ready | `default_model()` unit test with a stored value whose provider lost its key: `ready: false`, `in_use` is the automatic choice, Ask Fabro readiness still returns a ready model. Web: the warning names the provider and the model in use; the current value stays selectable |
| 7: CLI marker | `fabro-cli/tests/it/cmd/model.rs` snapshot with a `run_default` row; `fabro model test` output unchanged |
| 8: the file wins after an edit | Reconcile tests: a changed `{ provider, name }` clears the row; a changed `fallbacks` or `controls` does not |

## Risks

- **A saved default silently overrides the file.** The source label says
  which is in force, and a change to the model the file names clears the
  saved value.
- **Workflows that set their own model see no change** and their authors may
  think the setting is broken. The help text says the workflow wins.
- **Provider ids that contain a slash, or model ids that do**
  (`openrouter` with `openai/gpt-5.6-sol`). The qualified name is then
  `openrouter/openai/gpt-5.6-sol`. `canonical_model` tries the selector as
  written first; add this case to step 1's tests and to the regression test,
  and if it does not resolve, fix the selector form before going further.
- **Two "default" concepts on one page.** Contained by the rewording in
  requirement 2 and a test that only one "Default for runs" label renders.
- **A run that relies on a not-ready default fails on the worker**, not at
  creation: admission refuses only when no provider is ready at all
  (`petri_check.rs:186`), and Petri pins the unready route
  (`fallback.rs:793`). This is today's behaviour for a file that names such a
  model. The page warns; making admission refuse it is a separate change.
- **Changing what Ask Fabro and PR text pick.** They move from "always the
  automatic choice" to "the chosen default". Named in the help text and the
  changelog.

## Review

Draft 1 was reviewed by Gemini 4 Neon on 2026-12-22. Its claims were checked
against the code before being taken. Taken:

- Overlaying `provider` would have broken multi-provider workflows; the
  overlay now writes a qualified name and no provider (section 1).
- The store must be readable synchronously (section 1).
- `[run.model.controls]` from the file must not be kept for a different model.
- `petri_check` is not a caller to change; session creation goes through
  `canonical_session_model`; the worker's pull request path is a caller too;
  the provider was being dropped on three paths (section 3).
- `default_model()` must resolve aliases and bare names, and `run_default`
  must match provider and id (sections 2 and 4).
- The mutations must not be reachable in demo mode (section 4).
- A not-ready default does not fail admission, contrary to draft 1; the
  policy is now stated once and shown on the page (sections 3 and 5, Risks).
- `manifest_run_defaults()` is not cached; the fingerprint covers only the
  model's identity; `user-configuration.mdx` is generated; the table has no
  row menu; `model_row` is shared with `fabro model test`.

## Deviations

1. **Where the type lives.** `RunModelDefaultSetting` is in
   `fabro_types::catalog_api`, beside `Model`, whose `ProviderId` and
   `ModelId` it uses, rather than in `acp_agent_store.rs`, which is about ACP
   agents. It has a `qualified()` helper for the `provider/model` selector.
2. **What admission stores.** Petri resolves the qualified name at admission:
   the admitted node carries `model = "claude-sonnet-5.5"` and
   `provider = "anthropic"`, not the qualified string. The regression tests
   assert those pairs. A run of the same test with `provider` overlaid (draft
   1's design) fails, as intended.
3. **Model ids with a slash.** Catalog model ids carry no slash: OpenRouter's
   offering is `gpt-5.6-sol`, and `openai/gpt-5.6-sol` is its API id. The
   risk case is covered as `openrouter/gpt-5.6-sol` saved while OpenAI (which
   offers the same id) is also ready: the stage is pinned to OpenRouter.
4. **Step 2's test** checks the resolved run settings and the settings TOML
   handed to Petri, across a reload and a reset. That a created run uses the
   value is tested at admission in steps 3 and 6
   (`a_default_model_put_over_http_reaches_the_next_run`).
5. **First reconcile pass.** With no fingerprint recorded yet, the new scope
   records one and keeps a saved default, as `run_agent_default` does.
6. **Pull request text with no ready provider.** The server path used
   `default_offering_for`, which falls through to any provider's default when
   none is ready. It now uses `in_use`, which is `None` then, so the request
   gets the existing 400 "no LLM model is available for PR generation"
   instead of a model that cannot run. The helper is
   `pull_request_text_model` in `handler/pull_requests.rs`, tested there.
7. **Session and completion paths.** The default applies only when the
   request (or stored session) names neither a model nor a provider; anything
   named goes through the existing resolution unchanged.
8. **API shapes.** `RunModelDefault` and `RunModelChoice` are generated API
   DTOs (a projection of the resolver's result), not replacements.
   `Model.run_default` is in the schema's `required` list and
   `#[serde(default)]` in Rust. The three routes document 401. `PUT` also
   refuses empty values with 422. In demo mode `PUT` and `DELETE` answer 405
   (the demo router has only the `GET`). `AskFabro.default_model` gained a
   description saying it is qualified.
9. **Web.** The reset button reads "Reset": while a value is stored the API
   does not say whether the file names one, so the help text explains both
   outcomes. The ACP notice names the agent by id, to avoid loading the
   agents list. Save is disabled while the chosen provider has no key, so an
   unusable current value stays visible but cannot be saved again. The new
   `isModelListKey` predicate in `queries.ts` revalidates every models list.
10. **CLI fixture.** The second row of the existing fixture gained
    `"run_default": true` instead of adding a new row. The marker is added by
    a `list_model_row` wrapper, so `model_row` (shared with `fabro model
    test`) is unchanged.
11. **Generated docs.** `cargo dev docs refresh` also rewrote the
    `--pull-requests` rows of `reference/cli.mdx` (main's file had drifted
    from the generator). That output is committed as generated.
12. **Migration name.** `2026122201_run_model_default.sql`. Other branches
    started the same day may add a migration with the same prefix; rename on
    merge if they collide.
13. **Worker path, provider only.** `publish.rs` joins `provider` and `name`
    when both are set. A `[run.model]` with a provider and no name still
    falls back to the automatic choice there, as before.
