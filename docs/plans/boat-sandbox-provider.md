# Plan: Boat as a sandbox provider, with sizes, usage and cost

Spec: none. The requirements are in this plan.

Status: being built on `feat/boat-sandbox-provider`. Phase 0 skipped (no Boat
account; see Deviations). Phase 1 (the driver) done against `fake_boat`; the
live tests are written and not run. Phase 2 done (steps 6 to 11); the live checks of steps 9 and 10 are written or listed, not run. Phase 3 (step 12) done against `fake_boat` and the scripted agent; the real-agent check is not run. Phase 4 (step 13) done against `fake_boat`. Phase 5 (steps 14 to 16) done against `fake_boat`; no live usage figures were read. Phase 6 (step 17, docs and changelog) done. Merged with the ACP credentials, usage stats and default model branches (see Deviations). Every step is done; what needs a live Boat account is listed under Deviations. The plan text below
is draft 4, written from `main` at `db504ecab`. Drafts 1 and 3 were
reviewed by Gemini 4 Neon (see Review). Draft 3 applied the owner's decisions
of 2026-12-22 (see Owner decisions). Facts about Boat come from
`https://docs.boat.dev/llms.txt`, the API reference pages and `limits.md`,
`ssh-access.md` and `machines/tools.md`, read on 2026-12-22. Nothing here was
checked against a live Boat account; phase 0 does that.

## Problem

Fabro runs work in a sandbox from one of two cloud-capable providers, Docker
and Daytona. Boat (`boat.dev`) rents full Ubuntu machines by the second with
an HTTP API, and is wanted as a third.

Adding a provider is not one change, because Fabro has two provider paths:

- **The server** reaches a run's sandbox through `sandbox_access.rs`. Its
  `connect_provider` (`:158`) already launches any unknown kind as an
  out-of-process plugin, and `SandboxProviderKind` is an open string.
- **A run** gets its sandbox from Petri, in the worker. Petri's
  `SandboxBackend` is a closed enum of `Host`, `Docker` and `Daytona`
  (`crates/core/executor-sandbox/src/backend.rs:16` in the fork), and
  `fabro_petri::engine::backend()` (`engine.rs:538`) returns `None` for
  anything else. The worker is never allowed to launch a plugin
  (`spawn_env.rs:53`). So a plugin alone gives the sandbox tab and the
  terminal, and no runs.

Three things the request needs do not exist for any provider today:

- **Sizes.** Sizing is raw `cpu`, `memory` and `disk` numbers under
  `[environments.<id>.resources]`, and only Daytona applies them
  (`server/petri_runs.rs:177`). Boat has four named sizes and no custom ones.
- **A snapshot as the thing a sandbox starts from.** An environment names a
  Docker image or a Dockerfile (`EnvironmentImageSettings`,
  `fabro-types/src/settings/run.rs:972`) and nothing else. Boat has no images.
- **Usage and cost.** The sandbox driver has no usage facet. Fabro records no
  sandbox run time or cost, and the web app has no server-wide usage page
  (`GET /api/v1/usage` exists, counts model usage in memory since the server
  started, and nothing in `apps/fabro-web` calls it).

### What Boat offers, and what it does not

| Need | Boat |
|---|---|
| Create, get, list, stop, resume, delete | `POST/GET /sandboxes`, `POST .../stop`, `POST .../resume`, `DELETE` (needs the header `X-Ascii-Confirm-Delete: <id>`, returns 202, poll `/deletion-operations/{id}`) |
| Ownership labels | `labels` on create (20 at most), filter with `?label=key=value`. `petri.run` is a valid key |
| Sizes | `type`: `small` 2 vCPU / 4 GB / 51 GB, `default` 4 / 8 / 51, `large` 8 / 16 / 111, `xlarge` 16 / 32 / 251. No GPU. `large` and up need the $100 plan |
| Image | None. Every sandbox is the same Ubuntu 24.04 machine, or `from` a saved snapshot (saved snapshots need the $100 plan). Docker 29.7, git, `gh`, `rg`, `jq`, Node, Python and Rust are preinstalled, as are the `claude`, `codex`, `opencode` and `pi` command lines; user `user`, home and work directory `/home/user`, passwordless sudo |
| Run a command | `POST .../commands`: waits at most 600 s, output capped at 8 MiB, `stdin` is one string given at the start. `detached: true` has no time limit and an output-only attach stream |
| Streaming stdin, a terminal | **Not in the HTTP API.** Interactive access is SSH: `POST .../sshkey` takes one public key and returns `hostKey`, `sshUser`, `machineIp` and `sshEndpoint`. Connect to `sshEndpoint` when it is set, else to `machineIp` on port 22. The docs do not say whether a second key replaces the first, and give keys no expiry |
| Files | `GET/PUT .../files` (5 MiB, only under `/home/user` and `/tmp`), signed URLs for larger files |
| Stop and resume | A stopped machine is kept 10 minutes unbilled; a resume in that time "usually" returns the same machine. After it the machine is replaced. `ssh-access.md` says every resume has a new host key. Disk is kept at least 14 days |
| Auto-stop | `ttlSeconds`, default 3600, or `null`. At most 30 days on a paid plan, 2 hours on a trial, and `giftLimit.maxTtlSeconds` on a gifted account. `PATCH` with `extendOnly` moves it later |
| Network | `network.mode` `deny` or `allow`, and `inbound`, need the $500 plan (`403 plan_required`, `perk: "networkControls"`). Omitted, a sandbox is open both ways |
| Ports, desktop | `POST .../host` returns a URL with a `_token` query parameter; `localhost: true` is needed for a service bound to `127.0.0.1`. `POST .../desktop?vnc=1` returns a secret-bearing `desktopUrl`, or `provisioning: true` meaning ask again |
| Usage and cost | `GET .../usage`: `seconds` (billed machine-seconds, size multiplier applied: ten minutes on `large` reads 1200), `dollars`, `billingMultiplier`, `running`; `peakMemoryBytes`, `peakCpu`, `oomKills` and `deletedAt` only with `?include=`. No wall-clock field. Answers for 30 days after a delete. `GET .../metrics` (30 s samples, 7 days). `GET /usage?groupBy=label:<key>` (31-day window, deleted sandboxes included). `GET /limits` (which sizes can start and why not, `wallet.balanceDollars`, `planIncluded.vmHoursRemaining`, `nextStartDollars`, features) |
| Prices | Per second while running: $0.018, $0.036, $0.072 and $0.200 an hour, as multipliers 1/2, 1, 2 and 50/9 of the `default` price |
| Auth | `Authorization: Bearer boat_...`, base `https://boat.dev/api/v1`, optional `X-Boat-Org` |
| Limits | Starts per minute, hour and day by plan; every 429 carries `Retry-After`, including limits that waiting does not clear (the trial compute cap, the concurrent-sandbox cap). `Idempotency-Key` on create |

The row that shapes the design is streaming stdin. An ACP agent is a
long-lived process that Fabro talks to over stdin and stdout
(`fabro-acp/src/transport.rs:289`, `spawn_stdio`; Petri starts it with
`StdinMode::Piped`). Boat's HTTP command API cannot do that. SSH can.

## Owner decisions (2026-12-22)

1. **No Docker images on Boat.** A Boat environment runs on the plain
   machine.
2. **The repository says how to prepare the machine.** `.fabro` carries a
   bootstrap script that installs the tools the code needs, and Fabro runs it
   in a new Boat sandbox.
3. **`fabro ssh` does not work on Boat for now.**
4. **Monitoring cost means seeing it.** No budgets or alerts.

## Requirements

1. An environment can name `boat` as its provider, and a run on it creates,
   uses and releases a Boat sandbox the same way a Daytona run does: checkout,
   stages, checkpoints, pushes, the pull request, resume and delete.
2. Stages on the API-key agent work on Boat: commands, files and search.
3. Stages on an ACP agent work on Boat, as do Ask Fabro and ACP option
   detection.
4. The server's sandbox features work on a Boat sandbox: the sandbox tab, Run
   Files, the terminal, `fabro cp`, preview URLs and the desktop. `fabro ssh`
   on a Boat sandbox says it is not supported and names the web terminal.
5. An environment chooses a Boat size by name. The form shows each size's
   CPU, memory, disk and hourly price, and which sizes the account may start.
   A size the account may not start is refused before the run begins, with
   Boat's reason.
6. While a run's sandboxes are up, the run page shows each one's size, how
   long it has been billed for, its cost so far and its CPU and memory use.
7. After the run, and after its sandboxes are deleted, the run still shows
   their billed time and cost. A sandbox woken after the run ended adds to it.
8. Settings shows the Boat account's state: whether the key works, the plan
   hours left, the wallet balance, the start limits, and what Fabro's
   sandboxes cost in the last 31 days.
9. A Boat sandbox that Fabro loses track of stops by itself.
10. Nothing from the Boat account's own secrets reaches a Fabro sandbox.
11. Boat works on its $20 plan. A feature that needs a higher plan (a saved
    snapshot, `large`, a restricted network) is refused before the run with
    Boat's reason, and nothing else depends on one.
12. A repository can carry a bootstrap script at
    `.fabro/sandbox/bootstrap.sh`. Fabro runs it once on every Boat machine a
    run uses, before any stage runs there: a new run's sandbox, a fork's, and
    any further sandbox the run creates. The run page shows it running, its
    output and how long it took, and a failure fails the run with the
    script's output. `fabro repo init` writes a script for the toolchains it
    detected.

## Non-goals

- A server-wide usage page. None exists to add sandbox cost to; see
  Alternatives.
- Boat's integrated agents (`POST .../prompt`), its AI credentials proxy, its
  environments and its webhooks. Fabro brings its own agents and credentials.
- Usage and cost for Docker and Daytona. The storage and the API are
  provider-neutral so they can be filled in later; only Boat fills them now.
- Running the environment's Docker image as a container inside the Boat
  machine (decision 1).
- `fabro ssh` to a Boat sandbox (decision 3). The current API carries no
  public key and Boat has no token gateway; see Alternatives.
- Spend limits or alerts. This plan shows cost; it does not act on it.
- Resizing a sandbox during a run, forks of sandboxes, managing saved
  snapshots from Fabro's UI, and choosing a region (Boat documents none).

## Approach

### 1. Where the driver lives: a crate in this repository

Add `lib/components/sandbox-driver-boat`. It implements the pinned
`sandbox-driver` crate's `SandboxProvider` and `Sandbox` traits against Boat,
and is linked in process into the server and the worker, as the Docker and
Daytona drivers are. It also builds a small binary that calls
`sandbox_driver_protocol::serve_stdio`, so the same code can run as a plugin.

The crate depends on `sandbox-driver` and on no `fabro-*` crate, so it can
move upstream unchanged. Shell quoting uses `shlex` directly, not
`fabro-workflow`'s `shell_quote()`.

It is not a Fabro sandbox trait or adapter: Fabro still works only on the
driver's `Arc<dyn Sandbox>`. `CLAUDE.md` says Fabro keeps no sandbox adapter of
its own; update that sentence to say the Boat driver is a driver crate that
happens to live here.

### 2. Two transports inside the driver

**HTTP** (`reqwest`, a hand-written client over the endpoints used, typed
with `serde`): lifecycle, labels, timers, network policy, ports, the desktop,
usage, metrics and limits.

**SSH** (`russh` and `russh-sftp`, new dependencies): every command, the
terminal, and files.

| Driver facet | Over SSH |
|---|---|
| `exec()` buffered and live | One exec channel per command. No 600 s cap and no 8 MiB cap |
| `exec.stdin_stream`, `exec.stdio_process` | The channel's stdin, untouched and binary-safe. This is what ACP needs |
| `exec.stop` | See "Signals" below |
| `exec.environment` | `env -0` over a channel. Petri reads this at every acquire and fails the run without it (`executor-sandbox/src/lib.rs:245`) |
| `pty()` | A channel with a pty request and window-change |
| `fs()` | SFTP. No 5 MiB limit, no path restriction. SFTP has no recursive create, delete or list; the driver builds them to the conformance suite's rules (`sandbox-driver-conformance/src/fs.rs`) |
| `search()`, `git()`, `services()` | The driver's exec-derived implementations (`sandbox-driver/src/derived/`); `rg` and `git` are on the machine |

- **The key.** Worker and server each connect to the same sandbox, and Boat
  does not say whether a second registered key replaces the first. So both
  derive the *same* Ed25519 key: HKDF over the Boat API key with the sandbox
  id as context. Nothing is stored, and either process can register it. The
  `hostKey` from the response is pinned, never trusted on first use.
- **After a resume**, the driver always registers again and pins whatever
  host key comes back. It assumes neither the same machine nor a new one.
- **Connections.** Ubuntu's `sshd` allows 10 sessions per connection by
  default, and a run has commands, SFTP, a terminal and an ACP agent at once.
  The driver keeps a small pool per sandbox, at most 8 channels on each
  connection, opening another when full. Keep-alives are on, so an ACP agent
  idle for longer than ten minutes is not dropped. A dropped connection is
  re-established, with a re-registration if the host key no longer matches.
- **Per-command environment** is written on the command line as
  `exec env NAME=value ... program args`, quoted with `shlex`, the same way
  the Daytona driver does it (`sandbox-driver-daytona/src/shell.rs:25`). The
  command's stdin is never used for it. (Draft 1 wanted to hide values from
  `ps`. Every process in the sandbox runs as `user` and can read
  `/proc/<pid>/environ` anyway, so that bought nothing and cost stdin.) An
  environment too large for one SSH request is written to a `0600` file over
  SFTP and loaded by the wrapper, which deletes it.
- **Signals.** The conformance suite requires `term` to reach the whole
  process group once, without escalating, and `kill` to be SIGKILL
  (`sandbox-driver-conformance/src/exec_stop.rs:76`). An SSH `signal` request
  does not do that reliably. Each command starts in its own session
  (`setsid`) and records its process group; `term` and `kill` run
  `kill -TERM -- -<pgid>` or `-KILL` on a second channel.
- **Health.** `health()` runs when no sandbox exists (`fabro doctor`, secret
  validation, preflight), so it calls only `GET /limits`. It never opens SSH.
  It returns the account's team or user id as `identity`.

Using SSH for every command, not only the streaming ones, means one code path
to make correct and none of the HTTP command API's limits.

### 3. Lifecycle mapping

| Driver | Boat |
|---|---|
| `create(spec)` | `POST /sandboxes` with `type`, `labels`, `ttlSeconds`, `name`, `noEnv: true`, `from` for a saved snapshot, and an `Idempotency-Key` derived from the run and scope. Poll `GET` until `ready` or `idle`. Then create the working directory |
| `SandboxSource::Snapshot { id }` | The reserved id `boat-base` means the plain machine and sends no `from`. Any other id is sent as `from` |
| `SandboxSource::Image`, `Dockerfile` | Refused, naming the bootstrap script (section 9) |
| Working directory | `/home/user/workspace` unless the environment sets `cwd`. Petri's default `/workspace` is not writable by `user` |
| `attach(id)`, `list(filter)` | `GET /sandboxes/{id}`, `GET /sandboxes?label=petri.run=<id>` |
| `start()` | `POST .../resume`, poll, register the SSH key again |
| `stop()` | `POST .../stop`, poll the stop operation |
| `delete()` | `DELETE` with the confirm header, poll the deletion operation |
| `set_timers`, `refresh_activity` | `PATCH` `ttlSeconds` with `extendOnly` |
| `update_network` | `PUT .../network` |
| `preview_url()`, `signed_preview_url()` | `POST .../host` with `localhost: true`. The URL carries its own token; both methods return it, with no header |
| `vnc()` | `POST .../desktop?vnc=1`, asking again while `provisioning: true`. The URL is returned as Boat gives it and kept out of logs |
| `ssh()` | Not offered. The capability is not declared |
| `describe()` | `GET`, mapping `state`, `vcpu` and `memoryGB`, and Boat's `network` into `SandboxStatus.network` |

- **`noEnv: true` always** (requirement 10): without it Boat attaches the
  account's own secrets and connected AI sign-ins to the sandbox.
- **`ttlSeconds` is never `null`** (requirement 9). It is the environment's
  `lifecycle.auto_stop` when set, else the run's timeout plus a margin, and
  in both cases no more than the account's own cap read from `/limits`
  (2 hours on a trial). Fabro's keep-alive extends it while the run is live.
- **Network.** For Fabro's `AllowAll` or provider default, the request sends
  no `network` field at all, so it works on every plan and with a key that
  lacks `network.write`. `Block` and the allow-lists send `mode: "deny"` or
  `"allow"`. Preflight checks `GET /limits?include=features` for
  `networkControls` first and refuses with Boat's reason. Inbound is never
  restricted: the driver needs SSH in. Petri refuses a blocked run unless
  `describe()` reports blocked (`executor-sandbox/src/lib.rs:220`), which the
  mapping above satisfies.
- **Retries.** A 429 is retried after its `Retry-After` only for
  `rate_limited` and start-window limits, up to a bound. `limit_reached`,
  `trial_compute_limit_reached` and `plan_required` fail at once with Boat's
  message. Boat documents no general `retryable` field; the driver matches on
  status and code.

### 4. Petri: a backend for linked providers (fork change)

`SandboxBackend` is `Copy` and parsed by `FromStr`
(`executor-sandbox/src/backend.rs:15`), so it cannot carry a provider's name.
Keep it that way and put the detail in the options:

- `backend.rs`: a unit variant `SandboxBackend::Linked` (`"linked"` in
  `Display` and `FromStr`), and `SandboxOptions.linked:
  Option<LinkedSandbox>` with `{ kind, source, resources, timers,
  working_directory, provider_config }`. Today `SandboxOptions` has only
  Daytona's fields for these.
- `routing.rs`: a `Linked` backend's kind is `options.linked.kind`, checked
  against the providers the host registered when the router is built.
- `lib.rs`: `build_linked_spec` beside `build_daytona_spec` (`:402`), passing
  those fields, labels, env and network policy through. The scope runs
  directly on the sandbox, with no nested container.
- `fingerprint.rs`: `verified` requires a provider identity only for
  `"daytona"` (`:68`). Replace the name check with a question to the
  provider's factory, `requires_verified_identity()`, true for Daytona and
  Boat. Without it a changed `X-Boat-Org` could resume or prune against the
  wrong account.
- The Fabro frontend (`crates/fabro/frontend/src/workflow_toml.rs:959`): the
  provider allowlist `local | docker | daytona` and the "resources apply to a
  Daytona runner" warning take extra kinds from the host.

In Fabro, `fabro-petri/src/providers.rs` gains `BoatCredentials`, a `boat`
field on `SandboxProviderConfig`, and a `BoatFactory` beside `DaytonaFactory`
(`:185`), registered in `built_in_providers`. `engine.rs` fills
`SandboxOptions.linked` from the environment (`:248`) and maps `boat` to
`SandboxBackend::Linked` (`:538`). `prune.rs` follows.

The checkout, checkpoints and pushes need nothing new: they run the `git`
command line through Petri's exec (`fabro-petri/src/checkpoint.rs:375`).

### 5. Environment settings: size and snapshot

- `EnvironmentImageSettings` gains `snapshot: Option<String>`. On Boat an
  environment has a snapshot or nothing (the plain machine); `docker` and
  `dockerfile` are refused. Docker, Daytona and Local refuse `snapshot`.
- `EnvironmentResourcesSettings` gains `size: Option<String>`, written
  `[environments.<id>.resources] size = "large"`. On Boat it is one of the
  four names. When it is absent and `cpu` or `memory` is set, the smallest
  size that covers them is chosen and preflight says which; with nothing set,
  `default`. A `disk` larger than the size's is refused. Other providers
  refuse `size`.
- Both go through `EnvironmentLayer`, `fabro-config`'s resolve and validation
  (`resolve/environment.rs:64`, `:205`), `fabro-api.yaml`, the environment
  form and `petri_runs.rs`. The size reaches the driver as
  `provider_config: { "type": "large" }`; the driver also accepts plain
  `Resources` and applies the same smallest-fit rule.

`GET /api/v1/sandbox-providers/{kind}/sizes` returns for Boat
`[{ name, label, cpu, memory_gb, disk_gb, hourly_usd_micros, available,
reason }]`. The four shapes are a table in the driver. The price is
`overagePrices.vmHourDollars` times the size's multiplier as an exact
fraction (1/2, 1, 2, 50/9; `5.556` gives the wrong micro-dollar), and
`available` and `reason` come from `machineTypes`, both from `GET /limits`.
Other kinds return an empty list.

The environment form shows a size picker in place of the three sliders when
the provider is Boat, each option with its shape and price, disabled with
Boat's reason when unavailable; and a snapshot field in place of the image
fields.

Preflight (`run_manifest.rs:643`) calls `/limits` for a Boat run: it refuses
a size that cannot start, a snapshot or a restricted network the plan does
not include, and warns when `canStart` is false or `nextStartDollars` is not
zero.

### 6. Wiring Boat into Fabro

The Daytona checklist, one place at a time:

- `fabro-types/src/sandbox_provider.rs`: `BOAT` and `BundledProvider::Boat`,
  and with it every exhaustive match: `fabro-environment/src/store.rs:694`,
  `fabro-install/src/lib.rs:478`, `resolve/environment.rs:231`,
  `run_manifest.rs:678`, `sandbox_access.rs:175`.
- `fabro-static`: `BOAT_API_KEY` (an optional vault secret in
  `secret_registry.rs`), `BOAT_API_URL` and `BOAT_ORG` (not secret).
  `spawn_env.rs` forwards the two non-secret variables to the worker.
- `petri_worker.rs:752` and `server.rs:1983` (`load_sandbox_provider_config`):
  read the key from the vault. The second is what lets a run's deletion
  delete its Boat sandboxes; without it they leak and bill.
- `server.rs:3067` (`build_sandbox_inventory`): Boat in `/api/v1/sandboxes`.
  The inventory is built once at start, and Boat's key is added later from
  Settings, so it must read credentials when asked, not at start.
- `server.rs:1959`: Boat credentials into `ProviderAccess`; a
  `check_boat_api_key` beside `check_daytona_api_key`.
  `sandbox_access.rs:158`: a `connect_provider` arm and a
  `MissingBoatCredentials` error.
- `handler/runs.rs:1066` and `:1095`: admission requires the key.
  `handler/secrets.rs:48`: validate the key when it is set.
  `petri_runs.rs:150` and `:550`: resources for Boat, and the in-process path.
- `diagnostics.rs:651`: the cloud sandbox probe covers Boat.
- **Desktop.** `handler/sandbox.rs:617` checks the provider's name, and
  `vnc_viewer_url` (`:662`) rewrites every URL's path to `/vnc.html` with
  Daytona's port 6080, which would break Boat's URL. The Daytona driver
  already returns the finished URL, so the server stops rewriting and gates
  on the driver's capability. `SandboxDetails` gains `vnc_supported`, and
  `vnc-panel.tsx:24` reads it in place of `provider === "daytona"`.
- **Preview.** `preview_supported` (`:818`) becomes a capability check, and
  `fabro-cli/src/commands/run/preview.rs:71` stops assuming Daytona's header.
- **`fabro ssh`.** The Boat sandbox offers neither `ssh()` nor a shell
  command. Today `create_ssh_access` starts the sandbox first
  (`handler/sandbox.rs:569`) and only then looks for a way in (`:578`), so
  asking would wake a stopped Boat machine and bill it for an hour to answer
  409. Attach without starting, look at the facets, and answer 409 at once
  when there is neither: "This sandbox has no SSH access; use the terminal on
  the run's Sandbox tab" when it has a pty. This replaces the provider-name
  check for Local at `:559` too. `fabro ssh` already prints the server's
  message and exits non-zero.
- `fabro-tool/src/mcp_route.rs:117` needs no edit: its fallback arm already
  says a sandbox of an unknown kind has no route to the server's host. The
  consequence is in section 8.
- Install: Boat is not offered in the install wizard. It is added from
  Settings.
- Web: `lib/environment-providers.ts`, `routes/settings-sandboxes.tsx`
  (`BUNDLED_PROVIDER_COPY`, with `secretName: "BOAT_API_KEY"`),
  `components/environment-form.tsx`, `components/terminal-view-helpers.ts:38`,
  `routes/repository-setup.tsx:749`, `routes/run-sandbox.tsx` ("Open in
  Boat", the desktop tab), and the "Docker or Daytona" wording in
  `environment-select.tsx` and `automation-form.tsx`.

### 7. Usage and cost

**The driver** exposes inherent methods on its client, `usage(id, since,
until)` (always with `include=peakMemoryBytes,peakCpu,oomKills,deletedAt`),
`metrics(id, range)` and `usage_by_label(key, since, until)`. The driver
trait has no usage facet and this plan adds none upstream.

**Fabro** defines a provider-neutral shape:

```rust
pub struct SandboxUsage {
    pub provider:          SandboxProviderKind,
    pub sandbox_id:        String,
    pub size:              Option<String>,
    pub billed_seconds:    u64,          // as the provider bills them
    pub machine_seconds:   Option<u64>,  // billed / multiplier, exact
    pub cost:              Option<Cost>, // usd_micros, source Provider
    pub peak_cpu:          Option<f32>,
    pub peak_memory_bytes: Option<u64>,
    pub oom_kills:         Option<u32>,
    pub running:           bool,
    pub captured_at:       DateTime<Utc>,
}
```

It is a hand-written type in `fabro-types`, reused by the API through
`with_replacement` with the identity and JSON-parity test `CLAUDE.md` asks
for.

**Storage.** `run_sandbox_usage`, keyed `(run_id, sandbox_id)`, with those
columns and `settled`. A run can have several sandboxes (parallel scopes,
child workflows), while `RunSandbox` holds one instance
(`fabro-types/src/run_sandbox.rs:51`), so the table and not the projection is
the list. Boat answers for a deleted sandbox for only 30 days, so Fabro keeps
its own copy (requirement 7). The rows are deleted with the run.

**Collection.** A supervisor task in the server, modelled on
`server/sandbox_idle.rs`. Every 2 minutes, for each run that is live on Boat
or has an unsettled row:

1. List the run's sandboxes: the ids in Petri's lease ledger (which
   `fabro_petri::prune` already reads, and which still names a deleted
   sandbox) joined with `list(petri.run=<run_id>)`.
2. Fetch each one's usage and upsert its row.
3. Mark a row `settled` when the fetch happened after the sandbox stopped or
   was deleted.

Waking a finished run's sandbox from the Sandbox tab (`start_run_sandbox`)
clears `settled` on the run's rows, so the extra time is counted. When a run
settles, one `usage_by_label("petri.run")` call is compared with the sum of
its rows and a difference is logged: it would mean a sandbox neither the
ledger nor the label list knew.

It runs in the server, not the worker, so it survives worker restarts and
needs no new record kind in the run's event stream.

**API.**

- `RunUsage` gains `sandboxes: [SandboxUsage]` and
  `sandbox_cost: Cost | null`. `RunUsageTotals` stays model-only.
- `GET /api/v1/runs/{id}/sandbox/metrics?range=1h|24h|1w` proxies the live
  series, with 409 when the provider has none.
- `GET /api/v1/sandbox-providers/boat/account` returns `{ ok, can_start,
  active, max_active, plan_hours_remaining, wallet_usd_micros, start_limits,
  next_start_usd_micros, spend_31d: { billed_seconds, cost } }`. The first
  seven come from `/limits`; the spend is the sum of the labelled groups of
  `usage_by_label("petri.run")`, so it is Boat's own figure and includes
  sandboxes Fabro has since deleted.
- `/api/v1/usage` is not changed.

**Web.**

- Run → Usage: a "Sandbox" section under the model tables, one row per
  sandbox with provider, size, billed time, cost, peaks and out-of-memory
  kills, and a "Run total" line that adds model cost and sandbox cost.
- Run → Sandbox: the Resources panel shows the size name, and a small CPU and
  memory chart from the metrics endpoint while the sandbox is up.
- Settings → Sandboxes: the Boat card shows the account state and the 31-day
  spend (requirement 8).

### 8. ACP agents on Boat

With stdin streaming over SSH, an ACP agent runs as it does on Docker. What
is left:

- **The adapter program.** Boat preinstalls the `claude`, `codex`, `opencode`
  and `pi` command lines and Node 24, but not the ACP adapters that are npm
  packages. The repository's bootstrap script (section 9) installs the ones
  the project uses, so the agent's command is on the machine before the
  first stage. Where there is no checkout (detection, a run with no GitHub
  target), `npx -y <package>` as the agent's command works on any plan, at
  the cost of a download per sandbox. `opencode acp` needs no download.
- **Fabro's MCP run tools.** A Boat sandbox has no route to the server's host
  (section 6), so an ACP agent on Boat gets the run tools only when
  `server.api.sandbox_url` is a public address. This is Daytona's situation
  too. Say so in the docs and in the preflight warning. Boat documents SSH
  reverse forwarding (`-R`), which could carry the route for a server with no
  public address; that is a follow-up.
- **Detection** (`acp_agent_detect.rs:163`) builds its own sandbox spec and
  today fails an environment that names no image. For Boat it uses the
  environment's snapshot or `boat-base`, `type: "small"` and a 5-minute
  `ttlSeconds`, so a detection that is abandoned bills for minutes, not an
  hour. It has no checkout and so runs no bootstrap script.
- **Credentials.** The agent's credential reaches it as an explicit
  environment variable on the process, as on other providers; with
  `noEnv: true`, nothing from the Boat account does. This fits
  `docs/plans/acp-user-credentials.md`, which supplies the variable per user.

### 9. Preparing the machine: the repository's bootstrap script

On Docker and Daytona the environment's image holds the tools. A Boat
machine is the same Ubuntu for everyone, so the repository says what to add
(decision 2).

**Where it is configured.** Environments belong to the server, not the
repository: `fabro run` does not send `[environments]` from
`.fabro/project.toml` (`fabro-cli/src/commands/run/create.rs:60`, `:193`),
`pin_workflow_environment_authority` clears `image` from a workflow's layer
(`fabro-server/src/run_intent.rs:317`), and the environments API takes no
file paths (`handler/environments.rs:127`). So the repository holds the
script and the server's environment holds one small setting:

- The script lives in the repository at `.fabro/sandbox/bootstrap.sh`, and is
  read from the checkout inside the sandbox. It is never bundled or inlined,
  so it is always the script of the revision being worked on.
- `EnvironmentImageSettings` gains `bootstrap: Option<BootstrapSettings>`,
  with `{ enabled, path, timeout }`. On a Boat environment the default is
  enabled, `.fabro/sandbox/bootstrap.sh`, 20 minutes: a repository that has
  the file gets it run, and one that does not is unaffected. An admin can
  turn it off or point it at another path in the workspace. Other providers
  refuse the setting; they have images for this.

**When it runs.** In `FabroHooks::scope_acquired`
(`fabro-petri/src/hooks.rs:1841`), after the restore and the checkout. That
hook fires for every scope a run acquires: a fresh run, a resume, a fork
(which arrives marked as resumed, in a brand-new sandbox,
`handler/lineage.rs:341`), and any further sandbox the run creates. So the
rule is not "on a fresh run" but "on a machine that has not been
bootstrapped with this script":

- Fabro runs one wrapper command through the sandbox's exec, as `user`, in
  the workspace, with the environment's `env`. The wrapper computes the
  script's SHA-256, exits at once if `~/.cache/fabro/bootstrap/<sha>` exists,
  otherwise runs `bash <path>` and writes the stamp on success.
- The stamp is Fabro's. The script is not told where it is.
- A resume on the same machine finds the stamp. A fork's new machine does
  not, and is bootstrapped. A machine started from a saved snapshot made
  after bootstrapping finds it, which is how a team on the $100 plan gets
  fast starts from the same script. An edited script has a new hash and runs
  again on a retained machine, so the script must be safe to run twice.
- No file at the path means nothing to do.

**Showing it.** The checkout is not recorded today (`hooks.rs:851` only
logs), and a hook has no stage to attach log lines to, so this needs its own
platform records (read `docs/internal/events-strategy.md` first):
`sandbox.bootstrap.started { sandbox_id, script_sha }`,
`sandbox.bootstrap.output { chunk }` at most once a second while it runs,
and `sandbox.bootstrap.finished { exit_code, duration_ms, skipped }`. Their
consumers: the projection (`fabro-petri/src/projection/platform.rs`), the CLI
(`fabro-cli/src/commands/run/petri_stream.rs`, `run_progress/petri.rs`), and
the web app (`lib/petri-stream.ts`, `lib/run-phases.ts`,
`routes/run-logs.tsx`, `components/run-waterfall.tsx`). The run page shows a
"Bootstrap" row before the first stage with its duration and live output.

A non-zero exit or a timeout returns a `ScopeAcquiredError` carrying the last
lines of output. Petri turns that into a failed scope, which the projection
maps to `workflow_error` today
(`fabro-petri/src/projection/coordinator.rs:237`); map a scope failure that
follows a failed bootstrap record to `sandbox_init_failed`.
(`FailureReason::BootstrapFailed` exists but means a failure before the run
starts, which this is not.)

**What `fabro repo init` writes** (`fabro-scaffold`), for both packs:

- `.fabro/sandbox/bootstrap.sh`, rendered from detection. It starts with
  `set -euo pipefail` and has three parts: system packages (`sudo apt-get
  install -y`, a list to edit); toolchains; and a commented block for ACP
  adapters (`npm install -g <adapter>`). Fabro runs it with `bash`, so it
  needs no executable bit, which the scaffold's writer and the GitHub setup
  path do not set (`render.rs:235`, `fabro-github/src/repositories.rs:599`).
- The toolchain part is a new emitter in `preset.rs`, not the existing
  `commands.toolchain` text, which is wrong for a Boat machine in two ways:
  its Rust installer is guarded by `command -v cargo` (`preset.rs:105`), and
  Boat has a Rust already, so a pinned channel would never be installed; and
  for pip it is `python3 -m venv .venv` (`preset.rs:236`), which belongs to
  the workspace, not the machine. The new emitter installs a pinned Rust
  channel when `rustup toolchain list` lacks it, installs the Node package
  manager and `uv` when missing, and emits nothing that writes into the
  workspace.
- `_shared/setup.fabro` keeps installing dependencies, and its own
  "install if missing" toolchain commands, so the same workflows run
  unchanged on Docker and Daytona.
- The pack's `README.md` and `AGENTS.md` say which is which:
  `sandbox/bootstrap.sh` prepares the machine; `setup.sh` and the setup node
  install the project's dependencies.
- The minimal pack does not run detection today (`init.rs:344`); it runs it
  for this one file.
- Text taken from the repository into the script is quoted with
  `shlex::try_quote`, as `in_root` does for the setup script
  (`render.rs:381`), and names pass `preset::is_safe_name`.
- `fabro repo init` in a repository that already has `.fabro` writes the
  files that are missing and skips the rest, so running it again adds the
  script. After writing, it prints the next step: create a Boat environment
  in Settings → Environments and run with `--environment <id>`.

## Alternatives rejected

- **Ship Boat as a plugin binary only.** No runs: the worker does not launch
  plugins, by design.
- **Add the crate to `lithoscomputer/sandbox-driver`.** That repository is not
  ours, and Fabro, Petri and Pebble must all sit on one revision of it. The
  crate here uses only the public traits and can move upstream unchanged.
- **Add `Boat` as a fourth variant of Petri's enum.** The next provider would
  need the same edit.
- **Carry the provider's name in `SandboxBackend`** (draft 1). It is `Copy`
  and parsed with `FromStr`, which cannot know what the host registered.
- **Use Boat's HTTP command API** for commands. No streaming stdin, so no
  ACP; a 600 s limit; 8 MiB of output.
- **Use the HTTP file API** for files. 5 MiB, and only `/home/user` and
  `/tmp`.
- **A fresh SSH key per process.** If Boat replaces keys, the server opening
  the Sandbox tab would cut off the worker mid-run. A derived key is the same
  in both.
- **Always send `network.inbound = "open"`** (draft 1). It is the default,
  and naming it is refused below the $500 plan.
- **Extend `POST /runs/{id}/ssh` with a public key** so `fabro ssh` works on
  Boat. Whether Boat keeps earlier keys when another is registered is
  undocumented; if it does not, a user's key would cut off the driver in the
  middle of a run. Left out by decision 3. Phase 0 still records the answer
  for later.
- **Leave bootstrapping to a setup node in every workflow.** It works, and a
  repository can do it. But every workflow would have to remember it, and the
  fact that a machine is already prepared belongs to the sandbox, not the
  graph.
- **Have admission insert a visible bootstrap node after `start`** (the
  second review's proposal). It would get live stage logs, timeouts and
  failure handling with no new records, and it is where `run.prepare` went
  when it was removed. But a node after `start` runs once, in the first
  sandbox. A fork starts in the middle of the graph on a new machine, and a
  run can create more than one sandbox; each would need a second mechanism.
  The hook is the one place every new machine passes. The cost is the three
  records and their consumers, which is what makes it visible.
- **Configure the script in `.fabro/project.toml`** (draft 3). `fabro run`
  does not send that file's environments, and the server clears `image` from
  a workflow's settings. The script is the repository's; whether to run it
  is the environment's.
- **Reuse the scaffold's `commands.toolchain` in the script** (draft 3). See
  section 9: it skips a pinned Rust on Boat and creates a workspace `.venv`.
- **A bootstrap script for every provider.** Docker and Daytona have images
  for this; two ways to say the same thing would drift.
- **Add a usage facet to the sandbox driver** now. It is the right home in
  the end, but it changes the driver, its wire protocol and the conformance
  suite in a repository that is not ours.
- **Compute cost in Fabro** from run time and a price table. Boat already
  reports dollars, including its multiplier and plan effects.
- **Take per-run cost only from `GET /usage?groupBy=label:petri.run`.** One
  request for every run, but no per-sandbox size or peaks, a 31-day window,
  and labels that are dropped 30 days after a delete. It is used as a check
  and for the account's spend, not as the record.
- **Put sandbox cost in `/api/v1/usage` and a server-wide page.** That
  endpoint counts since the last restart and the sandbox table is permanent,
  so the two figures would cover different periods; and the page does not
  exist. A server-wide usage page is its own plan.
- **Map `cpu` and `memory` to a size and add no `size` field.** The price and
  the plan limit attach to the size's name.

## Assumptions

Each is a choice the owner should confirm. The four decisions above are not
repeated here.

1. The bootstrap script is run by Fabro whenever a run acquires a Boat
   machine that has not had it, not by a node in the workflow. The second
   review preferred a visible node; Alternatives says why this plan does not.
2. A Boat environment runs `.fabro/sandbox/bootstrap.sh` when the checkout
   has one, with no setting needed. The environment can turn it off.
3. `fabro repo init` always writes the script, for both packs.
4. ACP agents on Boat get Fabro's run tools only with a public
   `server.api.sandbox_url`.
5. There is no server-wide usage page in this plan.
6. The seeded default environments stay Docker and Daytona, and Boat is not
   in the install wizard.
7. `russh` is acceptable as a new dependency (pure Rust, no system OpenSSH).
8. One Boat account per server, from the vault's `BOAT_API_KEY`.

## Changes

| File | Change |
|---|---|
| `lib/components/sandbox-driver-boat/` (new) | `client.rs` (HTTP), `ssh.rs` (key, pool, reconnect), `provider.rs`, `sandbox.rs`, `exec.rs`, `fs.rs`, `pty.rs`, `access.rs`, `sizes.rs`, `usage.rs`, `fake_boat.rs` (test double behind `test-support`), `main.rs` (`serve_stdio`) |
| `Cargo.toml` | The crate; `russh`, `russh-sftp`, `hkdf`; `sandbox-driver-conformance` as a dev-dependency at the pinned revision |
| Petri fork `crates/core/executor-sandbox/src/{backend,routing,lib,fingerprint}.rs`, `crates/fabro/frontend/src/workflow_toml.rs` | `Linked` and `LinkedSandbox`; `build_linked_spec`; `requires_verified_identity`; host-declared provider kinds; `resources.size`, `image.snapshot` and `image.bootstrap` accepted (`:885`, `:959`-`1035`), or `fabro repo init`'s validation rejects them |
| `lib/components/fabro-petri/src/{providers,engine,prune}.rs` | `BoatFactory`, credentials, `SandboxOptions.linked`, `backend()` |
| `lib/foundation/fabro-types/src/sandbox_provider.rs`, `settings/run.rs`, new `sandbox_usage.rs` | `BOAT`; `image.snapshot`; `image.bootstrap`; `resources.size`; `SandboxUsage` |
| `lib/components/fabro-petri/src/hooks.rs`, `projection/{platform,coordinator}.rs`; `lib/components/fabro-store/src/platform_records.rs` | Run the bootstrap in `scope_acquired`; the stamp; the three `sandbox.bootstrap.*` records and their fold; the failure reason |
| `lib/apps/fabro-cli/src/commands/run/petri_stream.rs`, `run_progress/petri.rs`; `apps/fabro-web/app/lib/{petri-stream,run-phases}.ts`, `routes/run-logs.tsx`, `components/run-waterfall.tsx` | Show the bootstrap and its output |
| `lib/components/fabro-scaffold/packs/*/dot-fabro/sandbox/bootstrap.sh` (new), `packs/sdlc/{AGENTS.md,dot-fabro/README.md}`, `src/{render,preset}.rs`; `lib/apps/fabro-cli/src/commands/repo/init.rs` | The script and its emitter; detection for the minimal pack; the next-step line |
| `lib/apps/fabro-server/src/server/handler/environments.rs`, `run_intent.rs` | `size`, `snapshot` and `bootstrap` in the environments API; which of them a workflow may set (`resources` passes through today, `image` does not) |
| `lib/foundation/fabro-static/src/{env_vars,secret_registry}.rs` | Boat variables and secret |
| `lib/foundation/fabro-config/src/layers/environment.rs`, `resolve/environment.rs` | `size`, `snapshot`, `bootstrap`; Boat validation |
| `lib/components/fabro-environment/src/store.rs`, `lib/components/fabro-install/src/lib.rs` | The new `BundledProvider` arm |
| `lib/foundation/fabro-db/migrations/2026122306_run_sandbox_usage.sql` | New table |
| `lib/apps/fabro-server/src/{sandbox_access,server,spawn_env,diagnostics,run_manifest}.rs` | Section 6; preflight |
| `lib/apps/fabro-server/src/server/sandbox_usage.rs` (new) | The store and the supervisor task |
| `lib/apps/fabro-server/src/server/handler/{runs,secrets,sandbox,usage}.rs`, new `sandbox_providers.rs` | Admission, key check, capability gates, `vnc_supported`, the `ssh` message, usage fields, sizes, account, metrics |
| `lib/apps/fabro-server/src/server/petri_runs.rs`, `lib/apps/fabro-server/src/acp_agent_detect.rs` | Linked options for Boat; detection on Boat |
| `lib/apps/fabro-cli/src/commands/run/{petri_worker,preview}.rs` | Vault key; preview header |
| `docs/public/api-reference/fabro-api.yaml`, `lib/foundation/fabro-api` (`build.rs` and its tests), `lib/packages/fabro-api-client` | Schemas and paths; `with_replacement` for `SandboxUsage`; regenerate |
| `apps/fabro-web/app/lib/environment-providers.ts`, `routes/settings-sandboxes.tsx`, `components/{environment-form,automation-form}.tsx`, `components/terminal-view-helpers.ts`, `components/projects/environment-select.tsx`, `routes/{repository-setup,run-sandbox,run-usage}.tsx`, `routes/run-sandbox/vnc-panel.tsx` | Provider, size picker, snapshot and bootstrap fields, the bootstrap line in the timeline, account card, sandbox usage, metrics chart, desktop gate |
| `docs/public/integrations/boat.mdx` (new), `docs.json`, `execution/environments.mdx`, `administration/{sandboxing,security,server-configuration}.mdx`, `agents/acp-sandbox-image.mdx`, `CLAUDE.md` | Docs |

## Steps

Phases 0 to 2 are the first milestone: a run works on Boat and the server can
reach its sandbox. Phases 3 to 5 are the second.

**Phase 0: check the API (no Fabro code)**

1. With a Boat key on the $20 plan, script the calls this plan relies on and
   record the real responses as fixtures. Where one differs from the docs,
   correct this plan before building. To settle:
   - create with labels, `noEnv`, an idempotency key and no `network` field;
   - whether `POST .../sshkey` with a second key keeps the first (the derived
     key does not depend on the answer; it is recorded for a later
     `fabro ssh`);
   - the host key after a resume inside 10 minutes and after it;
   - a command with streamed stdin over SSH, idle past 10 minutes with
     keep-alives; more than 10 channels at once;
   - `setsid` and a group signal from a second channel against a process
     that ignores SIGTERM;
   - SFTP outside `/home/user`;
   - `usage` with `include`, `metrics`, `/limits?include=features`,
     `usage?groupBy=label:petri.run`, and usage after a delete;
   - `host` with `localhost: true`; `desktop?vnc=1` while provisioning;
   - whether `SnapshotId` accepts `boat-base`.

**Phase 1: the driver**

2. HTTP client and `fake_boat` built from the fixtures.
3. SSH transport: derived key, pin, pool, keep-alive, reconnect, exec,
   streamed stdin, process-group signals, pty, SFTP.
4. `SandboxProvider` and `Sandbox`, with capabilities declared honestly,
   `exec.environment` included.
5. Pass `sandbox-driver-conformance` against `fake_boat`, and against the
   live API behind `live("BOAT_API_KEY")`.

**Phase 2: runs and server access**

6. `image.snapshot`, `image.bootstrap` and `resources.size` in settings,
   config and validation.
7. Petri fork: the linked backend, the identity rule, host-declared kinds.
   Bump the fork.
8. `BoatFactory`, credentials, and the wiring in section 6.
9. A `boat_` variant in the `sandbox_tests!` macro
   (`fabro-cli/tests/it/workflow/mod.rs:188`). A run with a command stage, an
   API-agent stage and a checkpoint passes on Boat, and deleting the run
   deletes the sandbox.
10. The bootstrap hook, its stamp and its records, with their consumers; the
    preflight warning for a script with no checkout; the scaffold's script. A
    fixture repository made with `fabro repo init --pack sdlc --yes` and
    pushed to GitHub runs a workflow on a `default` Boat machine whose first
    command checks that the tools the script installs are there.
11. Server-side access: sandbox tab, Run Files, terminal, `cp`, preview,
    desktop, with the capability-based gates; `fabro ssh` answered without
    starting the sandbox.

**Phase 3: ACP**

12. An ACP agent stage, Ask Fabro and detection on Boat, against the scripted
    agent and then one real agent whose adapter the bootstrap script
    installed.

**Phase 4: sizes in the UI**

13. The sizes endpoint, the form's picker and snapshot field, the preflight
    checks.

**Phase 5: usage and cost**

14. Driver `usage`, `metrics`, `usage_by_label`. `SandboxUsage`, the table and
    the supervisor task.
15. `RunUsage.sandboxes`, the metrics endpoint, the account endpoint.
16. Web: Usage tab section, sandbox tab chart, settings card.

**Phase 6: docs**

17. The Boat page and the edits listed above; changelog.

## Tests

| Acceptance criterion | Test |
|---|---|
| 1: a run works on Boat | `fabro-cli/tests/it/workflow`: `boat_` variants, live only. `fabro-petri/tests/boat.rs` against `fake_boat`: the create request carries `type`, `labels.petri.run`, `noEnv: true`, a bounded `ttlSeconds`, an idempotency key and no `network`; a retried create makes one sandbox; the workspace is `/home/user/workspace` |
| 1: delete and resume | Driver: delete sends the confirm header and waits for the operation; `start` after `stop` registers the key again and pins the host key returned, same or new. Server: deleting a run with a Boat sandbox calls the provider with the vault's key |
| 1: the right account | Petri fork: a Boat provider with no identity in its health report is refused; a changed identity changes the fingerprint |
| 2: API-agent stages | Driver conformance for `exec`, `exec_stop`, `exec_streaming`, `fs`, `search`, and `environment`. Live: an API-agent stage edits and reads a file |
| 3: ACP | Driver: `spawn_stdio` round-trips binary lines both ways, with the environment set and stdin untouched; an idle stream survives past the keep-alive interval under `tokio::time::pause()`; 12 channels at once succeed. Worker and server attached to one sandbox at once (fake, and live). `fabro-acp` transport test over the fake. Live: a scripted ACP agent stage, an Ask Fabro turn and a detection, which creates a `small` sandbox with a 300 s limit |
| 4: server features | `sandbox_access.rs` unit tests for the Boat arm and the missing-key error. `handler/sandbox.rs`: desktop and preview follow capabilities, Daytona's URL is unchanged, Boat's URL is passed through unrewritten, `provisioning` is polled. `fabro preview --open` on Boat. A key added in Settings makes `/api/v1/sandboxes` list Boat without a restart. Live: terminal, and `cp` of a file larger than 5 MiB |
| 4: `fabro ssh` | For a stopped Boat sandbox the handler answers 409 with the message and the provider sees no start call; Docker and Daytona are unchanged; Local gets the same answer through the same check |
| 5: sizes | `resolve/environment.rs`: each size accepted on Boat; an unknown name refused; `size` and `snapshot` refused on Docker; an image refused on Boat; `cpu = 6` picks `large` with a note; a too-large `disk` refused. Sizes endpoint: prices from a faked `/limits`, `xlarge` exactly $0.200000, an unavailable size with its reason. Web: the picker renders and disables. Preflight refuses an unavailable size |
| 6: live usage | Supervisor with a fake source: a live run's two sandboxes each get a row on every tick. Web `run-usage`: the Sandbox section renders size, time, cost and peaks. Metrics endpoint, including the 409 |
| 7: usage outlives the sandbox | Supervisor: a stopped sandbox gets one more fetch and settles; a sandbox woken by `start_run_sandbox` is unsettled and counted again; a sandbox deleted between ticks is still found through the ledger; `GET /runs/{id}/usage` serves stored rows when the provider answers 404 |
| 8: account state | Server test over faked `/limits` and `usage_by_label`; web test for the card |
| 9: lost sandboxes stop | Driver: `ttlSeconds` is never null and never above the account's cap (2 h on a trial fixture); the keep-alive sends `extendOnly` |
| 10: no account secrets | The create-request test asserts `noEnv: true` and no `environment` |
| 11: plan gating | Driver: `AllowAll` sends no `network`; `Block` sends `deny` and `describe()` reports blocked. Preflight on a $20 fixture refuses `Block`, a snapshot and `large`, each with Boat's reason. A 429 for the trial compute cap is not retried |
| 12: bootstrap | `fabro-petri` hook tests against the fake: the script runs after the checkout with the environment's `env`; a resume on the same machine skips it; a fork's new machine runs it; a second sandbox in one run runs it; an edited script runs again; no file means no records. A non-zero exit and a timeout fail the run with `sandbox_init_failed` and the output's tail. The three records are written, folded and rendered by the CLI and the web timeline. Config and API: the setting is refused on Docker and Daytona. Scaffold: snapshot tests of the script for the Rust (pinned and unpinned), Node, Python (pip and uv) and generic profiles; the pinned Rust test asserts no `command -v cargo` guard and the pip test asserts no `.venv`; a directory name with shell metacharacters is quoted; both packs write the file; a second `init` adds it to an existing `.fabro`. Live: the fixture run of step 10 |
| No regression | Existing Docker and Daytona tests pass; `cargo build --workspace` without `test-support` does not link `fake_boat` |

## Risks

- **The plan rests on documentation, not on a live account.** Phase 0 exists
  to find the differences first. The docs contradict themselves on the host
  key after a resume, and are silent on whether keys accumulate, on regions,
  and on whether a `detached` process outlives a resume.
- **SSH must be reachable** from the Fabro server and worker to Boat's public
  addresses, on port 22 or one Boat chooses. A server behind an egress
  firewall that allows only 443 cannot use Boat. `health()` cannot test this,
  since no machine exists yet; the first connection's error must say it
  plainly, and the docs must too.
- **The SSH transport is the largest piece of new code**: a pool, reconnect,
  process groups, and SFTP built up to the driver's filesystem contract. The
  conformance suite is the bar, run against the live API before phase 2.
- **A derived key is only as secret as the API key.** Whoever holds the API
  key can already do everything to the account, so nothing is lost; but the
  key must not be logged, and rotating `BOAT_API_KEY` changes it, which the
  reconnect path handles by registering again.
- **Disk kept only 14 days after a stop.** A run resumed later than that has
  no workspace. Fabro's resume already requires the retained workspace; the
  error for Boat's `snapshot_data_expired` says what happened.
- **Start limits.** A parallel workflow can exceed the smallest plan's starts
  per minute. The driver waits on `Retry-After`; preflight warns from
  `/limits`. Extra starts can cost money where the account enables them; the
  account card shows the next start's price when it is not zero.
- **Cost surprises.** A forgotten sandbox bills until its time runs out. The
  bounded `ttlSeconds`, the idle stop and the delete on run removal contain
  it; the run's Usage tab and the account card make it visible.
- **Three repositories move together.** The Petri fork change must be pinned
  in the same Fabro pull request that first uses it, and the driver crate
  must build against the one `sandbox-driver` revision that Petri and Pebble
  use.
- **No Docker image.** A team whose environment is defined as an image must
  restate it as a bootstrap script. The scaffold's script covers toolchains
  it can detect; system packages are the team's to list.
- **Bootstrap time on every new sandbox.** A plain machine pays the install
  on each run (minutes for a Rust toolchain). The stamp and a saved snapshot
  remove it on the $100 plan; on the $20 plan it is the price. The timeline
  shows its duration so it is seen.
- **The bootstrap is outside the graph.** `run.prepare` was removed so that
  setup would be visible as stages. This puts a step back outside the graph,
  for the reason Alternatives gives, and pays for it with three new record
  kinds and seven consumers. If the records prove heavy, the fallback is the
  inserted node for fresh runs plus the hook for forks.
- **The stamp is keyed on the script alone.** A version the script reads
  from another file (`rust-toolchain.toml`) can change without the script
  changing. The scaffold writes pinned versions into the script; the docs
  say to keep them there, or to read them in a way that is safe to rerun.
- **Building Fabro itself needs more than a `default` machine.** This
  repository's checks want `large` or `xlarge`, which need the $100 plan.
- **The script runs with `sudo` and is the repository's.** That is the same
  trust as a command stage in the same sandbox, and nothing of the Boat
  account is on the machine (`noEnv`).

## Review

Draft 1 was reviewed by Gemini 4 Neon on 2026-12-22. Its claims were checked
against the code and against Boat's docs before being taken.

Taken:

- Petri's `SandboxBackend` is `Copy` with `FromStr`, and `SandboxOptions` has
  nowhere to put a linked provider's source, resources or timers. Section 4
  is now specific, and keeps the enum as it is.
- Only Daytona must prove which account it is talking to; Boat needs the same.
- Environments have no snapshot field, and the driver has no "plain machine"
  source. Both are now defined.
- Petri reads the sandbox's environment at acquire; the capability was
  missing from draft 1.
- The SSH design: environment through stdin would have corrupted ACP's
  stream; signals; the ten-session limit; two processes each registering a
  key; keep-alives. The Daytona driver passes environment on the command
  line, not as draft 1 claimed.
- `fabro ssh` cannot work through the current API. It is left out (owner
  decision 3).
- Naming `network.inbound` fails below the $500 plan; saved snapshots need
  $100; the auto-stop cap is 2 hours on a trial.
- The usage response has no wall-clock field and returns peaks only on
  request; `xlarge` is 50/9, not 5.556.
- A run can have several sandboxes; a sandbox woken after the run would have
  been missed; the web app has no server-wide usage page and `/api/v1/usage`
  is in memory. Requirement 8 of draft 1 is gone.
- The desktop handler rewrites URLs in Daytona's shape.
- Missing wiring: the delete path's credentials, the sandbox inventory, the
  in-process run path, four exhaustive matches, three web files, and the
  `with_replacement` test.
- ACP on Boat: the run tools need a public server address; the adapters are
  not preinstalled; detection needs a small, short-lived sandbox.
- `mcp_route.rs` needs no edit; `health()` cannot open SSH; the driver crate
  must not depend on `fabro-workflow`; sizes and snapshots are needed before
  the Petri work, not after.

Changed from the reviewer's proposal:

- A non-`Copy` `Linked(kind)` variant. A unit variant with the kind in the
  options changes fewer call sites.
- A connection-pool-plus-fresh-keys design. A derived key works whether Boat
  appends keys or replaces them.
- An environment file under `/dev/shm` for every command. Environment on the
  command line matches the Daytona driver; the file is kept for oversized
  environments only.

The reviewer's open questions were answered by the owner on 2026-12-22 (see
Owner decisions).

Section 9 and the `fabro ssh` change were reviewed by Gemini 4 Neon on
2026-12-22, and its claims checked against the code. Taken:

- Environments are the server's. `.fabro/project.toml` environments are not
  sent by `fabro run`, a workflow's `image` is cleared, and the API takes no
  paths. The script stays in the repository; the setting moved to the
  server's environment, and `--sandbox boat` is gone.
- The hook fires for every scope, and a fork is a resumed run on a new
  machine. The rule is now the stamp, not "a fresh run".
- The checkout writes no record and a hook cannot write stage logs, so the
  bootstrap has its own records, with every consumer listed.
- A hook failure surfaces as `workflow_error`, and `bootstrap_failed` means
  something else.
- The scaffold's toolchain text is wrong for Boat (a pinned Rust is skipped,
  pip's is a workspace venv), the writer sets no executable bit, the
  safe-name guard was misdescribed, `--force` is not per file, and the
  minimal pack runs no detection.
- `POST /runs/{id}/ssh` starts the sandbox before it knows there is no way
  in.
- The live tests as written could not run, and three paths in Changes were
  wrong.

Not taken: replacing the hook with a bootstrap node inserted after `start`.
See Alternatives and Assumption 1.

## Deviations

Recorded during implementation, in the order they came up.

### Phase 0 was skipped

No Boat account was available, and creating sandboxes bills the owner, so
the live API was never called. `fake_boat` was built from the shapes in
Boat's published OpenAPI document (`/openapi/boat-v1.yaml`) and the guides,
not from recorded responses. The driver handles each undocumented behaviour
either way, and `fake_boat` can play each side. Still to settle against a
live account (`cargo nextest run -p sandbox-driver-boat --profile e2e
--run-ignored only` with `BOAT_API_KEY` set runs the conformance battery
live):

- create with labels, `noEnv`, an `Idempotency-Key` and no `network`: that
  a retried create with the same key returns the same sandbox, and that a
  label key containing `/` (`sandbox-driver/working-directory`) is accepted;
- whether a second `POST .../sshkey` keeps the first key. The docs say a key
  "stays in `~/.ssh/authorized_keys`" across stop, resume and fork, which
  suggests keys accumulate. The derived key does not depend on it
  (`fake_boat` has `KeyMode::Append` and `Replace`; both are tested);
- the host key after a resume inside 10 minutes and after it. The docs say
  every resume has a new host key; the driver registers again and pins
  whatever comes back, and both cases are tested against the fake;
- whether `sshEndpoint` is set (it is documented only for machines with no
  public IPv4) and that the user is `user`;
- `sandbox_restoring` and `sandbox_securing` answers from `sshkey` in the
  first seconds of a start: the driver retries connecting for 90 seconds and
  asks for the endpoint again each round, but which status code they come
  with is not documented;
- a command with streamed stdin idle past 10 minutes with keep-alives (30 s,
  4 missed allowed), and more than 10 channels at once (8 per connection);
- `setsid` on Boat's image and a group signal from a second channel against
  a process that ignores SIGTERM;
- SFTP outside `/home/user`, and SFTP's `posix-rename` extension;
- whether an SSH session sees the variables of Boat's `env` (the driver
  never sends `env`; see below);
- `POST .../host` with `localhost: true`, and `desktop?vnc=1` while
  provisioning;
- whether `boat-base` is a valid id for Boat to ignore (the driver never
  sends it: it means no `from`);
- `usage` with `include`, `metrics`, `usage?groupBy=label:petri.run` and
  usage after a delete (phase 5);
- the exact error codes used for a missing sandbox (`404`; the driver reads
  only the status) and for a stopped one (`409`).

### Phase 1

- **`fake_boat` landed with step 4, not step 2.** Its machines are SSH and
  SFTP servers (russh's server side, in test-support code), and it hands out
  a ready provider, so it needs the transport and the provider first.
- **Health also calls `GET /me`.** `/limits` carries a `teamId` only for an
  organization's wallet and no user id at all. Health returns
  `team:<teamId>` when there is one, else `user:<login>` from `/me`. It
  still never opens SSH and never starts a machine.
- **The sandbox's environment is a file, not Boat's `env`.** `SandboxSpec.env`
  is written at create to `$HOME/.sandbox-driver-boat/env` (mode `0600`,
  NUL-separated) over SFTP, and every command's wrapper loads it. Boat's
  API returns only variable names, so an `attach` from another process
  could not recover the values, and `noEnv: true` keeps Boat's own
  variables out. Per-command environment is still on the command line, as
  planned.
- **The working directory is recorded in a label.** With no `cwd`, the
  driver makes `$HOME/workspace` (`/home/user/workspace` on Boat) and
  records the resolved path in the label `sandbox-driver/working-directory`,
  so `attach` finds it; a missing label means `/home/user/workspace`. It
  takes one of Boat's 20 label slots, and `set_labels` keeps it.
- **The idempotency key comes from `provider_config.idempotency_key`.** The
  driver cannot derive the run and scope itself. Phase 2 passes them;
  without one the driver makes a random key per call.
- **The size key is `provider_config.type`** as section 5 says, with `size`
  accepted as an alias. With no size and no CPU or memory the size is
  `default`.
- **Delete waits at most 2 minutes** for the deletion operation, then
  returns: Boat drops the sandbox from every list as soon as the operation
  exists.
- **Registering after a start is lazy.** `start()` forgets the endpoint and
  every connection; the next command registers the key and pins the host
  key Boat returns. When a connection cannot be made, the driver also asks
  Boat for the endpoint again, because a resumed sandbox may be on a new
  machine with a new address.
- **Network modes on update.** Boat's modes are `open`, `deny`, `allow` and
  `environment`. On create an open or default policy sends no `network`, as
  planned; `update_network` sends `open` for `AllowAll` and `environment`
  for the provider default.
- **No separate `access.rs`.** Preview URLs and VNC are on the handle in
  `sandbox.rs`. `usage.rs` belongs to phase 5.
- **Preview URLs in the fake.** The conformance battery tests reachability
  only for a URL on this computer, so `fake_boat` answers
  `http://127.0.0.1:<port>/` by default. A driver test switches it to
  Boat's own `https://...?_token=` shape and checks the URL is passed
  through with no headers.
- **The keep-alive test** connects in real time and then pauses Tokio's
  clock for fifteen minutes, because SSH's handshake cannot run under a
  paused clock.
- **`Cargo.lock`**: russh 0.66 (with the `aws-lc-rs` backend, no default
  features) and russh-sftp 4 bring 52 new packages and raise 27 existing
  ones to the versions they need, among them tokio 1.49 to 1.55, bytes
  1.11 to 1.12, serde 1.0.228 to 1.0.230 and libc 0.2.182 to 0.2.192.
- **nextest**: the crate's conformance binary gets 2 minutes and the driver
  binary 30 seconds. Both run in a `boat-fake` test group of one thread:
  the fake's machines are this computer, and the conformance services
  check, which uses a fixed port and times a process's exit, failed once
  while the driver tests ran beside it.

### Phase 2

- **Step 6, the size table is kept twice.** `fabro-config` validates sizes,
  and cannot depend on the driver without bringing russh into every crate
  that reads settings. `fabro_types::boat_size` holds names, shapes and the
  smallest-fit rule; the driver keeps its own table with prices, and
  `sandbox-driver-boat/tests/sizes.rs` fails if the two differ. Memory and
  disk are compared in binary gigabytes on both sides, so `8GB` and `8GiB`
  both fit `default`.
- **A fitted size is not written back.** With `cpu = 6` and no `size`, the
  settings keep `size` empty; `choose_boat_size` says `large` and
  `fitted: true`, for preflight to report (phase 4). The stored environment
  stays as the admin wrote it.
- **`bootstrap` in settings.** An `[image.bootstrap]` table fills the fields
  it leaves out from the defaults. `EnvironmentSettings::bootstrap()` (and
  the same on `RunEnvironmentSettings`) gives what Fabro runs: on Boat the
  table or the defaults, on any other provider nothing, and nothing when
  `enabled = false`. The path must be relative and stay inside the
  workspace; the timeout must be above zero.
- **Every provider but Boat refuses `size`, `snapshot` and `bootstrap`**,
  plugin providers included: nothing would pass them on.
- **`BOAT` before `BundledProvider::Boat`.** Step 6 adds the
  `SandboxProviderKind::BOAT` constant for validation; `boat` is still a
  plugin kind until step 8 makes it bundled.
- **Storage.** Migration `2026122201_environment_boat_settings.sql` (renamed
  `2026122305_…` at the merge with the ACP branches) adds
  `image_snapshot`, `image_bootstrap_{enabled,path,timeout}` and
  `resources_size` to `environments`. The API's `EnvironmentImageSettings`
  gains optional `snapshot` and `bootstrap`, and
  `EnvironmentResourcesSettings` optional `size`.
- **Variables.** `{{ vars.* }}` is substituted in `image.snapshot` and the
  bootstrap path, as it is in `image.docker`.
- **Step 7, how the host declares kinds.** The Fabro frontend reads the
  host's extra kinds from the compile input `fabro.sandbox_provider_kinds`
  (a JSON array, or a comma- or space-separated string), which
  `fabro-petri/src/check.rs` sets to `["boat"]`. Any declared kind lowers to
  the `linked` backend (`attractor/frontend` `lower/settings.rs` maps every
  kind but `local`, `docker` and `daytona` to `"linked"`). A Docker image on
  a linked kind warns as ignored; resources are read for Daytona and linked
  kinds.
- **Step 7, the kind is checked when a scope is acquired**, not when the
  router is built: `ProviderRegistrations::get` refuses a `Linked` backend
  with no `SandboxOptions::linked` and an unregistered kind with the
  existing "no provider registered" error. The router has no options at
  build time to check against.
- **Step 7, the identity rule.** `ProviderFactory::requires_verified_identity()`
  defaults to the old rule (Daytona only) so plugin factories are unchanged;
  `BoatFactory` answers `true`. `fingerprint::verified` takes the answer as
  a parameter.
- **Step 7, the fork commit.** Petri's change is commit `5d657f1e` on
  `fabro/boat-sandbox-provider` in the worktree
  `/Users/matt/Projects/DC/petri-boat-sandbox-provider`, not pushed. Fabro
  builds against it through a `[patch."https://github.com/mchkennedy/petri.git"]`
  section with local paths, in its own commit marked "Temporary:". Bumping
  the pin needs the branch pushed and merged into the fork's `main`, then the
  patch section removed.
- **Step 8, `prune.rs` needed no change.** Petri prunes a run's leases by
  the kind each lease recorded, so a Boat run is pruned with only the Boat
  credentials in `SandboxProviderConfig`.
  `fabro-petri/tests/boat.rs::deleting_a_boat_run_deletes_its_machine_with_the_vaults_key`
  runs a run on the fake and prunes it.
- **Step 8, the auto-stop.** Boat's `ttlSeconds` is a deadline counted from
  the start, not an idle timer, and nothing in Petri calls
  `refresh_activity` during a run. So: the create sends the environment's
  `lifecycle.auto_stop` (passed as `RunRequest.auto_stop` into the linked
  spec's `timers.ttl`), else Boat's default hour, never the account's cap
  (30 days on a paid plan); and the driver's handle runs its own keep-alive
  from create, `start` and the first `exec()`, sending `PATCH` with
  `extendOnly` every third of the auto-stop (at least 30 seconds apart). It
  stops on `stop`, `delete` and drop, so a worker that dies leaves the
  deadline to stop the machine. The plan's "the run's timeout plus a
  margin" is not used: the run has no timeout that reaches `fabro-petri`,
  and the keep-alive makes it unnecessary. `run_manifest.rs` no longer warns
  that Boat ignores `lifecycle.auto_stop`.
- **Step 8, the idempotency key is per create call, not per run and scope.**
  Petri builds the linked spec per scope and Fabro cannot name the scope in
  `provider_config`. The driver makes one key per `create` and keeps it
  across its own retries, and it now also retries a start whose answer was
  lost (no answer, an unreadable one, `502`, `504`, or a `503` other than
  `no_ready_machine`) under that key. A Petri-level retry of a whole acquire
  would make a second machine; Petri records a lease for each, so deleting
  the run deletes both.
- **Step 8, the inventory reads the vault when asked.** `SandboxInventory`
  gained `Connection::OnDemand`: a loader reads `BOAT_API_KEY` on every
  listing, connects again when the key changes, and lists nothing (with no
  error) while there is none. Boat comes after Daytona in the inventory, in
  the bundled order.
- **Step 8, Boat is enabled by default** like the other bundled kinds; with
  no key it lists nothing and a run on it is refused at admission with
  "add BOAT_API_KEY". The install wizard does not offer it; `fabro-install`
  skips it.
- **Step 8, setting `BOAT_API_KEY` calls Boat.** `POST /api/v1/secrets`
  checks the key through the driver's health report (`/limits` and `/me`)
  and answers `422 boat credential validation failed: ...` when Boat
  refuses it or cannot be reached, as it does for Daytona.
- **Step 8, diagnostics.** The "Cloud Sandbox" check probes Boat when a key
  is set: a refused key fails the check; an accepted one passes it when
  Daytona is not configured and adds a line when it is.
- **Step 8, the REST request type.** `EnvironmentApiImageSettings` (what
  create and replace accept) gained the optional `snapshot` and `bootstrap`
  that the handler already read; step 6 had added them only to the response
  type.
- **Step 8, web.** `BOAT_PROVIDER` is a bundled kind; Settings > Sandboxes
  shows Boat with `BOAT_API_KEY`. The environment form shows a Snapshot
  field instead of the image source for Boat, sends no image, and keeps a
  loaded environment's bootstrap settings and size when saving; the size
  picker and bootstrap fields are phase 4. "Docker or Daytona" reads
  "Docker, Daytona or Boat" except in the install wizard. The terminal's
  SSH button stays hidden for Boat. The sandbox tab ("Open in Boat", the
  desktop tab) is step 11.
- **Step 9, the scenarios run only with `--run-ignored`.** The `boat_`
  variants of `sandbox_tests!` are `live("BOAT_API_KEY")`, so a plain
  `cargo nextest run` lists none of them. Each makes its own isolated server,
  adds the key and a `boat` environment (size small, auto-stop 20 minutes)
  through the API, runs the scenario, deletes every run with `force=true`,
  and then lists Boat sandboxes by the `petri.run` label and fails on any
  left, even when the scenario itself failed. Not run (no account).
- **Step 10, the records name the workspace, not the sandbox.**
  `sandbox.bootstrap.started` carries `{workspace, path, script_sha}`,
  `output` carries `{workspace, chunk}`, and `finished` carries
  `{workspace, exit_code, duration_ms, skipped, timed_out, failure}`. The
  hook knows the workspace it acquired, not a sandbox id, and the workspace
  is what a run's records already key on. `failure` holds the message the
  run fails with (the last 20 lines of output), so readers need not join the
  output chunks.
- **Step 10, how the script runs.** It is two `ExecEnv::spawn` calls, not
  one wrapper. A probe computes the script's SHA-256 and answers `absent`,
  `stamped <sha>` or `pending <sha>` (`sha256sum`, or `shasum -a 256`). Only
  `pending` runs the script, with `bash -- <path>`, as `ProcessSpec` with
  line output and the timeout. The stamp
  (`$HOME/.cache/fabro/bootstrap/<sha>`) is written by the run command after
  a zero exit. A stamped machine still writes `started` and `finished
  {skipped: true}`, so the timeline says it was skipped; an absent script
  writes nothing. The environment's `env` reaches the script the way it
  reaches every command: through the driver's env for the sandbox, not an
  argument of the hook's.
- **Step 10, the run fails as `sandbox_init_failed`** through the
  projection: `FoldState` keeps the first failed bootstrap, and `conclude`
  turns a `workflow_error` that follows it into `sandbox_init_failed` with
  the bootstrap's failure as the message. `finished_run_result` and the
  engine's own outcome are unchanged; only the projected run says
  `sandbox_init_failed`. `RunProjection` gained no bootstrap field: the CLI
  and the web app read the records from the stream.
- **Step 10, the tests use snapshots, not resume and fork.** `fake_boat`
  gained saved snapshots (`FakeBoat::save_snapshot`; a create from an
  unknown one answers 404 `snapshot_not_found`, as Boat does). The hook
  tests start a machine from a snapshot that has the script, with or
  without the stamp, which covers what a resume on the same machine and a
  fork's new machine test: stamped skips, unstamped runs, an edited script
  runs again. A resume, a fork and a second sandbox in one run go through
  the same `scope_acquired` call and were not tested separately.
- **Step 10, web.** The bootstrap is a phase (`kind: "bootstrap"`) after
  Initializing in the run's waterfall, with its outcome, coloured coral when
  it failed, and the last 20 lines of output (or the failure) in its
  popover, updated as the stream is. Its lines are in the run's log as
  stage lines labelled `bootstrap`.
- **Step 10, the scaffold.** `preset::bootstrap_toolchain` emits fixed text
  per ecosystem. The only repository text in the script is an ecosystem's
  root and pinned version, in comment headings, with control characters
  replaced and the root shell-quoted. The Go line reinstalls when
  `go.mod` pins a version the machine lacks. `just` comes from apt; `make`
  from `build-essential` in the package list. The ACP block is a commented
  `npm install -g <adapter>` with no package names, since the repository
  has no list of adapters to take them from. `fabro repo init --pack
  minimal` in an initialized project now writes the files that are missing
  (it used to refuse), and refuses only when every file exists. Both packs
  print the Boat next step. The server's project setup renders the same
  files, so it writes the script too.
- **Step 10, no fixture repository run.** The live part of step 10 (a
  repository made with `fabro repo init --pack sdlc --yes`, pushed to
  GitHub, run on a `default` Boat machine) needs a Boat account and a
  GitHub repository; it was not done.
- **Step 11, the desktop gate attaches first.** `POST .../sandbox/vnc`
  attaches to the sandbox (which starts nothing) and answers 501 when the
  driver has no `vnc()` facet, then reads it as before. The server no
  longer rewrites the viewer URL: the pinned Daytona driver already returns
  `/vnc.html?...&autoconnect=true&resize=scale` (`sandbox-driver-daytona`
  `access.rs:168`), so its URL is unchanged, and Boat's passes through. The
  response's `port` is still 6080 for every provider; it is a display field.
- **Step 11, "preview supported" means signed preview URLs.** A service
  is previewable when the driver declares `access.signed_preview_urls`
  (URLs that open from anywhere), within Daytona's 3000 to 9999 on Daytona.
  `access.preview_urls` alone would have turned Docker's localhost port
  forwards on in the web app, which they were not.
- **Step 11, `fabro ssh`.** The handler attaches without starting and
  answers 409 when the driver has neither `ssh()` nor `shell_command()`,
  or when the sandbox is a host directory (`Isolation::None`, which has a
  shell command but nothing to reach): Boat's message points at the
  terminal; Local keeps its old message. `fabro preview` needed no change:
  it prints Daytona's curl line only when the server returns a token, and
  Boat's URL carries its own.
- **Step 11, "Open in Boat" has no URL yet.** The web app labels the link
  by provider ("Open in Boat"), but it shows only when the driver sets
  `web_url`, and Boat's documentation gives no dashboard URL for a sandbox,
  so the Boat driver sets none. Open point for a live account.
- **Step 11, web.** The VNC tab and panel read `vnc_supported` from the
  sandbox details (the tab shows while they load, the panel asks nothing
  until they do).

### Phase 3

- **Step 12, detection on Boat** uses the environment's snapshot or
  `boat-base`, `type: "small"` whatever the environment's size, a
  5-minute `ttlSeconds`, and the `fabro.purpose` label. Tested against
  `fake_boat` with the scripted agent: it answers over the machine's SSH
  and the machine is deleted afterwards, on success and on failure.
  `fabro-server` gained `sandbox-driver-boat` as a normal dependency for
  `BASE_SNAPSHOT`, beside the existing `test-support` dev-dependency.
- **Step 12, the ACP agent stage** is tested in `fabro-petri/tests/boat.rs`
  with the scripted agent as `[run.agent.acp]`: the node's prompt reaches
  it and it runs in the machine's workspace. Ask Fabro has no
  provider-specific code; it reaches the run's sandbox through
  `sandbox_access` and the same `SandboxTransport` the detection test
  drives over Boat, so no separate Ask Fabro handler test on Boat was
  written.
- **Step 12, the preflight warning** about the run tools: a Boat run whose
  default backend is ACP with `fabro_tools` on, on a server with no
  `server.api.sandbox_url`, gets an "Environment Capabilities" warning. A
  workflow that names ACP only on some nodes is not detected; the stage's
  own MCP report still says the server was not offered.
- **Step 12, no real agent.** The check with a real adapter installed by
  the bootstrap script needs a Boat account; not run.

### Phase 4

- **Step 13, the sizes endpoint** is
  `GET /api/v1/sandbox-providers/{kind}/sizes` (`listSandboxProviderSizes`).
  A provider other than Boat answers an empty list; a server with no
  `BOAT_API_KEY` answers 409, and an error from Boat answers 502. The
  wire type `SandboxSize` is a projection of the driver's `SizeOffer`
  (the price as integer micro-dollars, availability and reason from
  `/limits`), mapped in `handler/sandboxes.rs`, not a `with_replacement`:
  `SizeOffer` lives in `sandbox-driver-boat`, which `fabro-api` does not
  depend on, and its shape is the driver's, not the wire's.
- **Step 13, the picker replaces the sliders** for a Boat environment:
  saving a named size clears `cpu`, `memory` and `disk`, so the size is
  the only thing that picks the machine. Other providers keep the
  sliders.
- **Step 13, the preflight "Boat Account" check** reads `/limits` once: a
  size the account may not start is an error; `canStart: false` or a
  non-zero `nextStartDollars` is a warning; an environment whose network
  mode is not `allow_all`, on a plan whose `networkControls` feature is
  unavailable, is an error. A failure to read `/limits` is a warning, not
  an error.
- **Step 13, no snapshot-plan check.** The docs name no plan feature key
  for snapshots, so the preflight does not check one. Needs a live account
  to learn whether snapshots are gated.


### Phase 5

- **Step 14, the driver's usage calls** are `BoatClient::usage(id, since)`,
  `metrics(id, range)` and `usage_by_label(key, since)`, taking times as
  `SystemTime` and sending them as Unix epoch seconds (both forms are in
  the docs). `usage` always asks for
  `peakMemoryBytes,peakCpu,oomKills,deletedAt`. `/usage` documents
  `hasMore` but no cursor parameter, so a second page is not read; the
  field is kept. Tested in `sandbox-driver-boat/tests/usage.rs` against
  `fake_boat`, which now meters each sandbox (`set_billed_seconds`) and
  answers usage and metrics for a deleted sandbox.
- **Step 14, finding a run's sandboxes.** The plan read Petri's lease
  ledger. The ledger lives in Petri's run store behind
  `petri_execution::prune`, which exposes no read of it, and that crate
  is not to be patched for this. The supervisor reads the run's
  `scope.acquired` records instead (the same records
  `handler/sandbox.rs` already reads, which name the provider and the
  instance and outlive the sandbox), together with
  `list(petri.run=<id>)` and the rows already stored. Like the ledger,
  the records name a sandbox deleted between ticks.
- **Step 14, which runs are read.** Live runs on Boat (by the run
  summary's sandbox plan), runs with unsettled rows, and runs that were
  live on the last tick and are not now; the last get one full pass as
  finished. A row is settled when Boat reports the sandbox not running,
  and also when Boat no longer knows a sandbox that has a row (the stored
  copy is final). The provider-total comparison runs when a finished run
  settles after a pass that read something. The supervisor's memory of
  each run's acquired ids and stream position is in-process; a restart
  scans the stream again.
- **Step 14, cost.** A row's cost is Boat's own `dollars` (list price) in
  micro-dollars, with source `provider`; `machine_seconds` is
  `seconds / billingMultiplier`.
- **Step 15, the API.** `RunUsage` gained `sandboxes` (required, the
  stored rows) and `sandbox_cost` (absent unless every row has a cost).
  `SandboxUsage` is `fabro_types::SandboxUsage` through `with_replacement`,
  tested in `fabro-api/tests/sandbox_usage_round_trip.rs`; its optional
  fields are left out when absent rather than sent as `null`, because the
  spec is OpenAPI 3.1 and its validator ignores `nullable`.
- **Step 15, the account endpoint** is
  `GET /api/v1/sandbox-providers/{kind}/account`
  (`retrieveSandboxProviderAccount`), not a Boat-only literal path, to sit
  beside the sizes endpoint; a provider other than Boat answers 404. The
  plan's `ok` member is dropped (the status code says it). The spend is
  the sum of the labelled groups of `usage_by_label("petri.run")` over
  the last 31 days (Boat's longest window), leaving out the group without
  a value (unlabelled sandboxes, and ones whose labels Boat erased).
- **Step 15, the metrics endpoint** `GET /api/v1/runs/{id}/sandbox/metrics`
  defaults `range` to `1h` (the plan named none; Boat's default is
  `24h`). It answers 409 coded `metrics_unavailable` for a provider other
  than Boat, for no key, for monitoring off and for a sandbox Boat
  forgot, and 502 for other Boat errors. The handler is tested at the
  client level (`boat_sandbox_metrics`) against `fake_boat`, not through
  a run carrying a Boat sandbox record. Each point carries CPU, memory and
  disk percentages and memory megabytes; the disk gigabytes and the
  process list are not passed on.
- **Step 16, the web.** Run → Usage shows a "Sandbox" section
  (`components/sandbox-usage.tsx`), also for a run with no model usage,
  with a "Sandbox total" and a "Run total" line; the run total is
  "unknown" when a used part has no cost rather than understated. Billed
  time is shown with the machine's up time beside it when the size's rate
  makes them differ. The provider is shown beside the sandbox id rather
  than in its own column.
- **Step 16, the size on the Sandbox tab** is found by matching the
  machine's vCPUs and memory (which the Boat driver reports) against the
  sizes endpoint: the driver's status carries no size name, and the
  driver is not changed for it. The load chart (`components/sandbox-load.tsx`)
  shows CPU and memory as two single-series lines on a fixed 0–100% scale
  over the last hour, read every 30 seconds and only while the sandbox is
  running, with a hover title per sample and the current value as text.
- **Step 16, the account card** is a separate "Boat account" panel under
  Providers on Settings → Sandboxes, shown when Boat is enabled, rather
  than rows inside the provider's row.

### Phase 6

- **Step 17, the docs.** New `integrations/boat.mdx`, linked in `docs.json`
  after Daytona; a Boat column in the provider table and a `## Boat`
  section in `execution/environments.mdx`; Boat in
  `administration/{sandboxing,security,server-configuration}.mdx` and
  `agents/acp-sandbox-image.mdx`; and the changelog entry
  `changelog/2026-12-22.mdx`, written by hand rather than with the
  changelog skill, which reads `main`'s history. `CLAUDE.md` is a symlink to
  `AGENTS.md`, so the edit is in `AGENTS.md`: the adapter sentence, the
  crate list and the `petri.run` and no-GitHub-target lines.
- **Step 17, labels.** Writing the provider table showed that environment
  `labels` never reach a Boat machine: Petri's linked backend sets only the
  run's own labels. Preflight now warns "boat provider ignores labels", as
  it does for Docker, and the docs say so.
- **Step 17, no adapter package names.** The ACP section of the Boat page
  writes `npm install -g <adapter-package>`, like the scaffold, rather
  than naming a package that was not checked.

### Merge with the ACP credentials, usage stats and default model branches

- **The merge.** `feat/acp-user-credentials` (which carries
  `feat/acp-usage-stats` and `feat/default-model-setting`) was merged with
  `--no-ff`, keeping both sides: in `fabro-api`'s re-export list,
  `SandboxUsage` beside the ACP types; in the security page, the Boat
  sentences of the two secrets bullets and the per-user credentials bullet;
  in `petri-stream.test.ts`, both imports; in the CLI's run progress, the
  bootstrap test beside the ACP usage test under one `use super::*`; in the
  projector, the ACP branch's comment over the same boxed pass; in the
  server tests, the Boat tests beside the default model tests; in
  `acp_agent_detect.rs`, both sides' imports (the ACP branch's
  credential-checked `detect` and the Boat branch's `boat_spec`, which did
  not overlap). The two changelog pages for 2026-12-22 became one page with
  a section for each ("Your own account for ACP agents" first, as merged).
- **One Petri pin.** `Cargo.toml` takes the ACP branch's lines exactly: the
  seven packages on `e5b89725ede8dcbc2f3f2e2a6fe42c0dc39750d4`, the head of
  the fork's `fabro/acp-credentials-and-boat` (a superset of `5d657f1e`: the
  sandbox backend is the same, the ACP admission check is added).
  `Cargo.lock` was regenerated with `cargo metadata` from this branch's lock,
  so it changes only in the Petri source lines; regenerating from the ACP
  branch's lock instead would have moved unrelated crates. The ACP branch's
  doc comment and test in `fabro_petri::engine` (a linked provider refused
  with `UnsupportedProvider`) are replaced by the real mapping (`boat` →
  `SandboxBackend::Linked`, an unknown kind refused) and a test of
  `boat_sandbox` (snapshot, size, auto-stop; Boat's base machine when none).
- **Migrations.** This branch's are now
  `2026122305_environment_boat_settings.sql` and
  `2026122306_run_sandbox_usage.sql`, after the ACP branches'
  `2026122201`–`2026122203` and `2026122301`–`2026122304`. Nothing in code
  named them; `fabro-config`'s migrations (`2026050101`, `2026052801`,
  `2026091801`) and `fabro-acp-agent-store`'s startup module
  (`2026122201_shared_credentials_to_slots.rs`, not a versioned sqlx
  migration) do not collide. A database made by an earlier build of this
  branch recorded the old numbers and will be refused; delete it.
- **The admin rule.** The Boat key is a server secret and Boat's settings
  (snapshot, size, bootstrap) are an environment's, so both already go
  through the guarded `POST`/`DELETE /secrets` and
  `POST`/`PUT`/`DELETE /environments` handlers; no second check was added.
  The secret guard answers before Fabro asks Boat about a key, so a
  non-admin cannot probe Boat with one. Test:
  `tests/it/api/boat_admin.rs`, a non-admin gets 403 on each and the fake
  Boat receives no request. The sizes, a run's sandbox usage and metrics,
  and the account endpoint stay open to everyone signed in: the ACP
  precedent leaves the secret list, environments and agents readable by
  every user, so the account with its 31-day spend is left open too (an
  owner's decision, listed below). Web: Settings → Sandboxes hides the "Add
  secret →" link of Daytona and Boat from a non-admin and still shows the
  Boat account panel (`settings-sandboxes.test.tsx`); the environment
  form's Boat fields are reached only through the controls the ACP branch
  already hides.
- **Per-user ACP credentials on Boat.** Nothing Boat-specific was needed:
  the worker's check (`AcpCheck`) and `VaultSecrets::for_run` are
  provider-independent, and Petri applies `Start.env` to the agent's spawn,
  which the Boat driver runs over SSH as `env NAME=value … program` inside
  its wrapper. Tests in `fabro-petri/tests/boat.rs`: with a stored value the
  agent on the machine sees it, the stage records the account, and neither
  the run's records, the fake's API requests nor the machine's environment
  file carry it; without one the agent never starts and the stage falls
  back with `no_credentials`. The driver's log lines and errors name the
  sandbox and the SSH error, never the command line. **Exposure:** the
  value is an argument of the wrapper `bash` for the agent's lifetime, so
  any process on that machine can read it from `ps` or `/proc` (on Docker
  only from the agent's `/proc/<pid>/environ`); a Boat machine belongs to
  one run. Writing per-command environment to a self-deleting `0600` file
  instead would hide it from the process list at the cost of an SFTP write
  per command; not done, listed for the owner. The bootstrap process is
  built with no environment of its own (`bootstrap::run_process`, tested)
  and runs before any agent, so it never receives a user's credentials.
  The Boat docs page says all of this.
- **Detection.** `acp_agent_detect::detect` already checked the requester's
  credentials before choosing a provider, so Boat detection follows the
  ACP rule unchanged: 422 `acp_detect_needs_credential` before any machine
  is made (`boat_admin.rs` checks the fake saw no create), and with
  credentials a `small` machine whose agent gets the value.
- **The Usage tab.** The run total in the Sandbox section used the server's
  model total, so an ACP stage that reported no cost made the run total
  unknown, against the usage branch's rule (leave such rows out and say
  so). It now takes the model total the tab already computed and repeats
  its "Excludes N ACP stages…" note; test in `run-usage.test.tsx`.
- **The CLI.** The run summary of `fabro run` and `fabro resume` printed
  only the models' usage. It now also reads `GET /runs/{id}/usage` and
  prints `Sandbox:   $0.02 (2 machines, 40 minutes billed)` and, when both
  parts have a known cost, `Total:     … (models and sandboxes)` (a run
  whose models reported tokens and no cost gets no total). A server that
  cannot answer gets no sandbox line. `fabro-client` gained
  `retrieve_run_usage`. The live progress shows the bootstrap phase and each
  stage's usage; sandbox cost is read every two minutes by the server and
  is not part of the progress stream.
- **Acting users.** Scheduled, webhook, Slack and release runs resolve
  their acting user in `queue_run`/`launch_project_run` before any provider
  is chosen; a Boat environment changes nothing there.
- **The default model.** Preflight admits through Petri's check with the
  server's run settings, which carry the saved default; nothing of this
  branch picks an API model (Boat detection selects no model).
- **Generated files.** `fabro-api-client` regenerated with no change;
  `cargo dev docs check` up to date.

