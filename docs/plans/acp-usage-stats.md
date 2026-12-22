# Plan: Model, token and cost stats for ACP stages on the Usage tab

Spec: none. The requirements are in this plan.

Status: draft 2, written from `main` at `db504ecab`. Draft 1 was reviewed by
Gemini 4 Neon; the Review section at the end records what changed. Built on
`feat/acp-usage-stats`: steps 1 to 12 done; step 13 (the Petri fork) not
needed, see Deviations.

## Problem

A stage that runs on an ACP agent (Claude Code, Codex, Gemini CLI,
Antigravity) shows on the run's Usage tab only while it is in flight, and then
only its run time. Once it finishes the row disappears. A run made only of ACP
stages shows "No model usage. This run didn't call any AI models."

The data is not missing at the source. Petri already records what the agent
reports, and Fabro's projection already knows a model name for the stage. It is
lost in four places in Fabro:

1. **The projection never sets the stage's model.** `fold_prompt`,
   `fold_acp_model` and `set_acp_model`
   (`lib/components/fabro-petri/src/projection/progress.rs:568`, `:612`,
   `:1039`) write `StageProjection.provider_used` (mode `acp`, provider `acp`,
   a model string) and leave `StageProjection.model` empty. `apply_metrics`
   (`projection/engine.rs:465`) copies `acp.usage` into `stage.usage` and leaves
   `usage_by_model` empty. A test asserts this on purpose:
   `assert!(stage.model.is_none(), "an ACP stage names no model")`
   (`lib/components/fabro-petri/tests/acp.rs:219`).
2. **The rollup takes a row's model only from `stage.model`,** and only when
   the usage is not empty (`lib/foundation/fabro-types/src/usage_rollup.rs:132`).
   An ACP stage's tokens and cost still go into the run totals, so a mixed run
   shows totals that no row accounts for.
3. **The usage endpoint takes a row's model only from the rollup.**
   `get_run_usage` (`lib/apps/fabro-server/src/server/handler/usage.rs:155`)
   reads `model` from `rollup_by_node`, and the rollup skips a stage that has
   no completion, no timing and no usage (`usage_rollup.rs:109`). A stage in
   flight that has reported nothing yet therefore has `model: null`, whatever
   the projection knows.
4. **The Usage tab discards a row with no model**
   (`apps/fabro-web/app/routes/run-usage.tsx:68`, `mapStageRow`) and hides a
   finished row with no usage (`:43`, `isVisibleRow`). With no visible row it
   shows the empty state (`:199`).

What the agents send is the other half. From what is in the two repositories:

- **Claude Code.** The recorded run in
  `lib/components/fabro-petri/tests/testdata/acp_claude_code_stage.jsonl` has
  `usage_update` notifications with `used`, `size` and
  `_meta._claude/model`, and no `cost`. Petri's `FORMAT.md:958` says the
  adapter it was written against (`@zed-industries/claude-code-acp` 0.16.2,
  now deprecated) sent no `usage` on the `session/prompt` response. Fabro's
  docs now pin `@agentclientprotocol/claude-agent-acp@0.118.0`
  (`docs/public/agents/acp-sandbox-image.mdx:28`); what that version sends is
  not recorded anywhere here.
- **Gemini CLI.** Petri's `crates/petri/lib/tests/acp_products.rs:66` shows
  `@google/gemini-cli` sending token `usage` on the prompt response and no
  cost.
- **Codex and Antigravity.** Not recorded.

So for Claude Code today a stage reaches Fabro with a model, zero tokens and
no cost. Requirement 2 can be met from data already in hand. Tokens and cost
depend on step 0.

## Requirements

1. A finished ACP stage has a row on the Usage tab, whether or not the agent
   reported tokens or cost.
2. The row names the model the agent ran on. When the agent names none, the
   row names the agent.
3. The row shows the tokens the agent reported. When it reported none, the
   cell says "not reported", and does not show zero.
4. The row shows the cost the agent reported, marked as reported by the agent.
   When it reported none, the cell says "not reported".
5. The "By model" table and the totals row include ACP stages. The totals'
   tokens and cost equal the sum of the rows shown that reported them, and the
   totals row says so when some rows reported nothing.
6. An ACP row is told apart from an API row for the same model name.
7. While an ACP stage runs, its row shows the model, from the moment the
   projection knows one, and any cost reported so far.
8. A run recorded before this change shows its ACP rows too.
9. Other readers of usage agree with the tab: the run summary's model list and
   the CLI's progress and summary output.
10. The server's aggregate usage endpoint keeps reporting API spend correctly
    when ACP stages run.

## Non-goals

- Estimating a dollar cost for an ACP stage from the API price list. See
  Alternatives.
- Changing how API-key stages are counted or shown.
- Per-subagent breakdowns inside an ACP session.
- Tagging cost as "reported" on the run summary panel and in pull request
  text. They show a cost with no source today for every backend; that is a
  separate, small change.

## Approach

### 0. First: record what the agents really send

Fabro installs no ACP agent itself (`docs/public/core-concepts/agents.mdx:46`;
`docker/Dockerfile.agent` has none), so name them. Run one short ACP agent
stage on each of:

- `@agentclientprotocol/claude-agent-acp@0.118.0` (the version the docs pin),
- `@google/gemini-cli` in ACP mode,
- `codex-acp`,
- `agy acp` (Antigravity),

and read the raw `acp` envelopes from the run store. For each, record:

- whether the `session/prompt` response has `usage`, and its fields;
- **whether the token fields overlap.** Petri's `fold_turn_usage`
  (`crates/attractor/steps/src/acp/mod.rs:736`) copies `inputTokens`,
  `outputTokens`, `thoughtTokens`, `cachedReadTokens` and `cachedWriteTokens`
  straight into `TokenCounts`, whose buckets are disjoint
  (`lithos-llm/src/types/response.rs:125`). If an agent's `inputTokens`
  already includes its cached tokens (compare the sum of the fields with
  `totalTokens`), Fabro is double counting cached tokens today, and step 7
  must fix it;
- what a `usage_update` carries: `used`, `size`, `cost`, `_meta`;
- what the response's `_meta` carries;
- the model id from `session/new` or the selection.

Put the result as a table in `docs/public/agents/acp.mdx` under a new "Usage
reporting" heading, and save one redacted transcript per agent beside
`acp_claude_code_stage.jsonl` as a test fixture. Step 7 and the docs depend on
this; steps 1 to 6 do not.

### 1. One rule for "the model a stage's usage goes under"

Add to `fabro-types`, on `StageProjection`:

```rust
/// The model this stage's usage is shown under: its own `model`, or for
/// an ACP stage recorded without one, `acp:<what provider_used names>`.
pub fn usage_model(&self) -> Option<ModelRef>
```

It returns `self.model` when set. Otherwise, when
`provider_used.mode == "acp"`, it returns
`ModelRef { provider: "acp", model_id: provider_used.model or "acp" }`.

The second branch is what makes old runs work (requirement 8). A finished
run's projection is read as stored
(`fabro-server/src/server/run_records.rs:84`,
`fabro-store/src/run_summary_store.rs:196`) and is not folded again
(`fabro-petri/src/projector/mod.rs:482`), so a run recorded before this change
keeps `stage.model == None` for ever, with `provider_used` filled in.

The provider is `acp` and not the model's vendor on purpose: the same model on
an API key and through an agent are billed differently, so they must not
merge into one "By model" row (requirement 6). `ProviderId` is a free string.

Every reader below uses `usage_model()` in place of `stage.model`.

### 2. Set the model in the projection, for new runs

Set `StageProjection.model` wherever the ACP identity is set today:

- `fold_prompt`: `acp:<agent program>`, the only name known at that point.
- `fold_acp_model`: `acp:<selected model>`, **except** when the selection is
  blank or `default` (case-insensitive, the rule `acp_reported_model` already
  applies at `progress.rs:1032`). Claude Code answers `default` from
  `session/new`; that is not a model name, and the program name stays.
- `set_acp_model`: `acp:<reported model>`.
- `apply_metrics`: when `acp.usage` arrives and `stage.model` is still empty,
  set it from `provider_used`.

One helper builds the value so the four sites cannot drift.

With step 1 this is partly redundant. It is still worth doing: it puts the
value in the stored projection, where the stages API, the run summary and any
later reader find it without knowing the fallback.

### 3. Rollup

In `usage_rollup_from_projection` (`usage_rollup.rs:97`):

- Use `stage.usage_model()` for the row's model and in `model_rows`.
- A visit **with** usage sets the row's model, as today. A visit **without**
  usage sets it only while the row has no usage yet. A node retried three
  times, where only the first visit got as far as a real model, keeps that
  model.
- Keep the skip rule at `:109` as it is. `conclusion_stages` and
  `usage_visit_count` depend on it.
- `by_model` keeps its rule: a model appears there only with usage. An agent
  that reports nothing adds no empty "By model" row.

### 4. The usage endpoint

In `handler/usage.rs`, `LiveUsageRow` gains `model: Option<ModelRef>`, taken
from the latest visit's `usage_model()`. `get_run_usage` uses the rollup row's
model when there is one and the live row's otherwise. This is what makes an
in-flight row name its model before any usage exists (requirement 7).

No field is added to the API. An ACP row is one whose
`model.provider == "acp"`; with step 1 that holds for every ACP stage, old or
new. (Draft 1 added a `backend` field; see Alternatives.)

In `fabro-api.yaml`, reword `RunUsageStage.model` from "null when no visit
used an LLM model" to say that an ACP stage's model has provider `acp`.

### 5. The Usage tab

In `run-usage.tsx` and `app/lib/usage.ts`. `isAcp` is
`stage.model?.provider === "acp"`.

**Which rows show.** A row shows when it is in flight, has usage, or is an ACP
row. A finished API or command row with no usage stays hidden, as the test at
`run-usage.test.tsx:107` requires.

**The two cells are decided separately**, because the real cases are mixed: an
agent may report tokens and no cost (Gemini CLI), or a cost and no tokens.

| Cell | Condition | Shows |
|---|---|---|
| Tokens | any token count is above zero | `in / out` with the breakdown tooltip |
| | else, ACP row | "not reported", tooltip "This agent did not report token usage." |
| | else | `— / —` |
| Cost | the usage has a cost | the amount, with `costSourceTag` ("reported" for an agent's own figure) |
| | else, ACP row | "not reported" |
| | else, any token count above zero | "unknown", as today |
| | else | `—` |

An in-flight API row that has a model and no response yet keeps showing `—`,
not `0 / 0`.

**The model cell** shows `acp:<model>` like any other `provider:model`, with
an "ACP" label beside it.

**The totals row.** Tokens: the server's totals. Cost: the server's total when
it has one. When it has none only because ACP rows reported no cost (every
priced row's cost is known, and the unpriced rows are all ACP), show the sum
of the rows that have a cost, with a note under it: "Excludes N ACP stages
that reported no cost." When an API row is unpriced, "unknown", as today. When
no visible row has tokens or cost, the totals cells show `—`.

**`hasUsage`** (`usage.ts:31`) is aligned with the Rust `usage_is_empty`
(`fabro-types/src/usage.rs:141`): a usage with a cost of exactly zero is
usage. Today the browser treats it as empty while the server lists it under
"By model".

**The stage popover** (`components/stage-popover.tsx:42`, `TokensRow`) shows
`0 in / 0 out` for a finished stage that reported nothing, because its check
for missing counts never fires on a zero-valued usage. Gate it on `hasUsage`.

**The stage list's model popover** (`routes/run-stages.tsx:1044`) labels
`provider_used.model` "Agent" for every ACP stage, even when it holds a model
name. Label it "Model" when it differs from the agent's program.

### 6. Live cost

In the `usage_update` arm of `fold_acp` (`progress.rs:711`): when the stage
has no completion yet, and the update has `cost.amount` that is finite and not
negative with `cost.currency == "USD"`, set `stage.usage.cost` to it, source
`Provider`, converted to micros exactly as Petri does
(`acp/mod.rs:717`, round to nearest), so the live figure and the final one
cannot differ by a micro. The value is cumulative for the session: it
replaces, it is not added. `step.finished` then overwrites `stage.usage` with
`acp.usage`, as today.

The recorded Claude Code run sends no `cost`, so this may do nothing for the
agents in use. It is a dozen lines and keeps Fabro correct for an agent that
does send it. If step 0 finds that none does, drop this step and say so under
Deviations.

Tokens are not available live: `usage_update` carries the context window, not
billed tokens. The token cell says "not reported" until the stage ends.

A retried stage starts a new session while `stage.usage` still holds the
first attempt's figures until the new attempt reports. That is how API stages
behave too; left as it is.

### 7. Tokens from agents that do not send them, and overlapping counts (Petri fork, conditional)

Only after step 0:

- If an agent's token fields overlap, change `fold_turn_usage` in the fork to
  build disjoint buckets (lithos has `TokenCounts::from_inclusive`), add the
  case to the fork's scripted agent, and bump the fork.
- If an agent puts token counts somewhere Petri does not read (the response's
  `_meta`), read them there, in the fork.
- If an agent sends no token counts at all, change nothing. The row says "not
  reported".

### 8. The other readers

- **Run summary models** (`fabro-store/src/run_summary.rs:147`, `run_models`):
  use `usage_model()`. No list in the web or the CLI renders `Run.models`
  today, so this is checked through `GET /api/v1/runs/{id}`.
- **Aggregate usage** (`fabro-server/src/server.rs:1713`,
  `accumulate_usage_rollup`; served by `GET /api/v1/usage`,
  `handler/system.rs:723`): **skip `by_model` rows whose provider is `acp`.**
  Once ACP stages have a model they would enter this accumulator, and
  `Usage::saturating_add` drops the cost of a sum as soon as one operand has
  tokens and no cost. One Gemini CLI run would blank the server's total API
  spend until the next restart. No page in the web reads this endpoint today.
  See Assumptions.
- **CLI live progress**
  (`fabro-cli/src/commands/run/run_progress/petri.rs:197`, `usage_of`) and
  **`fabro events --pretty`** (`commands/run/petri_stream.rs:575`,
  `usage_summary`): both read only `pebble.usage` and `prompt.usage`. Add
  `acp.usage`.
- **CLI run summary** (`commands/run/output.rs:211`): prints "Cost:" only
  inside `if total_tokens > 0`, so a run with a reported cost and no tokens
  prints none. Print the cost whenever there is one.

Run totals (`rollup.totals`, `Run.usage`, the pull request's cost line,
release cost metrics) already include ACP usage today and already lose their
cost when an ACP stage reports tokens with no cost. This plan does not change
that; the Usage tab's totals row (step 5) is where it is made visible.

## Alternatives rejected

- **Fix it only in the web, by reading `provider_used` from the stages API.**
  The tab would then disagree with "By model", the totals and the run
  summary's models.
- **A `backend` field on `RunUsageStage`** (draft 1). It needed an OpenAPI
  change, a `with_replacement` for the existing `RunAgentBackend`, the demo
  fixtures and a regenerated client, to carry what `model.provider == "acp"`
  already says once every ACP stage has a model.
- **Use the real vendor as the provider (`anthropic:claude-sonnet-5-5`).** It
  would merge subscription usage with API-key usage, and an agent's model ids
  (`opus`, `default`) often do not resolve in the catalog.
- **Estimate cost from the catalog (`Catalog::estimate_cost`).** An ACP agent
  is usually on a subscription, so an API-rate figure is a number nobody is
  billed, and it would sit in the same column as real spend. If it is wanted
  later it needs its own `CostSource` so it can be labelled "estimate at API
  rates" and kept out of totals; `CostSource` is in the external `lithos-llm`
  crate.
- **Include ACP in the aggregate endpoint.** See step 8.
- **A migration that rewrites stored projections.** The read-time fallback in
  step 1 does the same with no write.

## Assumptions

The owner confirmed all four on 2026-12-22: assumption 4 before the work
began (when an agent sends no token or cost data, "not reported" is
acceptable), and assumptions 1 to 3 after it was built as written.

1. `acp:<model>` with an "ACP" label is acceptable wording for the model cell.
2. The aggregate usage endpoint stays API-only. The alternative is to include
   ACP as its own section with its own total, which needs an API change.
3. An agent's reported cost is shown as is, even on a subscription where the
   figure is notional. It is labelled "reported".
4. When an agent reports tokens and no cost, the cell says "not reported" and
   Fabro does not estimate.

## Changes

| File | Change |
|---|---|
| `lib/foundation/fabro-types/src/run_projection.rs` | `StageProjection::usage_model()` |
| `lib/foundation/fabro-types/src/usage_rollup.rs` | Use `usage_model()`; the retry rule for a row's model |
| `lib/components/fabro-petri/src/projection/progress.rs` | Helper; set `stage.model` in `fold_prompt`, `fold_acp_model` (not for `default`), `set_acp_model`; read `cost` in the `usage_update` arm |
| `lib/components/fabro-petri/src/projection/engine.rs` | `apply_metrics`: set `stage.model` for an ACP stage when still empty |
| `lib/components/fabro-petri/tests/acp.rs`, `tests/testdata/scripted_acp_agent.py` | `assert_on_acp` (`:219`) now expects the model; the scripted agent can send a `cost` |
| `lib/components/fabro-petri/VIEWS.md` | Line 139 says an ACP stage has "no model rows"; update |
| `lib/apps/fabro-server/src/server/handler/usage.rs` | `LiveUsageRow.model`; fall back to it |
| `lib/apps/fabro-server/src/server.rs` | `accumulate_usage_rollup` skips provider `acp` |
| `lib/components/fabro-store/src/run_summary.rs` | `run_models` uses `usage_model()` |
| `docs/public/api-reference/fabro-api.yaml` | Reword `RunUsageStage.model`'s description. No schema change |
| `apps/fabro-web/app/routes/run-usage.tsx`, `app/lib/usage.ts` | Visibility, the two cells, the ACP label, the totals row, `hasUsage` |
| `apps/fabro-web/app/components/stage-popover.tsx`, `app/routes/run-stages.tsx` | `TokensRow` gate; "Model" or "Agent" label |
| `lib/apps/fabro-cli/src/commands/run/run_progress/petri.rs`, `run/petri_stream.rs`, `run/output.rs` | Read `acp.usage`; print a cost with no tokens |
| `docs/public/agents/acp.mdx`, `core-concepts/agents.mdx`, `agents/acp-sandbox-image.mdx` | "Usage reporting" table; what the tab shows. `acp-sandbox-image.mdx:54` says Fabro computes a cost from token counts for ACP runs, which is not so; correct it |
| Petri fork `crates/attractor/steps/src/acp/mod.rs` (conditional) | Step 7 |

## Steps

1. Step 0: capture, the docs table, the fixtures. No code.
2. `usage_model()` with unit tests (model set; ACP with a model; ACP with
   none; not ACP).
3. Projection: the helper and the three `progress.rs` sites. Update
   `assert_on_acp` (`tests/acp.rs:219`), which fails here by design.
4. `apply_metrics` fallback. Extend
   `an_acp_agent_stage_keeps_its_sessions_usage` (`engine.rs:768`) to assert
   `stage.model == acp:acp`.
5. Rollup: `usage_model()` and the retry rule.
6. Usage endpoint: the live row's model.
7. Aggregate: skip `acp`.
8. Web: visibility, cells, totals, `hasUsage`, the two popovers.
9. Live cost.
10. CLI: the three readers.
11. Run summary models.
12. Docs.
13. Step 7 in the Petri fork, only if step 0 calls for it.

## Tests

| Acceptance criterion | Test |
|---|---|
| 1: a finished ACP stage has a row | `usage_rollup.rs`: a completed stage with `model = acp:x` and empty usage yields a row with that model. `run-usage.test.tsx`: it renders, with "not reported" in both cells |
| 2: the model, or the agent | `progress.rs`: a prompt with no selection gives `acp:<program>`; a selection of `default` keeps the program; a `usage_update` naming a model replaces it. `tests/acp.rs` end to end with the scripted agent |
| 3, 4: each cell on its own | `run-usage.test.tsx`, one case per row of the table in step 5: tokens and cost; tokens only; cost only; neither; an in-flight API row with a model and no usage shows `—` |
| 4: the "reported" tag | `run-usage.test.tsx` on an ACP row with a `provider` cost. `tests/acp.rs` with the scripted agent sending a `cost` |
| 5: by-model and totals | `usage_rollup.rs`: one API stage and one ACP stage give two `by_model` rows. Web: totals with an ACP row that has no cost show the priced sum and the "Excludes 1 ACP stage" note; with an unpriced API row, "unknown"; with only non-reporting rows, `—` |
| 6: kept apart | `usage_rollup.rs`: `anthropic:claude-x` and `acp:claude-x` are two entries |
| 7: live model and cost | Server `handler/usage.rs` test: an in-flight ACP stage with no usage returns its model. `progress.rs`: a USD `cost` sets the stage's cost with source `Provider`; a non-USD, negative or non-finite one sets none; an update after completion changes nothing. `run-usage.live.test.tsx`: the in-flight row shows the model |
| 8: old runs | `usage_model()` unit test, and a rollup test over a projection with `model: None` and an ACP `provider_used`. A stored-projection JSON fixture from before the change deserializes and yields the row |
| 9: other readers | `run_summary.rs`: an ACP-only run lists its model. CLI unit tests: `usage_of` and `usage_summary` read `acp.usage`; the summary prints a cost with zero tokens |
| 10: aggregate keeps API spend | Server `tests/it/scenario/usage.rs`: after one API run and one ACP run that reported tokens and no cost, `GET /api/v1/usage` still has the API run's cost and no `acp` row |
| Retries keep the real model | `usage_rollup.rs`: visit 1 with usage under `acp:m`, visit 2 with none under `acp:program`, gives a row under `acp:m` |
| No regression | `run-usage.test.tsx:107` (a model-less non-LLM row stays hidden) passes unchanged; the API-stage rollup tests pass unchanged |

## Risks

- **Step 0 finds overlapping token counts.** Then Fabro is over-reporting
  cached tokens for that agent today, in run totals as well as here. Step 7
  fixes it in the fork; say so in the changelog.
- **A model name changes mid-stage.** The stage first carries the program
  name, then the selected model, then the reported one. `stage.model` is a
  single value, so the last one wins and the whole stage's usage goes under
  it, as `provider_used` behaves today.
- **A reported cost that is not real money.** Labelled "reported"; the docs
  say an agent on a subscription may report a notional figure.
- **Two totals that differ.** The tab's totals row may show a partial sum
  with a note while the run header shows no cost. The note says why.
- **The Petri fork is pinned by branch.** Step 7 changes it; land the fork
  change first and update `Cargo.lock` in the same pull request as any Fabro
  code that relies on it.

## Review

Draft 1 was reviewed by Gemini 4 Neon on 2026-12-22. Its claims were checked
against the code before being taken. Taken:

- In-flight rows got their model only from the rollup, which skips them
  (Problem 3, step 4).
- ACP rows in the aggregate accumulator would blank the server's total cost
  (step 8, requirement 10).
- Tokens and cost must be decided per cell; draft 1's single "usage is empty"
  switch was wrong for every real agent (step 5).
- Stored projections are never folded again, so old runs need a read-time
  fallback (step 1, requirement 8), and a zero-usage retry must not replace a
  real model (step 3).
- The `backend` field was dropped in favour of `model.provider == "acp"`.
- Step 0 names the agents and checks for overlapping token counts.
- `default` is not a model name (step 2).
- Wrong citations: the stage popover does not show `acp:<model>`; there is no
  server-wide usage page in the web; the runs list does not render models; the
  CLI path; the test that asserts `model == None`.
- More readers: `fabro events --pretty`, the CLI summary, the two popovers,
  and a wrong sentence in `acp-sandbox-image.mdx`.

Not taken: clearing `stage.usage` when a stage is retried. It would change
API stages too, and is outside this request.

## Deviations

- **Step 0 was done from recorded data, not by running the agents.** No
  vendor accounts were available. Verified: Claude Code through
  `@zed-industries/claude-code-acp` 0.16.2, from the recorded session
  `acp_claude_code_stage.jsonl` (model in `usage_update._meta._claude/model`,
  no `cost`, no prompt `usage`). Partly verified: Gemini CLI 0.45.2, from
  Petri's `acp_products.rs`, which asserts that token `usage` arrives on the
  prompt response but keeps no raw payload, so whether its `inputTokens`
  overlaps `cachedReadTokens` is unknown. Not verified: `claude-agent-acp`
  0.118.0, `codex-acp`, `agy acp`. No new fixtures were saved, since there was
  nothing new to record; the docs table says which rows are unrecorded.
  Step 7 (the Petri fork) is therefore not triggered: nothing recorded shows
  overlapping counts or tokens in `_meta`.
- **One builder for the ACP identity lives in `fabro-types`.** The plan put
  the helper in `progress.rs`. `ModelRef::acp(name)`, `ModelRef::is_acp()` and
  `ModelRef::ACP_PROVIDER` are in `fabro-types/src/usage.rs`, so the
  projection, `usage_model()`, the rollup, the server and the aggregate all
  build and test the same value. The projection's helper
  (`set_acp_stage_model` in `fabro-petri/src/projection/model.rs`) calls it.
- **`usage_model()` reads a blank or `default` name as none.** A projection
  stored before this change can hold `provider_used.model == "default"` (a
  selection of `default` with no later report); that goes under `acp:acp`,
  not `acp:default`.
- **`provider_used` is unchanged.** Only `stage.model` skips `default`;
  `fold_acp_model` still writes the selection into `provider_used` as before.
  `fold_prompt` fills `stage.model` with the program whenever it is still
  empty, even when `provider_used` already names a selection of `default`.
- **`apply_metrics` sets the fallback for every finished stage**, not only
  when `acp.usage` arrives, through `usage_model()` (a no-op for a stage that
  is not on ACP). In the end-to-end test the agent stage on ACP comes out as
  `acp:python3`, its program, because its events name it; the unit test in
  `engine.rs` covers `acp:acp`.
- **The rollup's no-usage rule applies to every stage, as written.** A
  finished API stage with no usage now reports its model on
  `GET /runs/{id}/usage`; the Usage tab still hides it.
- **The aggregate test is a unit test.** Requirement 10 is tested on
  `accumulate_usage_rollup` in `fabro-server/src/server/tests.rs` (an API
  rollup and an ACP rollup with tokens and no cost), not as a scenario in
  `tests/it/scenario/usage.rs`: a scenario needs a whole ACP run through the
  server, and the rollup and the accumulator are each tested on their own.
- **The API spec's description was reworded; the TypeScript client did not
  change.** The generator emits no description for that nullable reference.
- **"Model" or "Agent" in the stage list's popover is decided from the
  stream.** The web does not know the agent's program, so the popover labels
  `provider_used.model` "Model" when it is a model the stage's stream
  reports (`attractor.acp.model`, or a `usage_update`'s `_meta`), and "Agent"
  otherwise (`acpModelNamesOf` in `app/lib/petri-stream.ts`).
- **The live-row test is in `run-usage.test.tsx`,** not
  `run-usage.live.test.tsx`, which tests the SSE refresh path.
- **The totals note shows whenever ACP rows reported no cost,** also when
  the server's total has a cost (requirement 5: "says so when some rows
  reported nothing"). A summed cost keeps its source tag when every part has
  the same source, else it is tagged "summed".
- **Live cost (step 9) was kept** although no recorded agent sends `cost`:
  three of the agents are unrecorded, and Petri already reads it.
- **The CLI summary's usage lines were extracted into `usage_lines`** so they
  can be tested. A cost of exactly zero with no tokens prints nothing, as a
  zero cost with tokens did before.
- **`VIEWS.md`** was updated in both the usage and the provider-and-model
  rows.
