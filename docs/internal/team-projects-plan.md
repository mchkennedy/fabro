# Team projects: implementation plan

Status: revision 2. Revision 1 was reviewed externally (Gemini 4 Neon); the
findings and what changed are in section 9.

Branch: `team-projects`, cut from `project-init`.

## 1. Goal

A team registers a repository with the Fabro server as a **project**. From then
on, anyone on the team can, from the web UI, Slack or their own coding agent:

- see which projects are tracked,
- open a project and see its runs and what needs a response,
- start a brief, an exploration or any other workflow the project ships,
- and manage the project's integrations.

Web onboarding does as much of the integration setup as the platforms allow
and gives exact instructions for the rest. Every integration surface (GitHub,
Slack, MCP) explains, in the onboarding wizard and in project settings, how a
person uses it.

Today none of this exists. Runs are durable but the server has no project
record, no workflow catalog, no way to start a named workflow with inputs from
the web, and no action on GitHub events. Slack only answers gates.

## 2. Scope

In scope, in build order: the project record and Projects pages; the workflow
catalog and launch with inputs; the attention list; GitHub triggers by webhook
and by polling; Slack runtime configuration, commands and run threads; project
settings and the onboarding wizard; MCP tools; public docs.

Out of scope (later plans): gate assignees and roles, check runs and PR review
write-back, sandbox CI, prototype fan-out with child runs, a comparison view,
steering from Slack, budget caps, "open pull request" attention items, and the
GitHub Actions relay from revision 1.

## 3. Decisions

### D1. A project is one GitHub repository

New migration in `lib/foundation/fabro-db/migrations/`, following
`2026071103_automations.sql` (TEXT slug id with a CHECK, 64-hex `revision`,
optimistic concurrency):

```sql
CREATE TABLE projects (
    id             TEXT PRIMARY KEY,   -- slug, default from the repository name
    revision       TEXT NOT NULL,      -- content hash; ETag / If-Match
    name           TEXT NOT NULL,
    repository     TEXT NOT NULL UNIQUE, -- GitHub "owner/name", stored lowercase
    default_branch TEXT NOT NULL,
    environment_id TEXT NOT NULL,      -- a Docker or Daytona environment
    settings_json  TEXT NOT NULL,      -- ProjectSettings, below
    created_by     TEXT NOT NULL,      -- Principal as JSON
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL
);
```

`ProjectSettings` is a versioned struct with `#[serde(deny_unknown_fields)]`
and defaults for every field:

```text
version: 1
trigger_workflows: ["brief", "explore"]   # what GitHub and Slack may start
github:
  comment_commands: true
  label_triggers: false
  max_active_triggered_runs: 3
slack:
  channel_id: null          # Slack channel ID, e.g. "C0123"
  channel_name: null        # display only
  allow_start: true
  notify: ["run.completed", "run.failed"]
```

A new crate `lib/components/fabro-project` holds the model, validation and
`ProjectStore`, shaped like `fabro-automation/src/store.rs`. The store is built
in `build_app_state` and exposed through an `AppState` accessor.

`environment_id` is required and validated with the same rules as
`resolve_automation_environment` (exists, enabled, Docker or Daytona).

Deleting a project deletes its record and its rows in the tables below. It
never deletes runs or touches the repository.

### D2. Runs are linked by repository, at query time

No column is added to `runs`. That table is written only by the Petri projector
(`UPSERT_PETRI_RUN_SQL`), and a column set elsewhere would be lost when the
projection is rebuilt.

A run belongs to a project when its repository is the project's:
`lower(runs.repository_name) = projects.repository` and the run summary's
repository provider is GitHub. This covers runs from every entry point,
including runs on a local folder whose origin is that repository, and runs
created before the project was registered.

- Add an expression index on `lower(repository_name)`.
- `RunSummaryListQuery` and `push_filters` gain a `repository` filter that
  applies both conditions.
- `GET /runs` gains a `project` query parameter (a project id), resolved to
  that filter in the handler. `GET /projects/{id}/runs` is the same list.

### D3. The workflow catalog is read from the default branch

`GET /projects/{id}/workflows` checks out the default branch head through a
`GitRepoCache` configured with `GitIsolation` (as project setup does) and lists
`.fabro/workflows/*/workflow.toml`, skipping directories whose name starts
with `_`. For each workflow it returns:

- `slug`: the directory name.
- `description`: `[workflow] description`, else the graph's goal if it has no
  template expression, else null.
- `inputs`: one entry per input name, with `default` (from `[run.inputs]`,
  null when absent) and `required` (true when the name is referenced as
  `{{ inputs.<name> }}` in the graph or its prompt files and has no default).
  Reuse the analysis that already produces the "undefined input" validation
  warning; do not write a second template scanner.

The result is cached by head commit and refreshed on demand
(`?refresh=true`) and when a default-branch push is seen.

The response carries `setup`: `ready`, or `not_set_up` when the branch has no
`.fabro/workflows`.

Workflow definitions stay in the repository. The server never stores an
editable copy.

### D4. Launch reuses the automation materializer

`POST /projects/{id}/runs` with
`{ workflow, inputs?, goal?, title?, branch? }`:

1. Check `workflow` against the catalog (404 `workflow_not_found`) and that
   every required input is present (422 `missing_input`).
2. Resolve the project's environment as `resolve_automation_environment`
   does.
3. Materialize through the automation materializer. Generalize
   `AutomationRunMaterializeInput` so the automation id becomes an opaque
   label used only for the temp directory prefix.
4. The **target** is the project repository at `branch` (default: the default
   branch). The **workflow source** is always the project repository at the
   default branch, even when `branch` is given, so a run never executes
   workflow files from an unreviewed branch.
5. Build the `RunIntent` with `args.inputs` and the labels
   `fabro.project=<id>` and `fabro.trigger=<web|api|mcp|github|slack>`.
6. `create_run_from_intent`, then `lifecycle::queue_run_start`. The run
   starts; it does not wait as `Submitted`.

Guard: `RequiredRunManagementActor`. The Git cache used here must have
`GitIsolation`; the existing `automation_repo_cache` does not, so either give
it isolation or use the project-setup cache.

`POST /automations/{id}/runs` gains an optional body `{ inputs }` on the same
path, so API-triggered automations can carry an issue or PR number.

### D5. Attention is derived, not stored

`GET /projects/{id}/attention` and `GET /attention` (all projects) return
items derived from run summaries, with no call to GitHub:

- `question`: status `Blocked` with a `current_question`.
- `approval`: status `Pending` with reason `ApprovalRequired`.
- `failed`: status `Failed`, completed in the last 7 days, `superseded_by`
  is null, not archived.

Each item has the run id, title, workflow, project id, kind, a one-line
summary (the question text or failure reason) and a timestamp.

`?mine=true` keeps items whose run `created_by` is a `Principal::User` equal
to the caller. Runs created by Slack or GitHub triggers are never "mine".

### D6. GitHub triggers

**Router.** `lib/apps/fabro-server/src/github_triggers.rs` takes a normalized
event and:

1. Finds the project by repository. Events for untracked repositories are
   ignored.
2. Dedupes on the event key (the delivery id for webhooks, the comment or
   event id for polling) in a `github_trigger_events` table:

   ```sql
   CREATE TABLE github_trigger_events (
       event_key      TEXT PRIMARY KEY,
       project_id     TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
       received_at_ms INTEGER NOT NULL,
       event          TEXT NOT NULL,   -- e.g. "issue_comment"
       outcome        TEXT NOT NULL,   -- started | ignored | refused
       detail         TEXT             -- run id or reason
   );
   ```

   Rows older than 7 days are pruned. The newest row per project is the "last
   delivery" shown in the UI.
3. Recognizes two triggers:
   - `issue_comment` created, on an issue or pull request, whose body's first
     line is `/fabro <workflow> [text]` (when `comment_commands` is on);
   - `issues` labeled with `fabro:<workflow>` (when `label_triggers` is on).
4. Refuses unless `<workflow>` is in the project's `trigger_workflows` and in
   the catalog.
5. Authorizes the sender: calls GitHub for the sender's permission on the
   repository and requires `write`, `maintain` or `admin`.
   `author_association` alone is not trusted. Events sent by bots are
   ignored.
6. Enforces `max_active_triggered_runs` (active runs with the label
   `fabro.trigger=github` in the project).
7. Launches through D4 with inputs `issue_number`, `issue_url`, `request` (the
   text after the workflow name) and `trigger_user`. The issue body is not
   passed; the workflow reads it in the sandbox as data.
8. Writes one issue comment back: the run link, or why nothing started. A
   refusal for lack of permission is not commented, to avoid giving outside
   users a way to make the bot post.

**Webhook delivery.** `/api/v1/webhooks/github` is always mounted, with
`Arc<AppState>`, and reads `GITHUB_APP_WEBHOOK_SECRET` from the vault per
request (404 when it is absent). After the signature check it normalizes
`issue_comment`, `issues` and `push` and hands them to the router (`push` to
the default branch only invalidates the catalog cache).

**Polling delivery**, for a server with no public URL (for example one that is
only on a tailnet). A poller task per project lists new issue comments
(`GET /repos/{o}/{r}/issues/comments?since=…`) and, when `label_triggers` is
on, issue events (`GET /repos/{o}/{r}/issues/events`), using the installation
token and `If-None-Match` so unchanged polls cost no rate limit. Interval: 60
seconds. The cursor is stored per project:

```sql
CREATE TABLE github_poll_cursors (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    stream     TEXT NOT NULL,          -- "comments" | "events"
    etag       TEXT,
    since      TEXT,                   -- RFC 3339
    PRIMARY KEY (project_id, stream)
);
```

A new project starts its cursor at creation time, so old comments never fire.

**Delivery mode** is a server setting,
`[server.integrations.github.webhooks] strategy`, which gains the value
`"poll"`. `server_url` and `tailscale_funnel` behave as today. With no strategy
set, the server polls when it has no HTTPS public URL and expects webhooks
otherwise. The integration status (D9) reports the effective mode.

**App event subscription.** Both App manifests
(`lib/apps/fabro-server/src/install.rs` and
`lib/apps/fabro-cli/src/commands/install.rs`) set
`default_events: ["issue_comment", "issues", "push"]`, and set
`hook_attributes.url` only when the canonical URL is HTTPS. An existing App's
subscriptions cannot be changed through the API, so `AppInfo` also parses
`events` from `GET /app`, and the UI shows which are missing with the App
settings link and the boxes to tick. Polling needs no subscription.

### D7. Slack

**Runtime configuration.**

- `fabro-slack`'s connection loop takes a `CancellationToken`.
  `AppState` holds a Slack supervisor handle that can stop the running service
  and start a new one. The startup path builds its first service through the
  same supervisor.
- Non-secret configuration moves to a single-row table read at startup and on
  change. When the row is absent, `settings.toml` applies as today.

  ```sql
  CREATE TABLE integration_settings (
      integration   TEXT PRIMARY KEY,  -- "slack"
      settings_json TEXT NOT NULL,     -- { enabled, default_channel_id }
      updated_at_ms INTEGER NOT NULL
  );
  ```

- `PUT /system/integrations/slack` takes `{ bot_token?, app_token?,
  default_channel_id?, enabled }`. It validates new tokens against Slack
  (`auth.test` for the bot token, a Socket Mode connection open for the app
  token), writes them to the vault under the existing names
  (`FABRO_SLACK_BOT_TOKEN`, `FABRO_SLACK_APP_TOKEN`), writes the row and
  restarts the service. Tokens are write-only: no endpoint returns them.
- `GET /system/integrations/slack/channels` lists the channels the bot is a
  member of (`users.conversations`), for the channel picker.
- `GET /system/integrations/slack/manifest` returns a Slack app manifest:
  Socket Mode on; interactivity on; bot scopes `chat:write`,
  `app_mentions:read`, `channels:history`, `groups:history`, `channels:read`,
  `groups:read`; bot events `app_mention`, `message.channels`,
  `message.groups`. The UI offers it as a copyable block and as a "Create
  Slack app" link to
  `https://api.slack.com/apps?new_app=1&manifest_yaml=<encoded>`.
- `docs/internal/server-secrets-strategy.md` says live rotation is
  unsupported. Update its Rotation section: Slack tokens are the one
  exception, rotated through this endpoint, which restarts only the Slack
  service.

**Per project** (`ProjectSettings.slack`).
`POST /projects/{id}/integrations/slack/test` posts a test message to the
project channel and reports `not_in_channel` distinctly.

**Commands.** `dispatch.rs` currently drops top-level `app_mention` events;
it now parses them. Messages from bots (`bot_id` set, or a `subtype`) are
ignored. In a channel bound to a project:

| message | effect |
|---|---|
| `@fabro help` | lists commands and the startable workflows |
| `@fabro status` | active runs and the attention list |
| `@fabro waiting` | attention items only |
| `@fabro brief <text>` / `explore <text>` / `run <workflow> <text>` | launches through D4 with input `request`; the workflow must be in `trigger_workflows` |
| `@fabro projects` | all projects; works in any channel the bot is in |

Launch commands need `allow_start`. Any member of the bound channel can use
them; the UI says so beside the toggle. The run's creator is the
`Principal::Slack` user.

**Run threads.**

```sql
CREATE TABLE slack_threads (
    channel_id  TEXT NOT NULL,
    thread_ts   TEXT NOT NULL,
    run_id      TEXT NOT NULL,
    question_id TEXT,                  -- set for a gate question message
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (channel_id, thread_ts, question_id)
);
```

- A run started from Slack owns the thread under the starting message. Its
  lifecycle notifications and gate questions post into that thread.
- The in-memory question-to-thread map is replaced by this table, so freeform
  replies survive a restart.
- Gate questions for a project's other runs post to the project channel
  instead of the server default channel. Runs with no project use the default
  channel as today.

### D8. Web UI

All screens use the existing primitives and tokens: `Panel`, `Row`, `Badge`,
`Dot`, `SettingsPageIntro` from `components/settings-panel.tsx`; `Stepper`,
`StepPanel`, `CardPicker`, `Field`, `HelpDisclosure`, `RepositoryPicker` from
`components/wizard/`; `EmptyState`, `ErrorState`, `LoadingState`;
`CopyButton`, `ConfirmDialog`, button and input classes from
`components/ui.tsx`; `useToast`. Reads are SWR hooks in `lib/queries.ts` with
keys in `lib/query-keys.ts`; writes follow `settings-mcps-new.tsx`. No direct
`useEffect` (`docs/internal/react-effects-policy.md`). No new component
library and no new colors.

Two existing pieces need small changes before reuse:

- `Toggle` in `settings-panel.tsx` is display-only. For editable switches use
  the interactive control the automation and environment forms already use;
  if there is none, add one `Switch` in `components/ui.tsx` built on
  Headless UI (already a dependency) with the same look as `Toggle`.
- `RuntimeStatusLabel`, `IntegrationRow` and `IntegrationValue` are private
  to `routes/settings-integrations.tsx`. Move them to
  `components/integration-status.tsx` and import them from both places.

Routes (added to `router.tsx`, with `router.test.tsx` updated):

| route | screen |
|---|---|
| `projects` | List. One card per project: repository, active run count, attention count, integration status dots. Empty state leads to onboarding. |
| `projects/new`, `projects/new/:step` | Onboarding wizard. |
| `projects/:id` | Overview: attention panel, active runs, recent runs, launch buttons. |
| `projects/:id/settings` | Project settings. |

"Projects" becomes the first item in `layouts/navigation.ts`. The `/` redirect
is unchanged. The Runs board gains a project filter beside the repository
filter.

**Launch dialog.** "New brief" and "New exploration" appear when the catalog
has `brief` and `explore`; "Run workflow" lists the rest. The dialog renders a
field per input, prefilled with its default and marked when required, and
navigates to the new run.

**Project settings.** One page of stacked panels, in the style of the settings
routes:

- **General**: name, default branch, environment.
- **Workflows**: the catalog, a refresh action, the list of workflows GitHub
  and Slack may start (`trigger_workflows`), and a link to the repository
  setup wizard.
- **GitHub**: App access to the repository, missing permissions, delivery
  mode, event subscription (webhook modes only), last delivery, and the
  trigger switches.
- **Slack**: workspace connection state, channel picker, start and
  notification switches, test message.
- **Coding agents (MCP)**: connection commands and the tool list.
- **Danger zone**: delete project, behind `ConfirmDialog`.

Each integration panel has a "How to use this" `HelpDisclosure` whose text is
filled with the project's own values: the exact comment to post, the label to
add, the Slack message to send, the request to give a coding agent. The text
lives in one module, `lib/integration-guides.ts`, used by both settings and the
wizard, and covers:

- GitHub: `/fabro brief <question>` and `/fabro explore <question>` on an
  issue or pull request; who may use it; which workflows are allowed; where
  the reply appears.
- Slack: the commands in D7; that gates arrive as buttons and freeform
  answers are thread replies; that a run started in Slack keeps its thread.
- MCP: `fabro auth login --server <server URL>`, then
  `fabro mcp init claude` (also `cursor`, `windsurf`); the project tools from
  D10; example requests such as "list Fabro projects", "what is waiting on me
  in <project>", "start a brief in <project> about …".

Settings → Integrations stops being read-only for Slack: it gets the workspace
connection panel, and a link to Projects for per-project settings.

**Onboarding wizard.** State follows `lib/project-setup.ts` (a reducer kept in
sessionStorage through `useSyncExternalStore`). Steps:

1. **Repository.** `RepositoryPicker`, which lists the repositories the App
   reaches. Below it, the same "install the App on another repository" link
   and refresh that `repository-setup.tsx` has, since an uninstalled
   repository cannot be listed.
2. **Workflows and environment.** Shows the catalog and an environment
   picker, preselecting the default environment. When the repository is
   `not_set_up`: a link to the repository setup wizard, the note that setup
   arrives as a pull request that must be merged, and a "Re-check" button.
   The step can be submitted either way. Submitting creates the project.
3. **GitHub.** The GitHub settings panel: delivery mode, what is missing,
   trigger switches, a "Check" button.
4. **Slack.** Skippable. If the workspace is not connected: the "Create Slack
   app" link, where to find the two tokens (including that the app-level
   token needs `connections:write`), and the token fields. Then: invite the
   bot to a channel, pick the channel, send a test message.
5. **Coding agents.** Skippable. The MCP panel.
6. **Done.** Summary of what is connected and what was skipped, and a link to
   the project.

Steps 3 to 5 are the settings panels acting on the created project, and each
saves when changed; the wizard says so. A person who leaves after step 2 has a
working project and finishes in settings.

### D9. One status endpoint drives the integration panels

`GET /projects/{id}/integrations` returns everything the panels show, so the
wizard and settings never infer state client-side:

- `github`: `repository_access` (bool), `missing_permissions`,
  `delivery_mode` (`webhook` | `funnel` | `poll`), `webhook_url`,
  `subscribed_events`, `missing_events` (empty in `poll`), `last_delivery`
  (time, event, outcome).
- `slack`: workspace `status` (the existing enum), `team`, `channel_id`,
  `channel_name`, `channel_reachable`.
- `mcp`: `server_url`.

### D10. MCP tools, for people only

In `lib/components/fabro-tool`: `fabro_project_list`, `fabro_project_get`
(with workflows and attention) and `fabro_project_run_create`. They need
matching methods in `fabro-client`.

`ToolSet::All` is shared by the human stdio server and by in-run agents. The
project tools must not reach in-run agents: add a tool set for the human
stdio server (`fabro mcp start` without `--run`) that is `All` plus the
project tools, and leave the per-run endpoint on the existing sets.

A coding agent passes either a project id or a repository slug it read from
the local Git remote. The tools resolve a slug with
`GET /projects?repository=owner/name`; path parameters always carry the id.

`fabro_run_search` gains a `project` argument, passed to the server as the
`project` query parameter.

### D11. Workflows in the pack

`lib/components/fabro-scaffold/packs/sdlc` gains:

- `brief`: inputs `request` (required) and `issue_number` (default empty).
  Investigates, then reports findings, assumptions and unknowns, ending in a
  gate: "Known enough to build?" (build / explore / drop).
- `explore`: same inputs. Writes an options brief, runs cheap spikes in its
  own sandbox, writes the comparison to `docs/decisions/<slug>.md` in the
  workspace, ending in a gate: pick / go again / drop.

Both set `run.pull_request.enabled = false` and declare no
`[run.integrations.github.permissions]`, so their agents get no write token.
The platform still pushes the run branch at checkpoints; that is where the
comparison file and spike code are kept. Nothing is merged. Both declare their
inputs with defaults in `[run.inputs]` where they have one.

## 4. API summary

All under `/api/v1`, specified first in
`docs/public/api-reference/fabro-api.yaml`, with demo-mode stubs. Path
parameters use `{id}` so the conformance test resolves them.

| method and path | guard |
|---|---|
| `GET /projects` (optional `repository`), `POST /projects` | user |
| `GET, PUT, DELETE /projects/{id}` (If-Match) | user |
| `GET /projects/{id}/workflows` | run management |
| `GET, POST /projects/{id}/runs` | run management |
| `GET /projects/{id}/attention`, `GET /attention` | run management |
| `GET /projects/{id}/integrations` | user |
| `POST /projects/{id}/integrations/slack/test` | user |
| `PUT /system/integrations/slack` | user |
| `GET /system/integrations/slack/manifest`, `.../slack/channels` | user |
| `GET /runs` (adds `project`) | unchanged |
| `POST /automations/{id}/runs` (adds optional body) | unchanged |

Follow the API type ownership rules in `CLAUDE.md`: the project model lives in
`fabro-project` and is reused in `fabro-api` through `with_replacement`, with
a round-trip test.

## 5. Phases

Each phase ends with the checks in section 6 passing and one commit.

| # | phase | contents |
|---|---|---|
| 1 | Project core | D1, D2. Web: nav item, list, overview with runs, a minimal create form (replaced in phase 9). |
| 2 | Catalog and launch | D3, D4, D11. Web: workflows panel, launch dialog. |
| 3 | Attention | D5. Web: attention panel on the overview, counts on the list. |
| 4 | GitHub triggers by webhook | D6 router, dedupe table, authorization, write-back, always-mounted route, manifest events, `AppInfo.events`. |
| 5 | GitHub polling | D6 poller, cursors, the `poll` strategy and its default. |
| 6 | Slack runtime configuration | D7 supervisor, cancellation, settings row, `PUT`, manifest, channels, per-project test, strategy doc update. |
| 7 | Slack commands and threads | D7 commands, `slack_threads`, project channel routing. |
| 8 | Status and project settings | D9, the settings page, shared integration components, usage guides, Settings → Integrations. |
| 9 | Onboarding wizard | D8 wizard, replacing the phase 1 create form. |
| 10 | MCP tools | D10. |
| 11 | Docs | `docs/public`: a Projects page, updates to the GitHub, Slack and MCP pages, a changelog entry. |

## 6. Verification

Per phase:

- `cargo build --workspace`
- `cargo nextest run -p <touched crates>`, and `-p fabro-server` whenever the
  OpenAPI spec changes
- `cargo +nightly-2026-04-14 fmt --check --all` and
  `cargo +nightly-2026-04-14 clippy --workspace --all-targets -- -D warnings`
- `cd lib/packages/fabro-api-client && bun run generate` after spec changes
- `cd apps/fabro-web && bun run typecheck && bun test`

Tests to write, following `docs/internal/testing-strategy.md`:

- Store: create, conflict on duplicate repository (any letter case), stale
  revision, delete cascades.
- Run linkage: a mixed-case `repository_name` matches; a non-GitHub provider
  with the same name does not.
- Catalog: inputs with and without defaults; `_shared` is skipped; a branch
  with no workflows reports `not_set_up`.
- Launch: inputs reach the run; unknown workflow and missing input are
  refused; with `branch` set, the workflow still comes from the default
  branch; the run is queued to start.
- Triggers: bad signature, missing secret, duplicate event, sender without
  write access, bot sender, untracked repository, workflow outside
  `trigger_workflows`, cap reached.
- Polling: an unchanged poll sends `If-None-Match`; a comment is delivered
  once across restarts; comments older than the project are skipped.
- Slack: command parsing, unbound channel, bot messages ignored,
  `allow_start` off, thread rows survive a service restart, no endpoint
  returns a token.
- MCP: project tools are absent from the per-run endpoint's tool list.
- Web: render tests for the list, overview, settings panels and wizard steps,
  in the style of `settings-integrations.test.tsx`.

## 7. Risks

- **Untrusted text.** Issue and comment text reaches agents. Mitigations: the
  `trigger_workflows` allowlist, sender authorization, the body is read in
  the sandbox rather than interpolated, `brief` and `explore` get no write
  token, the active-run cap.
- **Slack runtime restart** touches startup-only code. The startup path must
  keep working when the settings row was never written.
- **Polling cost and delay.** Conditional requests keep it inside the rate
  limit; a command can take up to a minute to be seen. The UI says so.
- **Catalog checkout cost.** Cached by head commit.

## 8. Implementation notes

- Read the strategy docs named in `CLAUDE.md` before touching their areas
  (logging, error handling, testing, server secrets, React effects).
- Where this plan names a function or file, confirm it in the code first. If
  the code contradicts the plan, follow the code, keep the decision's intent,
  and record the departure in a "Departures" section at the end of this file.
- Keep test helpers behind `test-support`, as `CLAUDE.md` requires.

## 9. External review (revision 1)

Reviewed by Gemini 4 Neon. Its code claims were checked before being adopted.

Adopted:

- **Run linkage.** Revision 1 added `runs.project_id`, set at creation and
  backfilled. The projector owns that table, so the column would be lost on
  rebuild, and `repository_name` keeps its letter case and has no host. D2 now
  matches at query time.
- **Catalog inputs.** `[run.inputs]` holds only defaults; required inputs
  exist only as template references. D3 reads both, and prefers
  `[workflow] description`.
- **Launch.** The materializer's intent has empty arguments, needs an
  environment, and leaves the run unstarted; its cache has no isolation. D4
  now covers each, and pins the workflow source to the default branch.
- **Trigger allowlist.** Any workflow could be started from an issue or from
  Slack, including ones that write. `trigger_workflows` now limits both.
- **Webhook route** was mounted only when the secret existed at startup and
  had no application state. It is now always mounted.
- **Two manifests**, and `hook_attributes.url` only for HTTPS.
- **Slack.** The service was not restartable, non-secret settings would not
  survive a restart, the manifest lacked interactivity and the read scopes,
  top-level mentions were dropped, and bot messages could loop. D7 covers
  each, and the secrets strategy document is updated.
- **MCP.** Project tools would have reached in-run agents through
  `ToolSet::All`. D10 limits them to the human server.
- **Relay cut; polling added.** The GitHub Actions relay put a secret in the
  repository and widened the webhook endpoint. Polling needs no public
  endpoint and no secret in GitHub.
- **"Open pull request" attention items cut**: the state is not stored and
  would need a GitHub call per item.
- **Phases 5 and 6 split**, the environment made required, the setup pull
  request state shown in the wizard, and the interactive switch and shared
  status components called out.

Not adopted:

- **Defaulting `allow_start` to off.** It stays on, because Slack can start
  only `trigger_workflows`, which hold no write token, and the UI states who
  can use it.

## Progress

- **Phase 1, project core.** New crate `fabro-project` (model, validation,
  `ProjectStore`), migration `2026121501_projects.sql` with the
  `lower(repository_name)` index, the `repository` filter on
  `RunSummaryListQuery`, `GET/POST /projects`, `GET/PUT/DELETE /projects/{id}`,
  `GET /projects/{id}/runs`, `GET /runs?project=`, demo stubs, and the
  `with_replacement` round-trip test. Web: "Projects" first in the
  navigation, the list, the overview (active runs and the run table), a
  minimal create form, and a project filter on the Runs board. Left for later
  phases: the cascade test (the child tables arrive in phases 4 to 7).
- **Phase 2, catalog and launch.** `GET /projects/{id}/workflows` reads the
  default branch through project setup's isolated checkout, lists
  `.fabro/workflows/*/workflow.toml` (skipping `_*`), and returns each
  workflow's description and inputs (`fabro-server/src/project_catalog.rs`),
  cached per project. `POST /projects/{id}/runs` checks the workflow and its
  required inputs, materializes through the automation materializer (input
  `label` replaces `automation_id`) on a new isolated `project-repos` clone
  cache, pins the workflow source to the catalog's default-branch commit, sets
  `args.inputs` and the `fabro.project` / `fabro.trigger` labels, creates the
  run and queues it to start. `POST /automations/{id}/runs` takes an optional
  `{ inputs }`. The sdlc pack gains `brief` and `explore`. Demo stubs for both
  endpoints. Web: a Workflows panel on the overview (refresh, a setup link
  when the branch is not set up), "New brief" / "New exploration" buttons, and
  a launch dialog with a field per input. Also fixed a phase 1 bug the
  integration tests found once run with `test-support`: `create` returned
  sub-millisecond timestamps that the store does not keep. Left for later:
  refreshing the catalog when a default-branch push is seen (phase 4 brings
  the webhook).
- **Phase 3, attention.** `GET /projects/{id}/attention` and
  `GET /attention` (with `?mine=true`) derive questions, approvals and recent
  failures from run summaries (`fabro-server/src/project_attention.rs`): the
  store is asked for blocked, pending and failed runs (non-archived, newest
  1,000), each run is matched to a project by GitHub repository, and D5's
  rules are applied. `mine` keeps runs whose creator is the calling user; a
  non-user caller gets an empty list. Demo stubs. Web: a "Needs a response"
  panel on the overview (Everyone / Mine, refreshed every 10 seconds) and a
  count per project card on the list, from one `GET /attention`.
- **Phase 4, GitHub triggers by webhook.** `fabro-server/src/server/github_triggers.rs`
  normalizes `issue_comment` (created), `issues` (labeled) and `push`, and
  routes triggers: project lookup by repository, dedupe in the new
  `github_trigger_events` table (migration `2026121502`, `TriggerEventStore`
  in `fabro-project`, pruned after 7 days), the comment/label switches, bot
  senders ignored, the sender's permission checked through GitHub (write,
  maintain or admin), the `trigger_workflows` allowlist, the catalog, the
  `max_active_triggered_runs` cap, and the D4 launch with `issue_number`,
  `issue_url`, `request` and `trigger_user`, labelled `fabro.trigger=github`.
  One comment is written back (the run link, or why nothing started).
  `/api/v1/webhooks/github` is always mounted and reads the secret from the
  vault per delivery (404 when absent); a trigger is handled in the
  background, a push to the default branch drops the cached catalog. New
  `fabro_github::issues` (permission, comment); `AppInfo.events`. Both App
  manifests subscribe to `issue_comment`, `issues`, `push` and set the hook
  URL only for HTTPS. Tests cover the plan's list (bad signature, missing
  secret, duplicate, sender without write access, bot, untracked repository,
  workflow outside the allowlist, cap) plus labels and the signed-delivery
  path, against a fake GitHub host; the cascade test is in `fabro-project`.
  Not verified against GitHub itself: that a manifest with events and no
  hook URL is accepted.
- **Phase 5, GitHub polling.** `WebhookStrategy` gains `poll` (types,
  OpenAPI, TS client; `serve.rs` starts no webhook setup for it), and
  `github_poller::delivery_mode` gives the effective mode: the configured
  strategy, or with none set, webhooks when the server's public origin is
  HTTPS and polling otherwise. New `github_poll_cursors` table (migration
  `2026121503`, `PollCursorStore` in `fabro-project`, deleted with the
  project). `fabro_github::issues` lists comments
  (`?sort=updated&direction=asc&since=`) and issue events with
  `If-None-Match`, reads `304` as "not modified", and `HttpResponse` now keeps
  the `ETag` header. `fabro-server/src/server/github_poller.rs` runs every 60
  seconds while the effective mode is `poll`: per project, comments when
  `comment_commands` is on and label events when `label_triggers` is on,
  from the stored cursor (the project's creation time at first), skipping
  anything created before the project, keys `comment:<id>` and
  `event:<id>`, into the same trigger router. Tests: the `If-None-Match`
  request and `304` against the mock HTTP client; the stored `ETag` sent on
  the next poll; a comment delivered once across two passes over a stored
  cursor; comments older than the project skipped; label events only with
  `label_triggers`; the delivery-mode default; `poll` resolves without
  `server.api.url`. Not verified against GitHub itself.
- **Phase 6, Slack runtime configuration.** `fabro-slack`: `run_with_status`
  takes a `CancellationToken`; `SlackClient` carries its API base (used for
  `apps.connections.open` too) and gains `auth_test` and `member_channels`
  (`users.conversations`, paged); new `manifest` module (the app manifest
  and Slack's create-app link). `fabro-server/src/server/slack_supervisor.rs`
  owns the running service: `apply` stops it and starts one from the given
  settings and the vault's tokens; the event observer and the Socket Mode
  connection share one cancellation token. New `integration_settings` table
  (migration `2026121504`) and store. Endpoints `PUT
  /system/integrations/slack` (tokens checked with `auth.test` and
  `apps.connections.open`, written to the vault under the existing names,
  never returned), `GET /system/integrations/slack/channels`, `GET
  /system/integrations/slack/manifest` and `POST
  /projects/{id}/integrations/slack/test` (`not_in_channel` reported as its
  own code), with demo stubs and the TS client. `GET /system/integrations`
  reads the saved settings. The secrets strategy's Rotation section names the
  Slack exception. Tests run against an httpmock Slack: tokens checked and
  stored, a refused token not stored, missing tokens and a bad channel id
  refused, Slack turned off, channels listed, the manifest, the test
  message's `not_in_channel` and success, no response carrying a token, and a
  cancelled connection stopping. Not verified against Slack itself.
- **Phase 7, Slack commands and threads.** `fabro-slack` gains `commands`
  (a top-level `app_mention` parsed into help, status, waiting, projects,
  brief, explore, `run <workflow>`; bot messages, edits and thread mentions
  are not commands), a `Command` dispatch action, and `SlackHandlers`
  (answers and commands) for the connection.
  `fabro-server/src/server/slack_commands.rs` answers in the thread under the
  mention: `projects` anywhere, the rest only in a channel bound to a
  project; launches need `allow_start` and a workflow in
  `trigger_workflows`, go through the D4 launch with input `request`, label
  `fabro.trigger=slack` and the `Principal::Slack` creator, and record the
  thread in the new `slack_threads` table (migration `2026121505`). Gate
  questions go to the run's thread, else its project's channel, else the
  default channel; freeform question threads are stored and loaded into the
  registry when a service starts, and removed when answered. Lifecycle
  notifications post into a Slack-started run's thread, or to the project
  channel for the events in the project's `notify`, once each (recorded as
  `notification.sent`). Tests: command parsing, bot and thread mentions
  ignored, an unbound channel, a launch and its thread row, `allow_start`
  off, a workflow outside the allowlist, a missing request, status and
  waiting, question threads surviving a service restart, and where a run's
  questions and notifications go.

- **Phase 8, status and project settings.** `GET /projects/{id}/integrations`
  (`server/project_integrations.rs`, demo stub in `demo/slack.rs`) reports
  GitHub access, missing permissions (from the installation's grant, via the
  new `fabro_github::repository_installation_permissions`), delivery mode,
  webhook URL, subscribed and missing events, the App settings and install
  links, and the last trigger delivery; Slack workspace status, team, and
  whether the bot is in the project's channel; and the MCP server URL. The
  poller uses the generated `GithubDeliveryMode`, and `GithubTriggerOutcome`
  is `fabro_project::TriggerOutcome` through `with_replacement`. Web: route
  `projects/:id/settings` with General, Workflows, GitHub, Slack, Coding
  agents (MCP) and Danger zone panels (`components/projects/*-panel.tsx`,
  each switch saving against the project revision); `Switch` in
  `components/ui.tsx` (the two form-local copies now use it);
  `components/integration-status.tsx` (moved from Settings → Integrations);
  `lib/integration-guides.ts`; `lib/project-settings.ts`; Settings →
  Integrations gains the Slack workspace form and a link to Projects. Tests:
  the status with missing permissions and events, an unreachable repository,
  Slack without a service, the route and a 404; the guides, request helpers
  and checks; the settings page's panels, saves and Slack states.

- **Phase 9, onboarding wizard.** `projects/new` and `projects/new/:step`
  (`routes/projects-new.tsx`) replace the single form with six steps:
  repository, workflows, GitHub, Slack, coding agents, done. State is a
  reducer in `lib/project-onboarding.ts`, kept in sessionStorage through
  `useSyncExternalStore` like `project-setup.ts`; a step that is not
  reachable redirects to the first one that is. Steps 3 to 5 are the
  settings panels acting on the created project; Slack and coding agents can
  be skipped, and the Slack step embeds the workspace form when no workspace
  is connected. The workflows panel moved to
  `components/projects/workflows-panel.tsx` for both pages. Tests: the
  reducer and step guards, stored-state parsing, and the route (redirects,
  project creation, skip rules, the Slack workspace form, the summary).

- **Phase 10, MCP tools.** `fabro-tool` gains `fabro_project_list`,
  `fabro_project_get` (the project, its catalog, and what needs a response)
  and `fabro_project_run_create` (`request` becomes the workflow's `request`
  input; the trigger is `mcp`), in `src/project.rs`. A project is named by id
  or by `owner/name`, resolved through `GET /projects?repository=`. A new
  `ToolSet::Human` is `All` plus the project tools and is what the human
  stdio server (`fabro mcp start` without `--run`) serves; `All` (in-run
  agents and the per-run endpoint) and `ReadOnly` exclude them.
  `fabro_run_search` takes `project`, sent as the `project` query parameter.
  `fabro-client` gains `list_projects`, `retrieve_project`,
  `list_project_workflows`, `list_project_attention`, `create_project_run`
  and `list_store_runs_by_project`; the backend trait has matching methods
  that default to "not available", implemented by `ClientBackend` and
  refused under a run scope. Tests: reference parsing and request building,
  the tool sets, resolution by repository with an unreadable catalog, an
  unregistered repository, and the stdio server's tool list.

- **Phase 11, docs.** New `core-concepts/projects.mdx` (what a project is,
  the onboarding wizard, the settings panels, the run labels, and starting
  workflows from the web, GitHub, Slack, a coding agent and the API). `integrations/github.mdx` gains the `poll` strategy and a
  "Project triggers" section (commands, labels, who may start a run, the
  single reply); `integrations/slack.mdx` gains setup from the web UI, the
  scopes and `app_mention` event the commands need, and a "Projects"
  section with the commands; `agents/mcp.mdx` lists the project tools and
  notes they are served only by `fabro mcp start` without `--run`.
  Changelog entry `changelog/2026-12-15.mdx`; `docs.json` adds the page and
  a December 2026 changelog group. The in-product GitHub guide was corrected
  to match the code (see Departures).

## Departures

- **Environment check.** `resolve_automation_environment` is now a wrapper
  over `resolve_git_environment(state, value, status, subject)`, so a project
  gets `project_environment_*` error codes while automations keep theirs.
- **Runs board project filter.** The list view passes `project` to
  `GET /runs`; the board view (which loads every run) filters on the runs'
  GitHub repository in the browser, as it already does for the repository
  filter.
- **Web test command.** The checks run `bun run test`, which is
  `bun test --isolate`. Plain `bun test` shares module mocks across files and
  fails 33 tests on the base branch before any change.
- **Known failing server test.** `server::tests::get_graph_returns_svg` fails
  on the base branch as well: its render subprocess re-runs the test binary
  instead of the CLI. It is not touched by this work.
- **Required inputs.** Petri reports an unbound input only as a diagnostic
  message (`unsupported.template.unbound_input`, "reads `{{ inputs.x }}`"),
  not as structured data. The catalog runs the same check
  (`manifest_validation::validate_collected_workflow` with no inputs) and
  reads the input names from those messages, so no second template scanner
  exists; a change to the message format would surface in
  `project_catalog`'s tests.
- **Catalog cache.** The branch head is only known after a fetch, so the
  cache serves a catalog for a minute without fetching, then fetches and
  reuses the analysis while the head commit is unchanged. `?refresh=true`
  skips both.
- **Launch isolation.** The launch uses a new isolated clone cache
  (`project-repos`, `GitIsolation::strict()`) through
  `AppState::materialize_project_run`, leaving the automation cache as it was.
  The workflow source is pinned to the commit the catalog was read at, not
  just the default branch name, so the checked inputs and the run's workflow
  are the same files.
- **Trigger label.** Web, API and MCP callers use the same endpoint with the
  same credentials, so the request carries an optional `trigger`
  (`web`, `api`, `mcp`; default `api`) that becomes the `fabro.trigger`
  label. GitHub and Slack set theirs in the server.
- **Integration tests need `test-support`.** `fabro-server`'s `tests/it`
  target only builds with `--features test-support`; phase 1's check ran the
  library tests only. From phase 2 the checks run
  `cargo nextest run --no-fail-fast -p ... --features fabro-server/test-support`.
  Besides `get_graph_returns_svg`, two more render tests
  (`render_graph_from_manifest_*`) fail with the same render-subprocess
  output, and four `scenario::petri` Docker tests fail because the test
  process cannot reach a Docker daemon on this machine. None involve
  projects.
- **Trigger router location.** The router is
  `fabro-server/src/server/github_triggers.rs`, not `src/github_triggers.rs`,
  so it can call the project launch and catalog functions, which are
  private to the server module.
- **Authorization comes first.** The sender's permission is checked before
  the allowlist, catalog and cap, not after the allowlist, so a person
  without write access never gets a reply of any kind (a reply to "workflow
  not allowed" would let anyone make the bot post).
- **Empty request.** `/fabro brief` with no text, and a `fabro:<workflow>`
  label, use the issue title as `request`, since `request` is required by
  `brief` and `explore`.
- **Event key and outcome.** Webhook keys are `delivery:<id>`, leaving room
  for polled keys. A claimed row starts as `received` and is updated to
  `started`, `ignored` or `refused`; the table's `outcome` check allows the
  four values. Comments that are not commands are recorded as `ignored`, so
  "last delivery" shows that deliveries arrive.
- **One poller task.** The plan says a poller task per project; one task
  polls every project in turn each minute, which needs no start and stop
  as projects come and go and reads the delivery mode afresh on each pass,
  so a settings change takes effect without a restart.
- **Polled events act as a webhook principal.** A polled trigger's actor is
  `Principal::Webhook` with the event key as its delivery id, rather than a
  new principal kind, since the run is started by the same GitHub event a
  webhook would carry.
- **Issue lookup for polled commands.** The comments list does not carry
  the issue's title or link, so the poller fetches the issue for a comment
  that is a `/fabro` command (and only then).
- **One page per poll.** Each poll reads up to 100 comments and 100 issue
  events. Comments resume from the newest update seen, so a burst of more
  than 100 is read over the following minutes; issue events cannot be
  filtered by time, so more than 100 issue events in one minute can drop
  labels.
- **The first Slack service.** The server still builds its first Slack
  service from `settings.toml` while building its state (the existing tests
  read it there); when the router starts, the supervisor reads the stored
  settings and, if there are any, replaces that service before it connects.
  Changes to `[server.integrations.slack]` in `settings.toml` still need a
  restart, as before.
- **Integration settings store location.** `IntegrationSettingsStore` lives
  in `fabro-server` (`src/integration_settings.rs`): it is server
  configuration, not part of the project model.
- **Slack save semantics.** A token left out of `PUT
  /system/integrations/slack` keeps the stored one; enabling Slack without
  both tokens (given or stored) is refused with `missing_credentials`; a
  default channel must be a channel id. The app-level token is checked by
  calling `apps.connections.open`, which issues a Socket Mode URL without
  opening the WebSocket.
- **Project test message.** `POST /projects/{id}/integrations/slack/test`
  answers `409 slack_not_configured` when the Slack service is not running
  and `422 no_project_channel` when the project has no channel.
- **The thread registry stays as a cache.** `fabro-slack` dispatch resolves
  thread replies synchronously, so the in-memory registry is kept; the
  `slack_threads` table is the record, and a new service loads the open
  question rows into its registry before connecting.
- **Questions in a run thread.** A question posted in a run's thread is
  answered by replying in that thread, so its row is keyed by the thread,
  not the question message. Two freeform questions open in one run thread
  at once share it, and replies go to the newer.
- **Project notifications.** Besides the run's own notification routes, a
  lifecycle event posts once into a Slack-started run's thread (route
  `slack.thread`), or to the project channel when the project's `notify`
  names it (route `project.slack`). A run's project is found by its
  `fabro.project` label, else by its GitHub repository.
- **Integration status never fails on GitHub or Slack.** A failed GitHub or
  Slack call in `GET /projects/{id}/integrations` is logged and reported as
  "not reachable" (`repository_access: false`, `channel_reachable: null`),
  so the panels still render. The response adds `configured`,
  `install_url` and `app_settings_url` to D9's fields, for the panels'
  links. With a token instead of an App, access means the token can read
  the repository, and permissions and events are not checked.
- **Funnel webhook URL.** In `funnel` mode `webhook_url` is null: the
  funnel's URL is only known to the running funnel manager.
- **App settings URL.** `AppOwner` now reads the owner's `type`, so
  `AppInfo::settings_url()` links an organization's or a user's App page.
- **Project breadcrumb.** `ProjectBreadcrumb` moved to
  `components/projects/breadcrumb.tsx`, shared by the overview and settings.
- **Slack workspace panel.** The Settings → Integrations form keeps tokens
  write-only (blank keeps the stored token). The project Slack panel links
  there when no workspace is connected; the wizard (phase 9) embeds the same
  form.
- **Wizard step 2 creates the project before showing the catalog.** The
  catalog endpoint needs a project, so step 2 first asks for the
  environment and creates the project, then shows the project's workflows
  (with the trigger switches, and the setup-wizard link and refresh when the
  branch is `not_set_up`). Leaving after step 2 still leaves a working
  project. A created project fixes the repository: the repository step is
  then unreachable, and "Add another" starts a new wizard.
- **Project tool results.** `fabro_project_get` still answers when the
  catalog cannot be read: `workflows` is null and `workflows_error` says
  why, so an agent can report it rather than fail the whole call.
- **`fabro_run_search` with a project and a parent.** The project's runs are
  listed, then the parent filter applies, rather than one replacing the
  other.
- **GitHub guide text.** Phase 8's in-product GitHub guide said people
  without write access get a reply and that Fabro replies again when a run
  finishes. The trigger router (authorization first, one reply per D6.8)
  does neither, so the guide and the docs say that such comments get no
  reply and that Fabro replies once, with the run link or the reason
  nothing started.
