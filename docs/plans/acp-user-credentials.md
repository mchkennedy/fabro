# Plan: Per-user ACP agent credentials, with fallback to the API agent

Spec: none. The requirements are in this plan.

Status: draft 4, written from `main` at `db504ecab`. Drafts 1 and 3 were
reviewed by Gemini 4 Neon (see Review). Draft 3 applied the owner's decisions
of 2026-12-22 (see Owner decisions). Built on `feat/acp-user-credentials`:
all steps done (phases 0 to 6, steps 0 to 18). Not pushed; the Petri
`[patch]` still points at the local fork branch (see Step 7).

## Problem

An ACP agent (Claude Code, Codex, Gemini CLI) signs in to a vendor account.
The terms of a personal subscription bind that account to one person. Fabro
today has exactly one set of ACP credentials per server, used for every run no
matter who started it:

- An agent definition's `env` is stored once, in plaintext, in
  `acp_agents.env_json`
  (`lib/foundation/fabro-db/migrations/2026121801_acp_agents.sql`). It has no
  owner.
- The documented alternative is a server secret mapped into the sandbox
  environment (`docs/public/agents/acp-sandbox-image.mdx:81` and `:173`:
  `CLAUDE_CODE_OAUTH_TOKEN = "{{ secrets.CLAUDE_CODE_OAUTH_TOKEN }}"`). The
  `secrets` table has no owner either.
- On a host run the agent keeps the server's `HOME`
  (`fabro-acp/src/transport.rs:44`, `ENV_ALLOWLIST`; the worker inherits it,
  `spawn_env.rs:9`), so it finds whatever account the server's
  operating-system user signed in to.
- The run records who created it (`RunSpec.provenance.subject`), but no
  credential lookup reads it. The worker snapshots the whole server vault
  (`fabro-cli/src/commands/run/runner.rs:177`).
- Nothing ever falls back from ACP to the API agent. Petri's `Session::open`
  says "ACP never reuses threads and runs no fallback"
  (`crates/attractor/steps/src/agent/backend.rs:252` in the fork).
- The agent's `env` is copied as literal text into the saved run
  (`fabro-config/src/resolve/run.rs:467`, `resolve_acp_agent_reference`, which
  also drops the agent's id) and into the admitted graph
  (`fabro-server/src/server/petri_runs.rs:281`, `acp_agent_catalog_toml`), so
  a token is written into run records.
- A fork or a retry reuses the source's admitted graph without admitting
  again (`fabro-workflow/src/operations/fork.rs:96`, `retry.rs:18`). Anything
  decided per user at admission is carried to another user.
- A start request does not record who asked. `queue_run`
  (`handler/lifecycle.rs:126`) receives the actor and writes a
  `StartRequested` record without it.
- Nothing has an owner or a role. There is no users table; a user is an
  `IdpIdentity { issuer, subject }` (`fabro-types/src/auth.rs:7`). Every
  route that changes an agent, an environment, an MCP server or a server
  secret takes any signed-in user (`RequiredUser` throughout
  `handler/{acp_agents,environments,mcp_servers,secrets}.rs`). An automation
  has no owner (`fabro-automation/src/model.rs:36`), and a scheduled run is
  created by `Principal::System` (`server/automation_scheduler.rs:289`).

## Owner decisions (2026-12-22)

1. **The dev token is a user.** A server signed in to with the dev token has
   one user, `dev`, who owns ACP credentials like any other user. There is no
   separate mode in which credentials are shared.
2. **Whoever resumes a run becomes its ACP user.**
3. **Scheduled, webhook and Slack runs run as a user when one is associated
   with them.** Automations get an owner. Without a user, or without that
   user's credentials, the run uses the API agent.
4. **An admin configures ACP agents; each user manages their own
   credentials.**

## Requirements

1. Each user stores their own credentials for each ACP agent. One user can
   never read another's, and cannot cause another's to be used by anything
   but the agent an admin configured. The dev-token user is a user.
2. An ACP stage, prompt or hook of a run starts the agent with the
   credentials of the user the run is acting for (the *acting user*, defined
   below), and with no other account's.
3. When the acting user has no credentials for the agent, or the run has no
   acting user, that stage runs on the API-key agent instead. The run records
   which stages did and why, and the run page shows it.
4. Requirements 2 and 3 hold however the agent was named (the server default,
   a project file, a stylesheet, a node, a child workflow) and however the
   run came to be (created, retried, forked, rewound, resumed).
5. A user who resumes a stopped run is its acting user from then on.
6. An automation has an owner, and its runs act for that owner. A run started
   by a GitHub event or from Slack acts for the Fabro user that the sender
   is, when Fabro can tell.
7. Only an admin may change what an ACP agent is or what surrounds it: the
   agents, the default agent for runs, environments, the MCP server catalog
   and server secrets.
8. Ask Fabro uses the credentials of the user who is asking. Run titles and
   pull request text use the run's acting user. Each falls back to the API
   model in the same way.
9. A user's credential is never written into a run record, an admitted graph,
   an event, a log line or an API response, and is masked in agent output.
10. A server with only dev-token sign-in keeps working after the upgrade with
    no action: what it had becomes the `dev` user's.
11. A credential shared by everyone can no longer reach an ACP agent through
    the agent's definition.
12. The run page says whose account an ACP stage used.

## Non-goals

- Falling back in the middle of a stage when a credential that exists is
  rejected by the vendor. That stage fails with a clear error.
- Credentials that are files which rotate (Codex `auth.json`, Gemini OAuth
  files). This plan covers credentials given as environment variables. See
  Risks.
- Feature flags and a users settings page.
  `docs/internal/user-flags-plan.md` owns those; section 1 builds only the
  part of it this plan cannot do without.
- Per-user API-key (LLM provider) credentials.
- Protecting a user's credential from the workflow they chose to run. A
  command stage shares the sandbox with the agent. See Risks.
- `fabro exec --backend acp` and `fabro doctor`, which run on the caller's own
  machine with the caller's own environment.

## Approach

The decision "may this agent start, and for whom" is made **when the agent is
about to be started**, by a check the worker supplies to Petri, and not when
the run is admitted. There are only three places where Petri starts an ACP
agent, and every route leads through them; and the acting user can change
between two starts of one run (decision 2), which an admission-time decision
could not follow.

### 1. Users and the admin

This is the smallest piece of `docs/internal/user-flags-plan.md` that the
plan needs, built so that plan extends it and does not replace it.

```sql
CREATE TABLE users (
    identity_issuer  TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    login            TEXT NOT NULL,
    is_admin         INTEGER NOT NULL DEFAULT 0,
    first_seen_at_ms INTEGER NOT NULL,
    PRIMARY KEY (identity_issuer, identity_subject)
);
```

A row is written the first time an identity signs in, on both sign-in paths:
the browser's (`web_auth.rs:754`, which keeps a cookie and writes nothing to
the database today) and the CLI's (`auth/cli_flow.rs:482`).

**Who is admin.** A user is an admin when any of these holds:

- They are signed in with the dev token. This is the user-flags plan's rule
  1. It is decided from the sign-in method, not from a row, so turning
   `dev-token` off removes it, and `dev` is not counted in the two rules
   below.
- Their login is in a new settings key, `[server.auth] admins = ["..."]`.
  The operator of the host decides this, as they decide `allowed_usernames`.
- Their `users` row has `is_admin = 1`.

**The first user.** When no GitHub user is an admin by either of the last
two, the first GitHub user to sign in gets `is_admin = 1` (rule 3), inside
one transaction so two sign-ins cannot both win. This covers a new server and
an upgraded one alike. `auth_sessions` cannot say who was first: it holds
only CLI sessions and is pruned (`auth_session_store.rs:328`). An operator who
does not want "whoever signs in next" sets `admins` before upgrading.

**More admins.** `GET /api/v1/users` (admin only) lists users.
`PUT /api/v1/users/admin` with `{ issuer, subject, admin }` grants and
revokes; the identity is in the body because an issuer is a URL.
`fabro user admin grant|revoke <login>` finds the identity in the list. The
last admin by row cannot be revoked unless `admins` names someone.

**The check** is one function, `permits(principal, Permission)`, with one
permission today: `ServerConfigure`. It is true for an admin and false for
every non-user principal. `/auth/me` gains `is_admin`; the web app hides what
the viewer may not do and the server refuses it with 403.

`fabro_release::permits` (`fabro-release/src/access.rs:65`) stays as it is.
Until the user-flags plan joins them, the first GitHub user is an admin here
and still lacks `releases.integration_branches` there; note that in
`user-flags-plan.md`.

**What it guards.** Dropping draft 2's re-confirmation rests on only a
trusted person being able to change what a credential is handed to. An
agent's command is one way; the environment it runs in, the MCP servers it
spawns and the secrets mapped into its sandbox are others. So
`ServerConfigure` guards the mutations of:

- agents and the default agent for runs (`handler/acp_agents.rs:72`, `:99`,
  `:116`, `:178`, `:211`);
- environments (`handler/environments.rs:166`-`208`): `env`, `PATH` and the
  image decide what the agent's process is;
- the MCP server catalog (`handler/mcp_servers.rs:55`-`104`): an ACP agent
  starts a stdio MCP server as a child with its own environment;
- server secrets (`handler/secrets.rs:28`, `:82`).

Reading them, and running detection, stay open to every user. What comes from
`settings.toml` is the operator's.

### 2. What an agent declares

`AcpAgentFields` (`fabro-types/src/acp_agent_store.rs:65`) gains:

- `credential_env: Vec<String>`: the names of the environment variables that
  carry the account credential, for example `["CLAUDE_CODE_OAUTH_TOKEN"]`.
  Each is a *slot* a user fills.
- `credentials: "per_user" | "none"` (default `per_user`). `none` declares
  that the agent needs no account (a local model behind ACP).

Rules, enforced by the API and by `settings.toml` reconciliation alike:

- A name in `credential_env` may not also appear in `env`.
- `env` may not contain a name from the known credential list (section 11),
  whatever `credentials` says. This closes `credentials = "none"` with a
  shared token in `env`.
- `[server.acp.agents.<id>]` in `settings.toml` gains the same two keys.

`AcpAgentView` gains the two fields and nothing about the caller: the catalog
is the same for every reader.

### 3. Where credentials are stored

A new table, in the same database and with the same at-rest handling as
`secrets`:

```sql
CREATE TABLE user_acp_credentials (
    identity_issuer  TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    acp_agent_id     TEXT NOT NULL REFERENCES acp_agents (id) ON DELETE CASCADE,
    env_name         TEXT NOT NULL,
    value            TEXT NOT NULL,
    updated_at_ms    INTEGER NOT NULL,
    PRIMARY KEY (identity_issuer, identity_subject, acp_agent_id, env_name)
);
```

A `UserAcpCredentialStore` in `fabro-acp-agent-store` reads and writes it. It
has no method that lists values across users. Removing a slot from an agent
does not delete stored values; they stop being used and their owner can
delete them.

One function, `availability(agent, identity, dev_token_only) -> Available {
values } | Unavailable { reason }`, is the only place the rule lives. An agent
is available to a user when:

- `credentials` is `none`; or
- it is `per_user`, `credential_env` is not empty and the user has a value
  for every slot; or
- **the host's own sign-in**: it is `per_user` with no slots, the user is
  `dev`, and `dev-token` is the server's only sign-in method. One person
  holds such a server and its operating-system account, so `~/.claude` there
  is theirs. This is what keeps a local install working with an agent that
  was never given a token (requirement 10).

`dev_token_only` is read in one place, from `server.auth.methods` in the
server's settings. The worker is a separate process that does not read them,
so the server passes the flag to it in the worker's launch spec.

Reasons: `no_acting_user`, `no_credentials`, `agent_has_no_slots`,
`inline_agent`.

### 4. The acting user

The acting user is not fixed when a run is created. It is **who asked for the
run's current start**, so that a resume changes it (decision 2).

**One resolver.** `resolve_acting_user(input) -> Option<ActingUser>`, with
`ActingUser { identity, login }`. Its input is not a bare `Principal`: most
of the non-user cases need a fact the principal does not carry, so each
caller says what it knows.

| Who asks | What the caller passes | Acting user |
|---|---|---|
| A signed-in user, GitHub or dev token | The user | That user |
| A child run from run tools (`Principal::Worker`) | The parent run | The parent's acting user at that moment |
| An automation's schedule (`automation_scheduler.rs:289`) | The automation | Its owner (section 5) |
| An automation's API trigger (`handler/automations.rs:94`, which admits users and workers) | The caller and the automation | The user who called; for a worker, the parent run's; otherwise the owner |
| A GitHub event (`server.rs:2766`, `github_poller.rs:326`) | The sender's numeric id and the project | The sender, when they are a Fabro user; else the project's run-as user (section 5); else none |
| Slack (`slack_commands.rs:139`) | The Slack team and user | The linked Fabro user (section 5); else none |
| A release cut on its date (`releases/schedule.rs:279`) | The release record | The user who planned it, when `created_by` is a user. A release planned by the cadence itself (`schedule.rs:514`) has none |
| An agent, the engine | Nothing | None |

**It is resolved twice and recorded once per start.**

- At create, `create_run_from_intent` resolves it and hands it to the run
  title task, which runs before the run is ever started
  (`handler/runs.rs:837`-`866`).
- At every start, `queue_run` takes the resolved value from its caller and
  writes it on the `StartRequested` record: `RunLifecycleRecord`
  (`fabro-store/src/platform_records.rs:331`) gains
  `acting_user: Option<ActingUserChange>`, where the change is `Set(Option<ActingUser>)`
  or `Unchanged`. `launch_project_run` (`handler/projects.rs:412`) and
  `queue_run_start` carry it through; the release cut passes it explicitly,
  because the cut is persisted only after its run is queued
  (`releases.rs:1749`).
- The projection's fold of `StartRequested`
  (`fabro-petri/src/projection/platform.rs:204`, empty today) applies a
  `Set` and ignores `Unchanged`. The worker reads `RunProjection.acting_user`
  when it starts.

Create, retry, fork, rewind and resume by a user all reach `queue_run` with
the caller (`handler/lineage.rs:183`, `:344`; `lifecycle.rs:59`).

**Starts that no one asked for keep what was there.** `relaunch`
(`petri_runs.rs:766`), used by restart recovery (`reconcile_on_startup`,
`:630`) and by recovery from a store failure (`resume_after_interruption`,
`:676`), writes its own `StartRequested` at `:803` without `queue_run`. It
writes `Unchanged`. A record with no field at all, from before the upgrade,
also means `Unchanged`.

**What does not change it.** Unpausing a paused run signals the live worker
and starts nothing (`lifecycle.rs:666`); the worker keeps the acting user it
began with. Approving a child run that was waiting keeps its parent's.

A worker takes the acting user, and that user's credentials, once when it
starts. A stage that already ran keeps the account it recorded. Stages that
start after a resume use the new user's credentials, or fall back.

Read `docs/internal/events-strategy.md` before changing the record.

### 5. Owners for runs that no one clicks

**Automations.** `automations` gains `owner_issuer`, `owner_subject` and
`owner_login`, all nullable. The owner is not part of the automation's
revisioned content, as `last_error` is not: changing it is not an edit to
the automation. `AutomationStore::replace` builds its answer from the
replacement alone (`store.rs:124`-`184`), so it must read the owner back
inside the same transaction.

- Creating an automation makes the creator its owner.
- `PUT /api/v1/automations/{id}/owner` makes the **caller** the owner ("Run
  as me"). `DELETE` clears it, for the owner or an admin. Nobody can make
  someone else the owner.
- **An edit by anyone but the owner clears the owner**
  (`handler/automations.rs:216`). Otherwise a second user could point the
  automation at a different repository or workflow and it would run on the
  first user's account. The form says so before saving, with "Run as me" to
  take it in the same step.
- The automation form shows "Runs as: `<login>`", and a warning when the
  default agent is ACP and there is no owner, or the owner has no
  credentials for it.
- Existing automations have no owner and run on the API agent until someone
  takes them. On a server with only dev-token sign-in, the upgrade makes
  `dev` the owner of each.

**GitHub events.** GitHub triggers belong to a project, not to an automation
(`server/github_triggers.rs:344`), and the event carries the sender's login
only: `TriggerEvent` (`github_triggers.rs:27`), `normalize_webhook` (`:106`)
and `fabro_github::issues::GitHubUser` (`issues.rs:117`) drop the numeric id.

- Add the id to those three, from the webhook payload and from the polled
  item. A GitHub sign-in's identity is the issuer `https://github.com` and
  that same id, so the sender is a Fabro user when `users` has the row. No
  linking step is needed.
- For a sender who is not a Fabro user (a bot, an outside contributor),
  `projects` gains a nullable run-as user with the same rules as an
  automation's owner: taken by a user for themselves, cleared by them or an
  admin, cleared when someone else edits the project's GitHub trigger
  settings. It starts empty; `created_by` (`fabro-project/src/model.rs:28`)
  is not used for it, because creating a project was never consent to this.

**Slack.** A Slack user is not a Fabro identity, so it needs a link:

```sql
CREATE TABLE user_slack_links (
    team_id          TEXT NOT NULL,
    slack_user_id    TEXT NOT NULL,
    identity_issuer  TEXT NOT NULL,
    identity_subject TEXT NOT NULL,
    linked_at_ms     INTEGER NOT NULL,
    PRIMARY KEY (team_id, slack_user_id)
);
```

Fabro's Slack app has no slash commands. Commands are top-level `@fabro`
mentions in a channel (`fabro-slack/src/commands.rs:47`), which everyone in
the channel reads, so a code typed there would be public. The link goes the
other way:

1. The user writes `@fabro link` in any channel Fabro is in.
2. Fabro answers with a message only that user can see
   (`chat.postEphemeral`, which the existing `chat:write` scope covers; no
   change to the app's manifest, no reinstall) holding a one-time link to the
   Fabro web app, good for ten minutes.
3. The user opens it, signed in to Fabro, sees "Link Slack user `<name>` to
   `<login>`?" and confirms.

`@fabro unlink` and the profile page remove the link. A run started from
Slack by a linked user acts for them. An unlinked user's run uses the API
agent, and the reply in the thread says how to link.

### 6. Credentials are references in the run, values only at start

`acp_agent_catalog_toml` (`petri_runs.rs:268`) writes each slot as a secret
reference in place of a value:

```toml
env.CLAUDE_CODE_OAUTH_TOKEN = { "$secret" = "acp-user:<agent>:CLAUDE_CODE_OAUTH_TOKEN" }
```

Petri already accepts this shape and resolves it only when the agent is
spawned (`acp/command.rs:14`, `EnvValue::Secret`). The catalog is the same for
every user, so the admitted graph is too, and a retry, fork or resume that
reuses it is correct: the reference resolves against whoever the run acts
for.

`resolve_acp_agent_reference` keeps the agent's id on `AcpAgentSettings` (a new
`catalog_id`) and copies no slot values; with slots out of `env`, what it
copies holds no credential.

**The worker resolves the references from one snapshot.** `VaultSecrets` is a
snapshot taken when the worker starts (`fabro-petri/src/secrets.rs:28`), and
this plan keeps that: one constructor,
`VaultSecrets::for_run(vault, acting_user_credentials)`, replaces
`VaultSecrets::from_vault` in the worker (`petri_worker.rs:187`) and in the
in-process path (`petri_runs.rs:569`, over the vault snapshot of `:473`). It
answers names of the form `acp-user:<agent>:<ENV>` from the acting user's
rows as they were at that moment, and its `masker()` covers those values,
which is where Petri's output masking comes from. The check of section 7
uses the same snapshot, so the two cannot disagree. A credential added or
removed while a worker runs takes effect at the run's next start.
(`fabro_redact::SecretRedactor` is a stateless unit struct and is not the
place.) Vault secret names are environment-style, so a name with colons
cannot collide with one.

### 7. The check at start, in Petri (fork change)

A capability the host may install, read the way `HookServiceHandle` is read
(`ctx.capability::<...>()`):

```rust
pub trait AcpAdmission: Send + Sync {
    fn admit(&self, request: &AcpStart<'_>) -> AcpDecision;
}
pub struct AcpStart<'a> { pub agent_id: Option<&'a str>, pub command: &'a AgentCommand, pub host: bool }
pub enum AcpDecision {
    Start { env: BTreeMap<String, String>, account: Option<String> },
    UseApi { reason: String },
}
```

With none installed, Petri behaves as it does today.

Petri changes:

1. **Consult it at the three places an agent starts**: the agent step
   (`agent/backend.rs:276`), the prompt step (`prompt.rs:839`), both through
   `spawn_acp`, and the hook executor (`hooks/executors.rs:922`).
2. **On `UseApi`, run the API path.** `Session::open` opens the native
   session; the prompt step takes its API turn path. An ACP stage already
   requires full permissions, which the API session accepts.
3. **Give an ACP stage an API route to fall back to.** Lowering withholds
   `model`, `provider` and `reasoning_effort` from an ACP node
   (`lower/nodes.rs:350`-`395`, the `!acp_backend` guards), because the node's
   own values are the agent's ids. An ACP node additionally gets a
   `fallback_route`: the launch's model override, else `[run.model]`, with the
   settings' fallbacks, which is what an API node naming no model receives.
4. **Carry the catalog id** onto the lowered agent config
   (`fabro/frontend/src/acp_agents.rs`, `catalog_entry`), so the check knows
   which agent it is asked about. An agent written inline has none.
5. **Hooks get real secrets.** The hook executor builds `MapSecrets::empty()`
   (`executors.rs:913`), so a slot reference could never resolve there. Pass
   the run's `SecretProvider` into the hook service. A refused ACP hook runs
   as the API hook of the same kind with the fallback route; if step 0 finds
   a hook kind with no API form, it ends `FailedOpen` with the reason.
6. **Apply `Start.env` last**, after the agent's own environment is
   resolved, so an agent's `env.HOME` cannot undo the override below.
7. **Say so.** `account` is put on the ACP start event the stage already
   emits, and a refusal emits `agent.backend.fallback { node, agent, reason,
   model }`, once per stage attempt. The projection is a pure fold with no
   access to the agent catalog or reliable ordering against the platform
   log (`fabro-petri/src/projection/mod.rs:4`, `:21`), so everything it shows
   must be in the event.

Fabro's worker always installs the check, built from the worker's snapshot:

- `agent_id` is `None` (an agent written inline in a workflow, or
  `PETRI_ACP_COMMAND`): it has no slots and can only be using the host's own
  sign-in, so it gets the answer section 3 gives a slotless agent: `Start`
  for `dev` on a dev-token-only server, otherwise `UseApi` with
  `inline_agent`.
- Otherwise the answer is `availability(...)` for the run's acting user.
- `account` is the acting user's login for a `per_user` agent and `None` for
  a `none` agent, which claims no account.
- On `Start` for a host run (`host: true`), `env` sets `HOME` to an empty
  per-run directory, so the server account's own `~/.claude`, `~/.codex` or
  `~/.gemini` cannot be picked up. The one exception is the host's-own-sign-in
  case of section 3. Sandbox runs get no `HOME` override.

### 8. The other ACP callers

One Fabro function, `acp_launch(agent_ref, identity) -> Launch::Acp {
command, sensitive } | Launch::Api { reason }`, built on `availability`, is
used by every caller outside Petri:

- **Ask Fabro** (`server/handler/sessions/acp.rs:140`, `:395`, `:453`). The
  session record gains its owner's identity, taken from the `RequiredUser`
  that `sessions.rs:151` and `:393` discard today. The live
  `AcpSessionRuntime` is reused across turns
  (`session_runtime.rs:91`-`125`), so a turn from anyone but the owner on an
  ACP session is refused with 403 and a message to start their own
  conversation. A user to whom the agent is unavailable gets an API session.
  The values go to `SessionConfig::sensitive` (`session.rs:947`).
- **Run title** (`run_title_generation.rs:48`): the acting user resolved at
  create (section 4), else the existing API path.
- **Pull request text** in the server (`handler/pull_requests.rs:331`,
  `server/pull_request_supervisor.rs:249`) and in the worker
  (`fabro-cli/src/commands/run/publish.rs:239`, which calls
  `AcpCommand::for_run(&self.agent)` today): the run's acting user, else the
  API path.
- **Host one-shots** run with the empty `HOME`, with the same exception.
  `HostEnvironment::Allowlist` gains a variant for it.
- **Detection** (`acp_agent_detect.rs:107`): the requesting user's
  credentials; without them it reports that detection needs a credential.

### 9. Recording and showing it

- `fabro-petri`'s projection folds the start event's `account` onto
  `StageModelUsage.credential_login`, and `agent.backend.fallback` onto
  `StageProjection.backend_fallback { agent, reason }`. No new platform record
  kind.
- The run shows its current acting user ("Running as `<login>`"), so a
  resume by someone else is visible. That is `acting_user` on
  `RunProjection`, on the summary type `fabro_types::Run`
  (`fabro-types/src/run_summary.rs:48`, built in
  `fabro-store/src/run_summary.rs:14`) and on the API's `Run`, with the
  `fabro-api` round-trip tests for the replaced types (`build.rs:376`,
  `:628`).
- Web, run page: a notice counted from the stages, "3 stages ran on the API
  agent (claude-sonnet): `<login>` has no credentials for Claude Code",
  linking to the profile page when the viewer is that user. The stage
  popover names the account an ACP stage ran as, or the fallback reason.
- Before the run: the launch form reads `GET /user/acp-credentials` and
  `GET /settings/run-agent` and warns when the default agent is unavailable
  to the viewer. The resume button does the same for the person about to
  resume. `fabro run` and `fabro resume` print the same line. `/preflight` is
  not changed.

### 10. API, UI and CLI

`fabro-api.yaml`, under the caller's own identity:

- `GET /api/v1/user/acp-credentials`: every agent with
  `{ agent_id, display_name, credentials, slots: [{ name, set, updated_at }], status }`,
  where `status` is `available` or a reason from section 3. Never a value.
- `PUT /api/v1/user/acp-credentials/{agent_id}` with `{ values: { NAME: "..." } }`.
  422 for a name that is not a slot.
- `DELETE /api/v1/user/acp-credentials/{agent_id}`.
- `GET /api/v1/user/slack-link`, `POST .../confirm` with the one-time token,
  `DELETE`.
- The automation owner and project run-as routes of section 5.

Admin only: the users routes of section 1, and
`DELETE /api/v1/users/acp-credentials` with `{ issuer, subject }`, which
deletes a user's stored credentials without reading them, for someone who has
left.

Web:

- **Profile → ACP credentials** (new route beside
  `routes/profile-sessions.tsx`): one card per agent with its slots, the
  status, a form to set values, and "Disconnect". A Slack card shows the
  link and how to make one.
- **Settings**: for an admin, the agent form (`components/acp-agent-form.tsx`)
  gets a "Credentials" section to name the slots. For everyone else the
  agents, environments, MCP servers and secrets pages are read-only with a
  line saying an admin manages them. Each agent row shows "Your credentials:
  connected / missing".
- **Automations and projects**: the owner lines and buttons of section 5.

CLI: `fabro acp credentials set <agent> <NAME>` reads the value from stdin;
`list` and `remove` beside it. `fabro user admin grant|revoke`.

### 11. Existing installations

The known credential names live in one list in `fabro-static`:
`CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`,
`OPENAI_API_KEY`, `CODEX_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`,
`ANTIGRAVITY_OAUTH_TOKEN`. (`apps/fabro-web/app/lib/credential-heuristics.ts`
is a pattern-and-entropy guess for form fields, not a list to share.)

At every start a check that depends only on current state runs; running it
twice changes nothing. Follow `docs/internal/migrations-strategy.md`. It
ships in the same change that starts refusing those names in `env` (phase 2),
not later, or an upgraded server would refuse its own agents.

- For each agent, an `env` key in the known list is moved to
  `credential_env`.
  - **Only dev-token sign-in**: its value becomes the `dev` user's credential
    for that slot. The server keeps working with no action.
  - **GitHub sign-in present**: the value is deleted and given to no one,
    because nothing says whose account it was. The server logs one warning
    per agent, and Settings → ACP agents shows a banner until the viewer has
    connected.
- `settings_reconcile` applies the same rule to agents defined in
  `settings.toml`: the value in the file is used once to seed `dev` on a
  dev-token-only server and otherwise ignored, with a startup warning naming
  the key, because the file is not Fabro's to rewrite.
- Automations get `dev` as owner on a dev-token-only server (with phase 4).
- A diagnostic (`fabro doctor`, Settings → ACP agents) warns, on a server
  with GitHub sign-in, when a server secret or an environment's `env` has one
  of those names, when the server account's home holds `~/.claude`,
  `~/.codex` or `~/.gemini`, or when `dev-token` is also enabled: each is an
  account more than one person can reach. Fabro does not delete a secret; it
  may be a real API key that tests in the sandbox need.

## Alternatives rejected

- **Decide at admission, through Petri's lowering** (draft 1). Fork and retry
  do not admit again; graph and node attributes, stylesheets and child
  workflows each name agents on their own path; hooks have a separate path;
  and it cannot follow a resume by another user.
- **Fix the acting user when the run is created** (draft 2). Decision 2 says
  a resume changes it.
- **Leave a dev-token server as it was, with shared credentials** (draft 2).
  Decision 1. The one thing kept from it is the host's own sign-in for `dev`.
- **Make each user confirm an agent again when its command changes** (draft
  2's launch fingerprint). It stood in for an admin. With one (decision 4),
  only a trusted person can change what a credential is handed to, provided
  the admin check covers every way of doing that (section 1).
- **Guard only the agent routes** (draft 3). An environment's `env` or image,
  a stdio MCP server and a mapped secret each decide what runs beside a
  user's token.
- **Take the first admin from the oldest session** (draft 3). Browser
  sign-ins leave no row, and the table is pruned.
- **Let `queue_run` work the acting user out from the principal** (draft 3).
  A webhook principal holds a delivery id, a release cut is not yet stored
  when its run is queued, and recovery does not call `queue_run` at all.
- **A Slack command that takes a code** (draft 3). There are no slash
  commands, and a mention is read by the whole channel.
- **Re-read credentials from the database at each stage.** The check and the
  secret provider would have to agree on a moving value, and the vault is
  already a snapshot per worker.
- **Wait for the user-flags plan** to supply the admin. It is an outline with
  open questions; this plan needs a table, a boolean and one check.
- **Let an admin assign an automation's owner.** It would spend another
  person's account without their say.
- **Match Slack users to Fabro users by email.** The two addresses often
  differ, and a wrong match runs work on the wrong account.
- **Refuse a fork, retry or resume by a user without credentials.** The new
  start falls back stage by stage like any other.
- **Add an owner column to `secrets` and reuse `{{ secrets.NAME }}`.** Every
  reader of the vault would have to learn scoping.
- **Fall back when the vendor rejects the credential.** It needs a second
  session on another backend in the middle of a stage.

## Assumptions

Each is a choice the owner should confirm. The four decisions above are not
repeated here.

1. **Admin covers more than agents**: environments, the MCP server catalog
   and server secrets too. Other signed-in users can read them and can no
   longer change them. Without this, decision 4 does not protect a user's
   credential.
2. With no admin named in `settings.toml` and none in the table, the first
   GitHub user to sign in becomes admin, on an upgraded server as on a new
   one. The dev-token user is always an admin while `dev-token` is enabled.
3. On a dev-token-only server, an agent with no slots, or one written inline
   in a workflow, may use the host's own sign-in as the `dev` user's.
   Everywhere else such an agent falls back to the API.
4. On a server with GitHub sign-in, shared credential values in agent
   definitions are deleted at upgrade, not handed to an admin or to `dev`.
5. An automation's owner is its creator, changes only by someone taking it,
   and is cleared when someone else edits the automation.
6. A GitHub event acts for its sender when the sender is a Fabro user; else
   for the project's run-as user, which starts empty and is taken like an
   automation's owner.
7. A release that the cadence planned by itself has no acting user and its
   cut uses the API agent.
8. Slack is linked by `@fabro link` and a private one-time link, with no
   change to the Slack app.
9. An ACP Ask Fabro conversation belongs to the user who opened it; others
   start their own.
10. Unpausing a run does not change its acting user; resuming a stopped one
    does. After a resume, finished stages keep the account they recorded.
11. `ANTHROPIC_API_KEY` and similar keys given to an ACP agent are personal
    too. An agent meant to use a shared organisation key declares
    `credentials = "none"` and takes the key from the sandbox environment.
12. The API model a refused stage runs on is the launch's model, else the
    server's default for runs (`docs/plans/default-model-setting.md`).

## Changes

| File | Change |
|---|---|
| `lib/foundation/fabro-db/migrations/<date>_users.sql`, `_user_acp_credentials.sql`, `_automation_owners.sql`, `_project_run_as.sql`, `_user_slack_links.sql` | The schema changes; `credential_env_json` and `credentials` on `acp_agents` |
| `lib/apps/fabro-server/src/auth/` (new `users.rs`, `permissions.rs`), `web_auth.rs`, `auth/cli_flow.rs` | `users` store written on both sign-in paths, the first-user rule, `permits`, `is_admin` on `/auth/me` |
| `lib/foundation/fabro-types/src/settings/server.rs`, `lib/foundation/fabro-config/src/layers/server.rs` | `[server.auth] admins`; the two keys on `[server.acp.agents.<id>]` |
| `lib/foundation/fabro-types/src/acp_agent_store.rs` | The two agent fields |
| `lib/components/fabro-store/src/platform_records.rs`, `run_summary.rs`; `lib/foundation/fabro-types/src/run_projection.rs`, `run_summary.rs` | `acting_user` on the start request, the projection and the run summary; `backend_fallback`, `credential_login` |
| `lib/foundation/fabro-types/src/settings/run.rs`, `fabro-config/src/resolve/run.rs` | `AcpAgentSettings.catalog_id`; no slot values |
| `lib/foundation/fabro-static/src/` | The known credential names |
| `lib/components/fabro-acp-agent-store/src/` | `UserAcpCredentialStore`, `availability`, `acp_launch`, validation |
| `lib/components/fabro-automation/src/{model,store}.rs`, `lib/components/fabro-project/src/{model,store}.rs` | Owner and run-as columns, outside the revision; take and clear; `replace` returns the owner |
| `lib/components/fabro-github/src/issues.rs` | The numeric id on `GitHubUser` |
| `lib/components/fabro-slack/src/{commands,payload}.rs`, a client call for `chat.postEphemeral` | `link` and `unlink` |
| `lib/apps/fabro-server/src/settings_reconcile.rs`, startup | Reconcile the keys; the check of section 11 |
| `lib/apps/fabro-server/src/server/petri_runs.rs` | Slots as secret references; `VaultSecrets::for_run` in the in-process path; `relaunch` writes `Unchanged` |
| `lib/apps/fabro-server/src/server/handler/{lifecycle,lineage,runs,projects}.rs`, new `acting_user.rs` | The resolver; the acting user through create, `launch_project_run`, `queue_run_start` and `queue_run` |
| `lib/apps/fabro-server/src/server.rs` (the webhook path), `server/automation_scheduler.rs`, `github_triggers.rs`, `github_poller.rs`, `slack_commands.rs`, `releases.rs`, `releases/schedule.rs` | Each caller passes what it knows; the sender's id; the Slack link commands |
| `lib/apps/fabro-server/src/server/handler/{acp_agents,environments,mcp_servers,secrets,automations}.rs`, new `user_acp_credentials.rs`, `users.rs`, `handler/mod.rs` | `ServerConfigure` on mutations; owner clearing on edit; new routes |
| `lib/apps/fabro-server/src/server/handler/sessions.rs`, `sessions/acp.rs`, `session_runtime.rs` | Session owner; 403 for others; `sensitive` |
| `lib/apps/fabro-server/src/run_title_generation.rs`, `handler/pull_requests.rs`, `server/pull_request_supervisor.rs` | `acp_launch` for the acting user |
| `lib/apps/fabro-server/src/acp_agent_detect.rs`, `diagnostics.rs` | Requesting user's credentials; shared-credential warnings |
| `lib/components/fabro-acp/src/transport.rs` | Allowlist variant with an empty `HOME` |
| The worker's launch spec; `lib/apps/fabro-cli/src/commands/run/petri_worker.rs`, `runner.rs`, `publish.rs` | `dev_token_only`; `VaultSecrets::for_run`; install the check; pull request text |
| `lib/components/fabro-petri/src/secrets.rs`, new `acp_admission.rs`, `projection/{platform,progress}.rs` | Provider and masker; the check; fold the start request, the account and the fallback event |
| `docs/public/api-reference/fabro-api.yaml`, `lib/foundation/fabro-api` (`build.rs` and its tests), `lib/packages/fabro-api-client` | Paths, schemas, regenerate |
| `apps/fabro-web/app/routes/profile-acp-credentials.tsx` (new), `routes/profile.tsx`, `router.tsx`, a Slack link confirmation route | Profile page, Slack link |
| `apps/fabro-web/app/components/{acp-agent-form,automation-form}.tsx`, the agents, environments, MCP servers and secrets settings routes, the project settings, the launch form | Slots; admin-only editing; status; owners; warnings |
| `apps/fabro-web/app/routes/run-detail/`, `components/stage-popover.tsx` | "Running as"; fallback notice; account name |
| `lib/apps/fabro-cli/src/commands/` | `fabro acp credentials`; `fabro user admin`; the run and resume notice |
| Petri fork: `crates/attractor/steps/src/agent/backend.rs`, `prompt.rs`, `hooks/executors.rs`, `acp/`; `crates/attractor/frontend/src/lower/nodes.rs`; `crates/fabro/frontend/src/acp_agents.rs` | `AcpAdmission`, the three call sites, the fallback route, the catalog id, hook secrets, the account and the fallback event |
| `docs/public/agents/acp.mdx`, `acp-sandbox-image.mdx`, `core-concepts/agents.mdx`, `administration/security.mdx`, the automations, projects and Slack pages; `docs/internal/server-secrets-strategy.md`, `user-flags-plan.md` | Per-user credentials; admin; owners; what this plan built of the user-flags plan |

## Steps

Each phase ends in something that can be merged and checked.

**Phase 0: read before building**

0. In the Petri fork, confirm for each of the three start sites what the API
   path needs that an ACP-lowered node lacks, and which hook kinds have an API
   form. In Fabro, list every writer of a `StartRequested` record and every
   caller of `queue_run`, and confirm the table in section 4 against them.
   Correct sections 4 and 7 before writing code.

**Phase 1: users and the admin**

1. `users` written on both sign-in paths, `[server.auth] admins`, the
   first-user rule, `permits`, `is_admin`, the users routes and CLI.
2. `ServerConfigure` on agents, the default agent, environments, MCP servers
   and secrets; the read-only settings pages.

**Phase 2: store and API (runs unchanged)**

3. The two agent fields, the known-names list, and in the same change the
   startup check that moves existing `env` credentials to slots and seeds
   `dev`; then validation and reconcile.
4. `UserAcpCredentialStore`, `availability`, the `/user/acp-credentials`
   routes, the admin's delete.
5. Profile page, agent form section, CLI command.

**Phase 3: runs**

6. The resolver; the acting user at create and on the start request, for
   user actors and child runs; `relaunch` writes `Unchanged`; the fold; the
   run summary and "Running as".
7. Petri fork: `AcpAdmission`, the call sites, the fallback route, the
   catalog id, hook secrets, the account and the fallback event. Bump the
   fork.
8. Slots as secret references; `catalog_id`; `dev_token_only` in the launch
   spec; `VaultSecrets::for_run` in the worker and the in-process path.
9. The worker's check; the `HOME` override for host runs.
10. Fold the account and the fallback event; the run page notice; the
    launch, resume and CLI notices.

Steps 7 to 9 land in one Fabro pull request with the `Cargo.lock` bump. Before
it, a slot reference would fail a stage with an unresolved secret.

**Phase 4: runs that no one clicks**

11. Automation owners, clearing on edit, the take and clear routes, the
    form; `dev` as owner on a dev-token-only server.
12. GitHub sender ids; the project's run-as user; release cuts.
13. Slack links: `@fabro link`, the private reply, the confirmation page.

**Phase 5: the other callers**

14. `acp_launch`; Ask Fabro ownership.
15. Run title and pull request text, in the server and in the worker.
16. Detection; the empty-`HOME` allowlist for host one-shots.

**Phase 6: diagnostics and docs**

17. The banner and the diagnostics.
18. Docs and changelog.

## Tests

`default_test_server_settings()` signs in with the dev token only
(`fabro-server/src/test_support.rs:84`), while `test_auth_mode()` is
`[DevToken, Github]` (`:790`). `dev_token_only` must come from the settings,
not the auth mode, or the existing dev-token ACP tests would stop finding
their agent. Most criteria need server tests that configure `github` sign-in
with two or three identities.

| Acceptance criterion | Test |
|---|---|
| 1: a user's credentials are their own | Server `tests/it/api`: user A sets, user B's `GET` shows `set: false`; no response body contains the value. Store unit test: no cross-identity read. The `dev` user stores and reads its own. An admin's delete removes A's rows and returns no value |
| 2: an ACP stage uses the acting user's credential | `fabro-petri/tests/acp.rs` with the scripted agent echoing a slot variable: a run by A sees A's value, a run by B sees B's. Same for a prompt node and an ACP hook |
| 3: fallback | Server scenario, default agent ACP, user with no credentials: the stage runs on the API twin with the run's default model and its projection carries `backend_fallback` with `no_credentials`. Same for an automation with no owner (`no_acting_user`) and an inline agent (`inline_agent`) |
| 4: every way of naming an agent | Petri fork tests: a node attribute, a stylesheet rule, a graph default and a child workflow each reach the check and fall back. Lowering test: an ACP node carries the fallback route from `[run.model]` and not the node's agent model. An agent with `env.HOME` still gets the empty `HOME` |
| 4: fork, retry, rewind | A's run forked by B (who has credentials) runs as B; forked by C (who has none) falls back; the same for retry and rewind. No value of A's is resolved in either |
| 5: resume | A's run, stopped after stage 1, resumed by B: stage 1 records A's login, stage 2 runs with B's value and records B's; resumed by C, stage 2 falls back. "Running as" is the resumer. A server restart and a store-failure recovery both keep A. Unpausing by B keeps A. A credential A adds while the worker runs is used at the next start, not before |
| 6: automations | A scheduled run acts for the automation's owner; with no owner it falls back. `PUT .../owner` makes the caller the owner and cannot name anyone else. An edit by the owner keeps the owner; an edit by B clears it. `replace` returns the owner. The owner does not change the revision. An API trigger called by a user acts for the caller, by a worker for its parent run |
| 6: GitHub | A webhook and a polled item whose sender id matches a Fabro user act for them; an unknown sender gets the project's run-as user, or none. A release cut on its date acts for the user who planned it, and a cadence-planned one falls back |
| 6: Slack | `@fabro link` answers only the sender with a link; confirming it while signed in links; a used or expired link does not; a linked user's run acts for the Fabro user; an unlinked user's reply says how to link; `unlink` removes it |
| 7: admin | A non-admin gets 403 on the mutations of agents, the default agent, environments, MCP servers and secrets, and can still read them; an admin succeeds. With no admin, the first GitHub sign-in becomes one and a simultaneous second does not, through the browser path and the CLI path. A login in `admins` is an admin without a row. The dev-token user is an admin and is not the "first user". The last admin cannot be revoked |
| 8: Ask Fabro, title, PR text | With credentials the ACP path gets the user's env; without, the API path. A run's title uses its creator's credentials though the run has not started. A second user's turn on an ACP session gets 403. Worker `publish.rs` test for both paths |
| 9: nothing written down | After a run by A: the stored `RunSpec`, the admitted graph, every record and event payload and the captured logs do not contain A's value (search for a marker). An agent that prints its token has it masked in stage output |
| 10: a dev-token server | Upgrade test: an agent with `CLAUDE_CODE_OAUTH_TOKEN` in `env` becomes a slot whose value is `dev`'s, the same key in `settings.toml` seeds `dev` once, each automation's owner is `dev`, and an ACP run passes with no action. An agent with no token still starts on a host run with the real `HOME`. The check is a no-op the second time. The existing dev-token ACP tests pass unmodified |
| 11: shared credentials closed | A known credential name in `env` is refused at save. With GitHub sign-in the upgrade deletes the value and assigns it to no one; the same key in `settings.toml` is ignored with a warning; a slotless agent falls back; a host run's `HOME` is the empty directory. The diagnostics fire for a mapped secret, a home sign-in and an enabled dev token |
| 12: audit | The stage projection names the acting user's login for a `per_user` agent and none for a `none` agent, from the event alone; the web stage popover, "Running as" and the launch and resume notices render |

## Risks

- **Rotating file credentials.** Codex's ChatGPT sign-in and Gemini's OAuth
  sign-in are files with refresh tokens that rotate. A copy written into a
  sandbox goes stale in the store as soon as the agent refreshes it, and two
  runs at once would invalidate each other. This plan supports only
  environment-variable credentials (Claude Code's long-lived
  `CLAUDE_CODE_OAUTH_TOKEN`, and API keys). Say so on the profile page and in
  the docs. File credentials need their own design.
- **The API path of an ACP-lowered stage is unproven.** Section 7 rests on a
  reading of three call sites, not on a prototype. Step 0 exists for this.
- **Admin-only settings change how a team works.** Today anyone can add an
  environment or a secret. After phase 1 only an admin can. It is the price
  of decision 4 being real, and it lands before any credential work, so say
  it loudly in the changelog.
- **A user's credential is exposed to what that user runs.** The token is in
  the agent's process, and a command stage in the same sandbox runs as the
  same operating-system user. Running a workflow is trusting it. The admin
  check stops other people changing what runs; it does not sandbox a
  workflow from its own author's account.
- **A dev token on a server that also has GitHub sign-in** is one user, and
  an admin, that several people may hold. The diagnostic says so; turning
  `dev-token` off is the fix.
- **This plan builds part of another plan.** The `users` table and the admin
  must be what the user-flags plan would have chosen. Update that outline in
  the same pull request as phase 1.
- **An owner who leaves.** An automation keeps running on a departed user's
  credentials until an admin deletes them or someone takes the automation;
  it then falls back.
- **A shared token still in a sandbox environment.** Covered by the
  diagnostic, not by enforcement.
- **Two repositories.** The Petri fork change must be pinned in the same
  Fabro pull request that first writes slot references.
- **The fallback model** may be weaker, or cost money the user did not
  expect. The notices before a run and before a resume name it.
- **Credentials at rest** are stored as `secrets` are, in the server's SQLite
  file. A database reader can read every user's token. This is the existing
  posture for server secrets; note it in
  `docs/internal/server-secrets-strategy.md`.
- **The worker reads the database directly.** It must load only the acting
  user's rows. Cover with a test that the provider cannot resolve another
  identity's name.
- **Runs created before the upgrade** have no acting user on their start
  request. Use `provenance.subject` when it is a user, except for a fork: a
  fork made before the upgrade carries its source's creator
  (`handler/lineage.rs:304`), so it has none until someone resumes it.

## Review

Draft 1 was reviewed by Gemini 4 Neon on 2026-12-22. Its claims were checked
against the code before being taken. Taken:

- Fork and rewind kept the source run's identity, and fork and retry reuse
  the admitted graph. This, with the next three points, is why the decision
  moved from admission to the moment an agent starts.
- Node and graph attributes, stylesheets, child workflows and two lints were
  not covered by the lowering change in draft 1.
- ACP hooks resolve secrets against an empty provider.
- The worker's own pull request path starts an ACP agent and was missing.
- `resolve_acp_agent_reference` drops the agent's id.
- Ask Fabro reuses one live agent process per run across users.
- Any user could redirect or wipe another's credentials by editing an agent.
- Output masking comes from the secret provider, not `SecretRedactor`; one
  constructor serves the worker and the in-process path.
- The migration must depend on state and run at every start; the credential
  names need one home; `settings.toml` agents need the same rule.
- Empty `HOME` for host-run stages, `PETRI_ACP_COMMAND`, the notice without a
  `/preflight` change, `available_to_me` kept off the agent view.

Not taken from it: admitting again on retry, refusing a fork by a user
without credentials, and a new platform record for the fallback.

Draft 3 (the admin, the acting user, the owners) was reviewed by Gemini 4
Neon on 2026-12-22, and its claims checked against the code. Taken:

- Guarding only the agent routes left environments, MCP servers, secrets and
  another user's automation as ways to reach a credential.
- A webhook principal has no sender id, GitHub triggers belong to projects,
  a release cut is stored after its run is queued, and the automation API
  trigger admits workers. The resolver now takes what each caller knows.
- Recovery writes its own start request and would have erased the acting
  user on every restart.
- The run title is generated before the run starts.
- The oldest session is not the first user; a `dev` row would have blocked
  the first GitHub admin and outlived the dev token; an issuer cannot be a
  path segment; the CLI had no way to find an identity by login.
- The worker cannot see the sign-in methods, and a secret snapshot
  contradicted "the next stage falls back".
- Slack has no slash commands, and a mention is public.
- The projection cannot know an agent's credential kind or rely on ordering
  between the two logs; the account now comes with the start event.
- The upgrade check must ship with the validation that needs it.
- The automation store's `replace`, the run summary types, the admin's
  delete of a departed user's credentials, `HOME` precedence, unpause,
  forks made before the upgrade, and eleven wrong citations or missing
  files.

Changed from its proposals: Slack is linked by a private reply to a mention,
which needs no manifest change, where the reviewer offered slash commands or
direct messages. Its five questions for the owner are answered provisionally
in Assumptions 2 and 5 to 8.

## Deviations

### Phase 0 (step 0): what the code says

Fabro, section 4:

- `StartRequested` has exactly two writers outside tests, as the plan says:
  `queue_run` (`handler/lifecycle.rs:143`) and `relaunch`
  (`server/petri_runs.rs:803`). The other hits are test assertions
  (`fabro-server/src/petri_runs.rs`) and readers.
- `queue_run` is called by `queue_run_start` and by the two lineage paths
  (`lineage.rs:183`, `:344`). `queue_run_start` is called by `start_run`, the
  automation scheduler, the automation API trigger and `launch_project_run`.
  `launch_project_run` has one caller the table does not list:
  **a release rollback** (`releases/rollback.rs:240`), started by a signed-in
  user through the releases routes. It falls under the table's first row (a
  signed-in user acts for themselves), so no new rule is needed.
- Approving a child run (`approve_run`) moves it from pending to runnable and
  writes no `StartRequested`, so it keeps the acting user its `queue_run`
  wrote (the parent's), as the plan says.

Petri, section 7:

- The hook kinds that run on ACP are `prompt` and `agent`
  (`hooks/executors.rs:158`, `:161`); both have an API form
  (`HookKind::Prompt { model }`, `HookKind::Agent`), so no hook kind needs
  the `FailedOpen` refusal.
- Admission freezes a fallback plan only for API nodes
  (`steps/src/admission.rs:85`). An ACP node that falls back therefore runs
  with no frozen plan, and the agent and prompt steps build their own from
  `model`, `provider`, `reasoning_effort` and `fallbacks`
  (`fallback::plan_for_stage`), which works without admission's catalog.
  So the fallback route is three values the lowering writes onto an ACP node
  beside the agent's own, and `fallbacks` (which `fallbacks::write` already
  writes for every node).
- Both the agent step (`agent.rs`) and the prompt step (`prompt.rs:309`)
  take their config by value and choose the backend near the top of `run`.
  The check is therefore made there, once per stage attempt, before either
  backend is set up: on `UseApi` the step rewrites its own config to the API
  backend with the fallback route and carries on down the API path it already
  has; on `Start` it keeps the environment to apply in `spawn_acp`. This is
  the same decision at the same moment as "in `spawn_acp`", without threading
  a second backend through `Session::open`.

### Step 3: credential slots and the upgrade

- The `user_acp_credentials` table and `UserAcpCredentialStore` came in
  step 3, not step 4: seeding `dev` from an agent's `env` and from
  `settings.toml` needs somewhere to put the value. Step 4 adds the
  availability function and the routes over the store.
- A known name in `env` is refused on every write (create, replace, a
  `settings.toml` entry once its credentials are split off) but not when a
  stored row is loaded, so a database from before slots still loads and the
  upgrade can move it.
- The upgrade lives in `fabro-acp-agent-store`
  (`migrations/2026122201_shared_credentials_to_slots.rs`, removal deadline
  2027-06-30) and runs at the end of every `settings.toml` reconciliation,
  at startup and on reload: it changes nothing the second time.
- A `settings.toml` entry's known names are split off before its
  fingerprint is taken, so the fingerprint never holds a value. `dev` is
  seeded when the entry is written (its fingerprint changed), and never over
  a value `dev` already stored; on a server with GitHub sign-in the value is
  dropped with a warning at every pass, since the file is not Fabro's to
  rewrite.
- The `AcpAgent` response gained `credential_env` and `credentials`, so the
  one server test that compares a whole agent response
  (`tests/it/api/acp_agents.rs`) now lists them. No run-level dev-token ACP
  test changed.
- The web fixtures keep `ANTHROPIC_API_KEY` as an ordinary env key until the
  agent form moves it to the Credentials section in step 5.

### Step 4: availability and the routes

- `acp_availability` lives in `fabro-types` (`acp_availability.rs`), not in
  the store crate, so that the worker and the Petri adapters can call it
  without the store. It is a pure function over the agent's fields, the
  acting user, that user's stored values for the agent and
  `dev_token_only`; an inline agent is `None`. A `none` agent is available
  even with no acting user.
- The status on the wire is `AcpCredentialStatus` (`available` or a reason),
  a `fabro-types` enum reused through `with_replacement`.
- The admin's delete takes `{ issuer, subject }` (`UserIdentityRequest`)
  and answers 204, without saying how many values it deleted.
- A value of only whitespace is refused (422), as a name that is not a slot.

### Step 5: profile page, agent form, CLI

- The CLI reads a value from stdin, or from a hidden prompt when stdin is a
  terminal; it takes no value argument, so the value stays out of shell
  history. `remove` (alias `rm`) deletes every value for the agent.
- The agent form takes slot names in one text field, separated by spaces or
  commas, beside an "Account" select for `per_user` or `none`; the slot field
  is hidden for `none`.
- The web tests that used `ANTHROPIC_API_KEY` as an ordinary env key now use
  `ANTHROPIC_BASE_URL`, since the server refuses the former in `env`.
- Step 1 added `fabro user` without updating the top-level help snapshot
  (`tests/it/cmd/fabro.rs`); this step updates it for `user` and `acp`.

### Step 6: the acting user

- `queue_run` resolves the acting user itself from the `Principal` it
  already takes (`server/acting_user.rs`, `start_change`), rather than every
  caller resolving it and passing it in: a user acts for themselves, a
  worker for its parent run's acting user, anything else for nobody. Phase 4
  adds the automation owner, GitHub sender, Slack link and release planner as
  inputs to the same resolver.
- The record field is `RunLifecycleRecord.acting_user:
  Option<ActingUserChange>`, with `ActingUserChange` tagged by `change`
  (`set` with an optional `user`, or `unchanged`). A record without it
  folds as unchanged.
- The acting user at create is not resolved yet: its only reader is the run
  title's ACP path, which is step 15.
- `RunProjection` grew enough that the projector's pass future passed
  clippy's `large_futures` limit; `Projector::project_run` now boxes the
  pass (`project_run_pass`).
- "Running as" is a cell of the run summary panel, shown only when the run
  acts for someone.

### Step 7: the check in Petri

Built on the Petri worktree branch `fabro/acp-user-credentials` (commits
`f072bd01`, `efaf4734`), which Fabro reaches through a temporary
`[patch]` of path entries in its own commit, in place of a fork bump. The
owner must push that branch and pin it before merging.

- The check is made at the top of the agent and prompt steps, once per
  attempt, as Phase 0 found, not inside `spawn_acp`. On `UseApi` the step
  clears its `acp` value too, since the API path refuses a config that
  still names an agent.
- The account is a new progress event, `attractor.acp.account { node,
  firing, attempt, agent, account }`, emitted when the host admits the
  agent, rather than a field on an existing event: no existing ACP event is
  emitted exactly once per start. The fallback event is
  `agent.backend.fallback { node, firing, attempt, agent, reason, model }`.
  `agent` is the catalog id when there is one, else the agent's program.
- The fallback route is the launch's model and provider, else the graph's
  `default_model` and `default_provider`, else `[run.model]`, with
  `[run.model]`'s effort and the fallback chains: what an API node naming no
  model gets. A refused stage with no route fails with `acp_unavailable`;
  the lowering always writes one, so only a graph lowered before this
  change can hit that.
- Hooks are not given the run's `SecretProvider`. The hook service has no
  handle on the run's secrets (they belong to the runtime, set after
  `register`), so instead the host's `Start.env` carries every value the
  hook's agent needs: it is applied over the agent's own environment, so it
  replaces a slot's `$secret` reference of the same name, and the hook's
  output is masked over those values. Fabro's check (step 9) must therefore
  put the slot values, not only `HOME`, into `Start.env`; for a step they
  duplicate what the reference resolves to, which is harmless.
- A refused ACP hook runs as the API hook of its kind on the default hook
  model (`haiku`), not on a fallback route: hooks are lowered as settings,
  with no route beside them. Hooks emit neither the account nor the fallback
  event; their record already names the backend each hook ran on.
- Petri's own tests need the sandbox-driver plugins
  (`PETRI_SANDBOX_HOST_PLUGIN`, `PETRI_SANDBOX_DOCKER_PLUGIN`, as
  `mise run test` sets them) and `--all-features`; without them 180 of the
  changed crates' tests fail on the base commit too.

### Step 8: references, `catalog_id`, the launch spec, the snapshot

- The catalog Petri is handed takes its slots from a new
  `AcpAgentCatalogEntry.credential_env`, and writes each as
  `{ "$secret" = "acp-user:<agent>:<ENV>" }`. The name is built and parsed in
  `fabro-types` (`acp_availability::user_credential_secret_name`).
- `AcpAgentSettings.catalog_id` is set by the resolver for a catalog
  reference and kept with the agent when layers combine. A `catalog_id`
  written by hand in a settings file is not refused; nothing reads it until
  Phase 5, which should treat it as the resolver's only.
- `dev_token_only` reaches the worker as a hidden `--dev-token-only` flag of
  `__run-worker`, set from `WorkerLaunchSpec`.
- The worker reads the acting user's values and the agent catalog straight
  from the server's SQLite, as it already reads the vault
  (`fabro-cli/src/commands/run/acp_snapshot.rs`); `fabro-cli` gains
  `fabro-acp-agent-store` and `fabro-db` as dependencies. The in-process path
  reads the same through `AppStores.user_acp_credentials`. Either way a
  failure to read fails the run before it starts.

### Step 9: the worker's check

- The check is `fabro_petri::acp_admission::AcpCheck`, a field of
  `RuntimeSpec` (`acp_check`) that the worker and the in-process path fill
  from the snapshot they take at start; admission, `check` and the offline
  validation leave it unset and start no agent.
- It puts the slot values in `Start.secret_env` (masked by Petri) as well as
  leaving the references for `VaultSecrets::for_run` to resolve, since an ACP
  hook has no run secrets (step 7). For a stage the two agree.
- An agent whose catalog id is no longer in the catalog (deleted after the
  run was admitted) is treated as inline.
- The host's-own-sign-in case keeps the real `HOME`: a `per_user` agent with
  no slots (which `acp_availability` admits only for `dev` on a
  dev-token-only server) and an inline agent for that same user. A `none`
  agent on the host gets the empty `HOME`. The empty directory is
  `acp-home` under the run's scratch directory, created on first use; if it
  cannot be created the stage runs on the API.
- The larger `RunProjection` and `AcpAgentSettings` pushed five futures past
  clippy's `large_futures` limit (`lineage.rs` fork and rewind, `fabro run
  diff`, `fabro run wait`, `fabro dump`); they are boxed.


### Step 10: the projection, the notices

- The account lives on `StageProjection.credential_login` (and the API's
  `RunStage`), not on `StageModelUsage`: `provider_used` is rebuilt by
  several later events in the stage, which would drop it. The account and
  the fallback clear each other, so a retried stage shows its last start.
- `StageBackendFallback { agent, reason, model }` is one canonical type in
  `fabro-types`, reused by `fabro-api` through `with_replacement`, and
  carries the API model the stage ran on (the notice's "(claude-sonnet)").
- The end-to-end check of a resolved slot, the empty `HOME`, the account and
  a fallback is `fabro-petri/tests/acp_credentials.rs`, over the scripted
  ACP agent (which now records the keys named in `ACP_ENV_RECORD_KEYS`);
  the server scenario on the API twin is not written.
- The web has no launch form and no resume button. The warning before a run
  is on the retry dialog, which starts a run acting for the viewer; the
  notice wording is shared in `app/lib/acp-fallback.ts`.
- `fabro run` (unless detached) and `fabro resume` (unless `--json`) print
  the warning on stderr before the start request, from
  `GET /settings/run-agent` and `GET /user/acp-credentials`; a server that
  cannot answer gets no line. It names the default agent only: a workflow or
  node that names another agent is not checked before the run.

### Step 11: automation owners

- The owner is `Automation.owner: Option<ActingUser>`, the same type as a
  run's acting user, stored in three nullable columns
  (`2026122301_automation_owners.sql`) and outside the revision.
- `queue_run` and `queue_run_start` now take the `ActingUserChange` from
  their caller, as section 4 says, instead of resolving it from the
  principal themselves (step 6's shortcut): the scheduler passes the owner,
  every other caller `acting_user::start_change` of its principal.
- `AutomationStore::replace` takes the editor's identity and keeps the owner
  in the same `UPDATE` only when they match, then reads it back in the same
  transaction. The environment-selector migration replaces as the owner, so
  it keeps the owner; it is not an edit by someone else.
- `dev` is made the owner of unowned automations by the settings
  reconciliation on a dev-token-only server, at startup and on reload. On
  such a server a cleared owner therefore returns to `dev` at the next
  reconciliation; `dev` is the only user there.
- "Run as me" in the edit form takes the owner with a second request after
  the replace, not in the same request. The detail page shows "Runs as"
  with "Run as me" or "Clear". The warning checks the viewer's own
  credentials only: another owner's are not readable.

### Step 12: GitHub senders, the project's run-as user, release cuts

- `launch_project_run` takes the `ActingUserChange` from its caller, as
  `queue_run_start` does since step 11. A GitHub trigger resolves it with
  `acting_user::github_sender`; a Slack command, a rollback and a user's
  project run still pass `start_change` of their principal (Slack changes in
  step 13).
- The sender's numeric id is `TriggerEvent.sender_id`, from `/sender/id` in a
  webhook and `GitHubUser.id` (new, optional) in a polled comment or event.
  It is looked up in `users` as the identity `https://github.com` and that
  id, and the run acts for that row's login.
- The project's run-as user is `Project.run_as: Option<ActingUser>`, in three
  nullable columns (`2026122302_project_run_as.sql`) outside the revision,
  with `PUT`/`DELETE /projects/{id}/run-as`. `ProjectStore::replace` takes
  the editor and clears it when someone else changes `settings.github` or
  `trigger_workflows`; a rename by someone else keeps it. The web control is
  a row of the project's GitHub panel.
- A release cut acts for its planner only when the engine cuts it on its
  date (`Principal::System`); a cut or promotion by a user acts for that
  user, as before. A release the cadence planned (`created_by` is the
  engine) acts for nobody. `CutRequest` is unchanged: `cut` decides from its
  actor and the record.

### Step 13: Slack links

- `user_slack_links` (`2026122303_user_slack_links.sql`) also stores the
  Slack user's name and the Fabro user's login, so a run started from Slack
  acts for the linked user without a second lookup and the profile page can
  name the Slack user. The one-time links are rows of
  `slack_link_requests`, keyed by the SHA-256 of a random 32-byte token, so
  a database read does not hand out a working link; they expire after ten
  minutes and are deleted when used.
- The store is `fabro-server`'s `slack_links::SlackLinkStore`, beside
  `SlackThreadStore`, made from the shared pool where it is used.
- `@fabro link` and `@fabro unlink` work in any channel Fabro is in and are
  answered with `chat.postEphemeral` (new `SlackClient::post_ephemeral`).
  Without the web app there is no link to hand out, and the reply says so.
- The confirmation page (`/slack/link?token=…`) says "Link the Slack user
  who asked for this link to `<login>`?" and names the Slack user only after
  confirming: reading the token's Slack user before confirming would need a
  route the plan does not list.
- `DELETE /user/slack-link` removes every link of the caller; the profile
  page's Slack panel (on the ACP credentials page) lists them with Unlink.
- A Slack-started run acts for the linked user; an unlinked sender's run
  acts for nobody and the reply in the thread says to write `@fabro link`.

### Step 14: `acp_launch` and Ask Fabro's owners

- `acp_launch` is in `fabro-acp` (`launch.rs`), not `fabro-acp-agent-store`:
  it returns an `AcpCommand`, which `fabro-acp` owns, and the worker already
  depends on `fabro-acp`. It is pure: it takes the agent's settings, the
  catalog fields its `catalog_id` names, the user, that user's values and
  `dev_token_only`, so the server (live catalog, stored values) and the
  worker (the run's snapshot) can both call it. The server's wrapper is
  `server/acp_launch.rs` (`for_user`).
- `Launch::Acp` carries `AcpLaunch { command, sensitive, account,
  host_sign_in }`: the slot values are already in `command.env`, and
  `host_sign_in` tells a host caller to keep the real `HOME`. The rule is the
  one `fabro_petri::acp_admission` applies, including an inline agent
  starting only for `dev` on a dev-token-only server.
- The owner is on `SessionCreatedProps.owner` and the session record
  (`RunSessionMetadata.owner`, `SessionDetail` through it), not a new
  column: a session's record is its events.
- A session recorded before owners has none. On a dev-token-only server it
  is `dev`'s, so existing installs keep their conversations; on any other
  server no one can continue it (403 `session_owner_only`, which says to
  start a new conversation).
- The credentials are read when the session's agent starts (its first turn,
  or a restart), not when the session is created, so a credential the owner
  removes stops their next agent start (`agent_unavailable`).
- Ask Fabro's agent on a `local` sandbox gets the run's empty `HOME`
  (`acp-home` under the run's scratch directory) unless it is meant to use
  the host's own sign-in, as the run's stages do.
- Web: the Ask Fabro panel forgets a cached session on 403 as it does on
  404, so a viewer who reopens someone else's cached session starts their
  own on the next turn. It does not otherwise show the owner: each viewer
  creates their own session, so the panel only meets another's through a
  shared browser.

### Step 15: run title and pull request text

- `complete_text` (the one-shot turn behind both) takes an `AcpLaunch`
  rather than an `AcpCommand`, and masks the launch's sensitive values in
  the answer. `PrWriter::Acp` and `TitleBackend::Acp` hold the launch.
- The title acts for whoever created the run, resolved at create with the
  section 4 resolver (`ActingUserInput::from_principal`), since the run has
  not started and its projection acts for nobody. A worker creating a child
  run passes the parent run's acting user; an automation or a webhook names
  nobody, so its run's title is written on the API.
- Server pull request text: a request without a model goes to the agent only
  when it starts for the run's acting user (the projection's), else it is
  recorded on the API with the catalog's default model. A creation recorded
  on the ACP backend whose acting user has since lost the agent fails with a
  message to request it again (which then goes to the API); it does not
  silently switch backends, since the creation record names its backend.
- Worker: the decision is made once when the worker starts, over the same
  snapshot the stage check reads (`AcpSnapshot::launch`), and handed to
  `GitHubPublisher::for_run` as `acp`. The supervisor's and the handler's
  writer-choice unit tests now pass `dev` as the acting user on the
  dev-token-only test server; their assertions are unchanged.

### Step 16: detection and host one-shots

- The new variant is `HostEnvironment::AllowlistEmptyHome(PathBuf)`: the
  allowlist with `HOME` set to a directory the caller keeps empty.
  `HostEnvironment` is no longer `Copy`. `complete_text` (run title, pull
  request text) uses it with a fresh empty directory unless the launch is
  on the host's own sign-in, which keeps `Allowlist` and the real `HOME`.
- Detection decides through `acp_launch` too, with settings naming the
  catalog agent by `catalog_id`, so it starts the agent exactly as a run
  acting for the requester would. A requester for whom the agent is
  unavailable gets 422 with code `acp_detect_needs_credential` and a
  message pointing at the profile page; the reason (`no_credentials`,
  `agent_has_no_slots`) is in the message. On a `local` environment an
  agent not on the host's own sign-in gets an empty `HOME` for the
  detection, put in the command's `env` (the host sandbox's process takes
  it from there).
- Detection still needs only a signed-in user, not `ServerConfigure`: it
  stores what the agent offers but does not change the agent's revision.
  The plan does not say otherwise.

### Step 17: the banner and the diagnostics

- What the upgrade discarded is remembered in a new table,
  `acp_shared_credential_discards` (`2026122304_…`), one row per agent with
  no value, deleted with the agent. Both the stored-agent upgrade and the
  `settings.toml` pass on a GitHub sign-in server write it. The banner is
  driven by `shared_value_discarded` on each `GET /user/acp-credentials`
  entry: Settings → ACP agents names the agents for which it is true and
  the viewer's status is not `available`, so it goes away per viewer once
  they connect.
- The diagnostic is one check, "Shared ACP credentials", in a new "ACP
  agents" section of the server diagnostics, which `fabro doctor` already
  shows. "A server secret" is read as a vault secret (Settings → Secrets),
  which runs can reach; the server's own process secrets are not ACP
  credentials. The home check looks for `~/.claude`, `~/.codex` and
  `~/.gemini` directories in the server process's home. On a server without
  GitHub sign-in the check passes and says why.
- Settings → ACP agents reads the same check from a new route,
  `GET /settings/acp-shared-credentials` (a `DiagnosticsCheck`), beside
  `/settings/run-agent`, rather than running every diagnostic (which probes
  providers and can be slow). It is under `/settings`, not `/acp-agents`, so
  it cannot shadow an agent's id.

### Phase 6: the fallback scenario test

- Written: `fabro-server` `tests/it/scenario/acp_fallback.rs`, in process
  against the OpenAI twin, no Docker. A run whose default agent is the
  catalog agent `claude` (one slot), started by `alice` with no
  credentials, succeeds; its `work` stage reached the twin on the run's
  `[run.model]` and its projection carries `backend_fallback` with
  `no_credentials` and agent `claude`. A second test does the same for a
  node that names its agent inline (`backend="acp"`, `acp.command=…`):
  `inline_agent`.
- An agent written as a command in the server's `[run.agent.acp]` is not
  inline at run time: reconciliation turns it into a catalog agent
  (`per_user`, no slots), so on a server with GitHub sign-in its stages fall
  back with `agent_has_no_slots` until an admin gives it a slot or marks it
  `credentials = "none"`. The test file says so; the owner may want the
  docs to say it too (step 18 does).
- The `no_acting_user` case (an automation with no owner) is not repeated
  here: the scheduler test of step 11 proves such a run acts for nobody,
  and `fabro-petri`'s check tests prove nobody falls back with that reason.
- `tests/it/api/users.rs` became `pub(crate)` so the scenario reuses its
  sign-in helpers.

### Step 18: docs and changelog

- `docs/public/reference/cli.mdx` is generated (`cargo dev docs refresh`,
  checked in CI by `cargo dev docs check`), so `fabro user` and
  `fabro acp credentials` were added by regenerating it, not by hand.
- `docs/internal/user-flags-plan.md` already had its section from step 1;
  it is unchanged here.
- `acp-sandbox-image.mdx` now stores the token in the user's slot with
  `fabro acp credentials set` and names the agent by `id`. The smoke test's
  `test -n "$CLAUDE_CODE_OAUTH_TOKEN"` check is gone: the value reaches the
  agent's process, not the container, so a command stage cannot see it. The
  environment-secret setup is kept as the single-user (dev-token-only) case.
- `server-configuration.mdx` also gained `credential_env` and `credentials`
  in the `[server.acp.agents.<id>]` table.
- The changelog page is `2026-12-22.mdx`, added to the December group of
  `docs.json`.
- The phase 6 clippy run found two slips of earlier commits, fixed in a
  separate commit: step 17 added `shared_value_discarded` without updating
  the `fabro-cli` test fixture in `run/start.rs` (so `fabro-cli`'s tests did
  not compile between `2d13a86d2` and the fix), and the fallback scenario
  test used `unwrap()`.

### Merge with the default model and usage stats branches

- Merged `feat/acp-usage-stats` (which carries `feat/default-model-setting`)
  with `--no-ff`. Conflicts were resolved keeping both sides: both new
  stores in `AppStores` and in the reconciliation harness; the run model
  default reconciled before the declared ACP agents, as on its branch; both
  sets of routes in `real_routes`; both notes in the scripted agent's header;
  in the sandbox image guide, the per-user credential line and the usage
  branch's sentence on ACP cost; in the worker's publisher, the default model
  branch's `run_model_selector` beside this branch's precomputed ACP launch,
  and both branches' tests.
- Migrations: the default model branch owns `2026122201_run_model_default`,
  so this branch's are now `2026122202_users.sql` and
  `2026122203_acp_agent_credentials.sql`; `2026122301` to `2026122304` are
  unchanged. The merge commit itself still had the duplicate prefix (it
  compiles; the migrator refuses it at runtime); the next commit renames.
  `fabro-acp-agent-store`'s startup migration
  (`2026122201_shared_credentials_to_slots.rs`) is a module the store calls
  directly, not a versioned sqlx migration, so its name cannot collide and
  is kept. A database created by an earlier build of this branch recorded
  `2026122201` as `users` and will be refused; delete it.
- The default model for runs is server configuration, so `PUT` and `DELETE
  /settings/run-model` now require `Permission::ServerConfigure` (403
  documented); `GET` stays open to every signed-in user. Settings → Models
  shows a non-admin the "An admin of this server manages…" line, the
  default and its source in disabled selects, and no Save, Reset or "Set as
  default". The CLI has no command that sets the default (`fabro model
  list` only marks it), so only the docs changed there: `models.mdx`, the
  admin lists in `server-configuration.mdx` and `security.mdx`, and the
  changelog. Demo mode still shows the controls; its router has no `PUT`.
- Petri is pinned to `e5b89725ede8dcbc2f3f2e2a6fe42c0dc39750d4`, the head
  of the fork's `fabro/acp-credentials-and-boat` (this branch's admission
  check plus the Boat branch's linked sandbox backend); `Cargo.lock` changed
  only in the Petri source lines. Nothing in Fabro needed changing to
  compile: Fabro never matches `SandboxBackend` exhaustively, and it sets
  sandbox options field by field on Petri's defaults, so `linked` stays
  `None`. `fabro_petri::engine::backend` maps only `local`, `docker` and
  `daytona`; any other kind, a linked provider included, is refused with
  `UnsupportedProvider`. A unit test and a doc comment say so, for the Boat
  branch to replace.
- Agreement of the three features:
  - A stage that fell back runs on an API route, and its usage row goes
    under that model (`GET /runs/{id}/usage`), with no `acp` row in "By
    model" and no account; the fallback scenario test now checks this for
    an agent node and a prompt node. An admitted ACP stage goes under
    `acp:<model>` with its account (`fabro-petri`'s `acp_credentials`).
  - Found and fixed: a retry that changes backend kept the earlier
    attempt's identity in one direction. An attempt that fell back set the
    API model; a retry admitted on ACP whose agent names no model only
    fills an empty model, so the stage showed alice's account beside the
    API model. `attractor.acp.account` now replaces a non-ACP model with
    the ACP identity, and `agent.backend.fallback` drops an ACP model and an
    ACP `provider_used`, so the usage row, the account, the fallback and
    the popover all describe the last start (unit tests in
    `projection/progress.rs`, both event orders).
  - The API model: a refused start falls back to the run's `[run.model]`,
    which carries the default model saved in Settings → Models (new
    scenario test: the file names `gpt-5.4-mini`, the saved default
    `openai/gpt-5.4` is what the twin receives). The fallback event names
    the model as the settings do, so it is qualified when saved from the
    web. Ask Fabro on the API and the server's pull request text already
    went through `default_model()` (`default_model_for(..).in_use` and
    `pull_request_text_model`, with its "no LLM model is available" 400)
    once the ACP launch says `Api`; the worker's pull request text uses the
    run's settings (`run_model_selector`, which joins provider and name)
    and then the catalog's default, as the default model branch left it:
    the worker cannot reach `AppState`. Run titles keep the small model,
    which that branch left out of scope.
