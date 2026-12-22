# Release planning and management: proposal

Status: proposal, revision 7. Two assessments were made independently from
`main` at `2e6a717ef` (one by Claude, one by Gemini 4 Neon) and then compared.
Section 9 records where they agreed, where they differed and what was taken
from each. Revisions 2 to 7 apply the owner's decisions below. What is built is
under Progress.

Owner decisions, 2026-12-21:

1. Versioned releases cut on a date are the flow to build. Apps where every
   merge deploys itself (D8) are deferred.
2. Planned items live in Fabro, behind a pluggable interface. The Fabro store
   is the default implementation; GitHub Issues, Linear or another tracker can
   be added later as further implementations (D5).
3. Any signed-in user may approve a release for now. This is revisited when
   multi-user logins are refined.
4. A release whose target date arrives is cut automatically by default (D8).
5. With a tracker as the planning provider, the tracker owns which release an
   item is assigned to (D5).
6. The release workflow owns the changelog, and a project must be able to
   refine and customise it easily (D4).
7. A project has one or more release tracks (for example production and beta).
   One is the default; others can be added (D10).
8. A track is told apart by a tag suffix convention (`-beta`, `-nightly`), and
   a tracker's grouping maps to a version, not to a track (D10).
9. Promoting a release to another track verifies it in full. Reusing the
   earlier track's evidence is a possible later shortcut, not a default: a
   beta is not trusted blindly (D10).
10. Permissions: a server signed in to with the dev token has one user who can
    do everything. Multi-user sign-in has per-user feature flags, managed in
    settings. The first user ever to sign in is the admin and holds every flag
    (D11).
11. Integration branches are supported, behind a feature flag (D12).
12. An integration branch is one standing branch, not a branch per release
    (D12).
13. The six flags in D11 are the right grain. Multi-user sign-in works today,
    so the flags can be built now; the current test environment signs in with
    the dev token (D11, section 6).
14. Users, the admin and the flag mechanism are a separate plan,
    `docs/internal/user-flags-plan.md`. This plan keeps only the six flag
    names and the one place they are checked.

## 1. Goal

A team can say, for each project:

- what has merged since the last release, and where each change came from,
- what is planned for the next release and how far along each piece is,
- that a release was cut from a known commit, verified as a whole, approved by
  a person and published,
- what went out in each past release, and (later) where it is deployed.

Today Fabro takes a piece of work from a request to a merged pull request and
then loses sight of it. The sdlc pack's `deliver` workflow ends in a pull
request that is merged automatically by default (commit `21bc200d5`). After
that:

- Fabro does not learn that the pull request merged. The GitHub webhook handles
  `issue_comment`, `issues` and `push` only
  (`lib/apps/fabro-server/src/server/github_triggers.rs:87-109`), and the stored
  pull request record kinds stop at `created`, `linked` and `unlinked`
  (`lib/components/fabro-store/src/platform_records.rs:130-143`).
- `fabro-github` has no call for tags, releases, compare, milestones or
  deployments.
- No workflow in the scaffold packs or in `.fabro/workflows/` cuts a release,
  writes release notes or deploys.
- The web UI has no release, milestone, changelog or deploy concept.
  "Environment" means a sandbox runtime, not a place an app is deployed to.

With auto-merge as the default, changes reach the default branch without a
person reading them. The release is then the one point where a person decides
that the sum of those changes should reach users. That makes the release
approval the most important human checkpoint in the factory, and it does not
exist yet.

## 2. Scope

In scope, in build order: a `release` workflow in the sdlc pack that owns the
changelog; release tracks, a release record and a Releases tab on the project;
the list of unreleased changes;
planned releases that cut on their target date; planned items behind a
planning provider interface, with the Fabro store as its one implementation;
deployment observation and rollback; metrics.

Out of scope: running deployments ourselves (no Vercel, Kubernetes or cloud
adapters); a feature flag service; an issue tracker (no comments, assignees,
priorities or custom statuses on planned items); release or integration
branches as the default way of working (D12 offers integration branches
behind a flag); releases that span several repositories; planning
providers for GitHub Issues, Linear or other trackers (the interface is built
so they can be added, but none is built here); the per-user feature flags
themselves (D11 says what releases need from them; until they exist any
signed-in user may approve); projects where every merge deploys itself (D8).

## 3. What the research says

Sources are listed in section 11.

- **Trunk-based development, release from a tag.** A release is a snapshot of
  trunk. Fixes land on trunk first and are cherry-picked to a release branch
  only when one exists, and release branches are short-lived. Fabro runs
  already work this way: short-lived `fabro/run/<id>` branches into the default
  branch.
- **Fix the date, flex the scope.** Release trains leave on schedule and work
  that is not ready rides the next one. Linear's scheduled release pipelines do
  the same by default ("Move open issues to the next release"). Shape Up takes
  the opposite view for unfinished projects (no automatic carry-over, bet
  again).
- **Two kinds of release pipeline.** Linear models a pipeline as either
  continuous (every push to the main branch is a completed release) or
  scheduled (named releases with dates and stages). Both exist in the teams
  Fabro is for.
- **What is in a release is read from Git.** Linear attaches issues by scanning
  the commits since the last release; GitHub's generated release notes list the
  pull requests merged between two tags. Neither asks a person to maintain the
  list.
- **Deploy and release are different events.** Feature flags and progressive
  delivery separate putting code in production from showing it to users. The
  sources here are mostly flag vendors, so the advice is well aligned but not
  neutral.
- **Promote an immutable candidate.** Kargo models delivery as a verified,
  immutable bundle ("freight") promoted through stages; rollback is promoting
  an earlier bundle.
- **The release pull request.** release-please and Changesets keep a pull
  request with the version bump and changelog; merging it publishes. Changesets
  records release intent in a file per change instead of parsing commit
  messages.
- **Review is the constraint when agents write the code.** Secondary reports of
  several studies agree that pull requests opened rise faster than merges and
  that agent pull requests wait far longer for review. Gemini's report adds the
  DORA 2024 finding that a 25% rise in AI adoption went with an estimated 7.2%
  fall in delivery stability, attributed to larger batches; that figure was not
  re-checked here. No authoritative guide to release management for
  agent-written code was found by either assessment.
- **DORA** now tracks five measures: deployment frequency, lead time for
  changes, change failure rate, failed deployment recovery time and deployment
  rework rate.
- **GitHub as the integration surface.** Releases, generated notes
  (`.github/release.yml` categories), deployments and deployment statuses, and
  environments with required reviewers are all available over REST. Most hosts
  report deployments to GitHub.

## 4. Decisions

### D1. A release is a record plus a run

The record holds what people decided: the project, a name, a version, a target
date, the planned items. The work of releasing (verify, write notes, ask for
approval, tag, publish) is a workflow run, started by "Cut release" and linked
to the record.

This keeps the product's own claim, that the process is code the team can read
and change, true for releases. It also gives the release the existing gate
dock, the attention badge, Slack buttons, stage logs, retry and audit trail
without new server code.

A new crate `lib/components/fabro-release`, shaped like `fabro-project`, holds
the model, validation and store. Tables (TEXT ids, 64-hex `revision`,
optimistic concurrency, as in `projects`):

- `release_tracks`: the project's tracks (D10). Every release belongs to one.
- `releases`: `id`, `revision`, `project_id` (cascade), `track_id`, `name`,
  `version`, `tag_name`, `target_date`, `base_tag`, `head_sha` (set at cut),
  `run_id` (the release run, set at cut), `cancelled_at_ms`, `created_by`,
  timestamps.
- `release_items`: the Fabro planning provider's own store (D5), added with
  planning.
- `planned_item_runs`: which runs belong to which planned item, keyed by
  provider and item key so it serves every provider (D5).
- `release_changes`: the commits and pull requests in a published release,
  written once when the tag is first seen (D3).

No column is added to `runs`. That table is written only by the Petri
projector (`2026121501_projects.sql:1-4`), so every link to a run lives in a
table of its own.

### D2. Status is derived, not stored

A stored state machine with eight states would drift from GitHub the first time
someone pushes a tag by hand. Instead a release's status is computed from
facts:

| Status | Fact |
|---|---|
| Planned | no `run_id`, not cancelled |
| In progress | the release run is active; the current stage is the detail |
| Waiting for approval | the release run is blocked on its gate |
| Failed | the release run failed and the tag does not exist |
| Published | the tag exists on GitHub |
| Deployed (phase 3) | a successful deployment of the tag's commit was seen |
| Cancelled | `cancelled_at_ms` is set |

This follows D5 of the team projects plan ("attention is derived, not stored").

### D3. What a release contains is read from Git

The changes in a release are the commits between the previous release tag on
the same track and this one. Each commit is mapped to its pull request, and
each pull request to
the Fabro run that opened it through the stored `PullRequestLink`. A change
with no run (a person's commit, a dependency bot) is shown as such.

The same computation between the last release tag and the default branch head
gives the **unreleased** list, which is the view a team with auto-merge needs
most: everything that has gone in since anyone last looked.

- The range for a published release is fixed, so it is computed once and stored
  in `release_changes`.
- The unreleased range is computed on read and cached by head commit. The
  `push` webhook already invalidates the workflow catalog by commit and can
  invalidate this too.
- Tags and GitHub Releases made outside Fabro (by hand, by CI) appear in the
  history as releases with no run. The record annotates Git; it does not
  replace it.
- Each track names which tags are its releases (D10). The unreleased list is
  per track: what is on the track's branch and not yet in a release on that
  track. A tag that matches no track is listed as untracked.

Needs in `fabro-github`: list tags and releases, compare two commits, pull
requests for a commit. All work under the `contents` permission the App already
has. No webhook change is needed for phases 1 and 2.

### D4. The `release` workflow

Added to the sdlc pack (the minimal pack stays as it is). Inputs are supplied
by "Cut release": `track`, `prerelease`, `version`, `tag`, `base_tag`,
`head_sha`, and the planned items as JSON.

1. **Inventory** (command). Check out `head_sha`, list the changes since
   `base_tag`, and write a manifest: planned and included, planned and missing,
   included and unplanned, and changes touching risky paths (migrations, auth,
   dependency manifests, CI configuration).
2. **Verify** (imports `_shared/checks.fabro`, plus an optional project
   command for end-to-end or smoke checks). Every change passed its own checks
   in its own run; this is the first time they are checked together.
3. **Changelog and risk brief** (agent). Read `docs/specs/<slug>.md` for each
   included change and the diff summary. Write the changelog entry from what
   each change was for, and a risk brief: migrations, breaking changes, new
   configuration, how to roll back.
4. **Approve** (human gate). Approve and publish, hold, or type what to change
   (the changelog is revised and the gate asks again, as the spec gate does).
5. **Publish** (command). Create the annotated tag at `head_sha` and the GitHub
   Release with the changelog entry as its body, marked as a prerelease when
   the track is one, using a `GITHUB_TOKEN` from
   `[run.integrations.github.permissions] contents = "write"`.

**The workflow owns the changelog.** The changelog entry is written by stage 3
and nowhere else: no separate skill, script or hand-written file. A project
shapes it by editing files in its own repository, each with one job:

| File under `.fabro/workflows/release/` | What a project changes there |
|---|---|
| `prompts/changelog.md` | How the entry is written: audience, tone, what to leave out. The stage's prompt is `@prompts/changelog.md`, so this is plain prose, not graph syntax. |
| `changelog-template.md` | The entry's shape: headings, sections (for example New, Improved, Fixed), front matter. The prompt tells the agent to fill this template. |
| `workflow.toml` `[run.inputs]` | Where the entry goes: `changelog_path` (empty means the GitHub Release body only; a path such as `CHANGELOG.md` or `docs/changelog/{date}.mdx` also writes it into the repository), and `changelog_mode` (`prepend` to one file, or `file_per_release`). |
| `workflow.fabro` | Anything else: an extra review stage, a second agent that checks the entry against the specs, a different model for the stage. |

The pack ships working defaults for all four, and `fabro repo init` and the
repository setup wizard ask the one question that cannot be defaulted: whether
the changelog is also kept in the repository, and where. The release page
shows the drafted entry at the gate, so a team sees the effect of a prompt or
template change on the next cut.

An entry kept in the repository is a commit, so it needs the release pull
request mode below; with `changelog_path` empty the workflow commits nothing.

A track can use its own prompt and template (a beta entry is terser than a
production one) by pointing at a different workflow or by the workflow reading
the `track` input.

`[run.pull_request] enabled = false`: in this mode nothing is committed, so a
protected default branch is not a problem. The version lives in the tag.

The candidate is immutable. If something must change, the fix merges to the
default branch and the release is cut again from the new head; the old run is
cancelled. Nothing is patched into a candidate.

Later modes, not in phase 1: a **release pull request** mode for repositories
that keep a version file or `CHANGELOG.md` in the tree (the run opens a pull
request with the bump and the notes; the tag follows its merge), and a
`rollback` workflow (D7).

Configuration follows the existing rule that each workflow carries its own
settings (`.fabro/project.toml` `[run]` is not sent with a run). The workflow's
directory holds how to release. The track (D10), in SQLite, holds what the
server needs to know: the release workflow's slug, the tag prefix and suffix, the
version scheme and the cadence. `ProjectSettings.release` holds only what is
project-wide: the planning provider. No `[release]` table is added to
`project.toml`.

### D5. Planning: planned releases, and planned items behind a provider

A release can exist before it is cut, with a name, a version and a target
date. Releases are always Fabro's own records. What is pluggable is where the
planned items come from.

**The planned item.** One piece of work intended for a release, in the shape
every provider returns:

- `key`: an opaque string, unique within its provider. Nothing outside the
  provider parses it.
- `title`, `slug` (the slug `deliver` takes and `docs/specs/<slug>.md` is named
  for; optional, since an external tracker has none), `url` (where the item
  lives when that is not Fabro), `release` (the Fabro release it is assigned
  to, or none for unscheduled), `position`.

**The interface.** A trait in `fabro-release`, used as
`Arc<dyn PlanningProvider>`:

```rust
#[async_trait]
pub trait PlanningProvider: Send + Sync {
    fn capabilities(&self) -> PlanningCapabilities;
    async fn list_items(&self, query: &PlannedItemQuery) -> Result<Vec<PlannedItem>, PlanningError>;
    async fn get_item(&self, key: &PlannedItemKey) -> Result<Option<PlannedItem>, PlanningError>;
    async fn create_item(&self, draft: PlannedItemDraft) -> Result<PlannedItem, PlanningError>;
    async fn update_item(&self, key: &PlannedItemKey, change: PlannedItemChange) -> Result<PlannedItem, PlanningError>;
    async fn delete_item(&self, key: &PlannedItemKey) -> Result<(), PlanningError>;
    /// Tell the provider what Fabro observed about an item (merged, released
    /// in a version). The Fabro provider does nothing; a tracker may move the
    /// issue or comment on it.
    async fn report_progress(&self, key: &PlannedItemKey, progress: &PlannedItemProgress) -> Result<(), PlanningError>;
}
```

`PlanningCapabilities` says which of create, edit, assign to a release,
reorder and delete the provider supports. A read-only tracker integration
returns none of them and its mutating methods return an "unsupported" error.

**Who owns what.** This is the boundary that keeps the interface small:

| Owned by the provider | Always owned by Fabro |
|---|---|
| The item: its title, slug, link | Releases |
| Which release an item is assigned to, and its order | Which runs belong to an item (`planned_item_runs`, keyed by provider id and item key) |
| | The item's delivery state, derived from those runs |
| | Carry-over, reconciliation and everything at cut |

An item's delivery state is derived from its linked runs and their pull
requests: planned, shaping (only `brief`, `explore` or `spec` runs), building,
in review, merged, released. Nobody drags a card between columns, and no
provider is asked for a status. A tracker's own status can be shown beside it
but never drives Fabro's.

Runs are linked through `planned_item_runs`. Starting a workflow from an item
fills in `slug` and `request` and records the link. Runs started elsewhere
(CLI, GitHub comment, Slack) are attached by hand or matched on slug.

**The default implementation.** `FabroPlanningProvider` stores items in
`release_items` (`key`, `revision`, `project_id`, `release_id`, `position`,
`title`, `slug`, optional GitHub issue number) and supports every capability.

**Rules that keep later providers possible.** These cost little now and are
expensive to retrofit:

1. Handlers, the cut, the reconciliation and the UI go through the trait. No
   code outside `FabroPlanningProvider` reads `release_items`.
2. On the wire an item is identified by `provider` and `key`, both strings.
   The API never assumes a Fabro-generated id.
3. The item list response carries the provider's capabilities, and the UI
   shows only the actions the provider supports.
4. One provider per project, named in `ProjectSettings.release.planning`
   (`provider = "fabro"` by default). A project does not mix providers.
5. Every method is async and returns a typed error, so a provider that calls a
   remote API, pages, caches or is rate-limited fits without changing callers.
6. Nothing at cut waits on a provider beyond one `list_items` call, and a
   provider failure degrades the release page (items unavailable) without
   blocking a cut: what is in a release comes from Git (D3), not from the plan.

**Later providers.** `lib/components/fabro-tracker` already has a `Tracker`
trait with GitHub Projects and Linear clients, used by nothing today. A
GitHub Issues or Linear planning provider would be an adapter over it. Two
things those adapters need that the interface leaves room for but phase 2 does
not build: a mapping from the tracker's grouping (a GitHub milestone, a Linear
release or project) to a Fabro release, which is by version and by convention
(D10); and a cache, since the team projects plan already rules out a GitHub
call per row.

**Carry-over.** When a release is cut, by hand or on its date, items that have
not merged are marked as missing from it. When the release is published they
move to the next planned release, or to unscheduled if there is none. The
approver can change that per item on the release page before approving. The
date holds; the scope gives. With a provider that cannot assign, Fabro shows
the missing items and leaves moving them to the tracker.

Items carry no feature-flag state, design links, priorities or comments in the
first version. Each is a field that would be typed in by hand and go stale;
with a tracker as the provider, those live in the tracker.

### D6. Web UI

Releases belong to a project (tags, versions and deploy targets are per
repository), so they sit under the project, not in the top navigation.

- `/projects/:id` gains tabs: **Overview** (today's page, plus a card for the
  next or active release) and **Releases**. Settings stays where it is and
  gains a Releases panel.
- `/projects/:id/releases`: the unreleased changes at the top (count, the
  changes, which came from runs and which did not, a "Cut release" button);
  planned releases with target dates and progress; the history of published
  releases.
- `/projects/:id/releases/:release`: one page for both roles.
  - A planner sees the items and their derived states, the unscheduled list,
    and can start a workflow from an item or move it.
  - An approver sees the release run's gate docked on the page, and above it
    the evidence: verification result, the three-way reconciliation (planned
    and included, unplanned, planned and missing), the risk brief, the draft
    notes, and for each change its spec, its run, who answered its gates or
    whether they were auto-approved, its size and its cost.
- The launch dialog gains a "Release" picker when the project has planned
  releases.
- A release waiting for approval appears in the attention list like any other
  blocked run, labelled as a release.

The approver reads one summary of twenty verified changes instead of twenty
diffs. That is the direct answer to review being the constraint.

### D7. Deployment is observed, not run

Fabro does not deploy. The team's CI or host deploys on the tag or the GitHub
Release, or the release workflow gains a project-specific deploy stage. Fabro
reads GitHub deployments and their statuses and shows, per release, where it is
running.

- Needs the `deployments` permission (read) and the `deployment_status` event.
  Neither is in the App manifest today (`install.rs:2015-2046`), so existing
  installations must accept a permission change. The project's GitHub settings
  panel already names what is missing; the polling fallback covers servers
  without a public URL.
- In the UI a place an app is deployed to is called a **deploy target**, to
  keep it apart from sandbox environments.
- A `rollback` workflow in the pack: summarise what changed between the two
  tags, warn about migrations, ask, then run the project's rollback command or
  open a revert pull request.
- Enforcement of who may deploy to production is left to GitHub environment
  protection rules until Fabro has roles.

### D8. Cutting on a date, and continuous projects

- **Cut on the target date.** A planned release has a version and a target
  date. On that date the server cuts it: it pins the default branch head and
  starts the release run, which verifies, writes the notes and then waits at
  the approval gate. Nothing is published without a person, so an unattended
  cut is safe. Cutting automatically is the default. A track can instead be
  set to raise a "release due" attention item for a person to cut. A recurring
  cadence (for example every second Thursday) creates the next planned release
  when one is published; its expression reuses the automation scheduler's cron
  parser. Cadence and the cut setting belong to the track, so beta can cut
  weekly while production cuts monthly.
- **Continuous projects (deferred).** Where every merge to the default branch
  deploys itself, a gated cut is the wrong shape. For these the release would
  be a record after the fact: changes grouped by period into a changelog entry
  with generated notes and no gate, as in Linear's continuous pipelines. It
  needs D3 and the notes stage and nothing else, and is not planned here.

### D9. Metrics

Insights is not served outside demo mode (`server/handler/mod.rs:251-265`), so
release metrics are computed by the release endpoints, not built on Insights:
release frequency, lead time from a change's first run to its release, share of
unplanned changes, rework (releases cut more than once, rollbacks), gate
answers per release and cost per release.

### D10. Release tracks

A track is a line of releases for a project with its own versions, cadence
and audience: production, beta, nightly. Every project has exactly one default
track, created with the project's first use of releases and named
`production`. Others are added in project settings. Linear models the same
thing as one release pipeline per product and environment.

`release_tracks`: `id` (slug, unique in the project), `revision`,
`project_id`, `name`, `is_default`, and:

| Field | Meaning | Default |
|---|---|---|
| `tag_prefix` | What comes before the version in a tag | `v` |
| `suffix` | The track's prerelease identifier, or empty for the track whose tags carry none | empty on the default track |
| `version_scheme` | `semver` or `calver`; used to suggest the next version | `semver` |
| `branch` | Where the track cuts from | the project's default branch |
| `workflow` | The release workflow's slug | `release` |
| `cadence`, `cut` | D8 | none, `automatic` |
| `promotes_from` | Another track whose published releases are this track's candidates | none |
| `deploy_target` (phase 3) | The GitHub environment this track deploys to | none |

What follows from a track:

- **Each track has its own history.** A release's previous release, its
  contents (D3) and the unreleased list are all computed within the track. A
  production release therefore lists everything since the last production
  release, including changes that went out in several betas on the way.
- **A track is its tag suffix.** Tags follow one convention:
  `{tag_prefix}{version}` on the track with no suffix, and
  `{tag_prefix}{version}-{suffix}.{n}` on the others, for example `v1.4.0`,
  `v1.4.0-beta.2`, `v1.4.0-nightly.7`. The suffix alone says which track a
  tag is on, so:
  - two tracks cannot claim the same tag (suffixes are unique in a project,
    and at most one track has none);
  - a track with a suffix publishes as a GitHub prerelease, with no separate
    setting;
  - tags pushed by hand or by CI land on the right track without being
    registered;
  - a tag that fits no track is listed as untracked, not guessed at.

  This is the semver prerelease convention, and it is what this repository
  already does (`v0.449.0-nightly.0`). Free-form tag templates are not
  supported; a repository whose existing tags follow another shape sees them
  as untracked history and starts the convention from its next release.
- **A version groups releases across tracks.** `1.4.0-beta.1`, `1.4.0-beta.2`
  and `1.4.0` share the base version `1.4.0` (the version without its
  suffix). The planned release is the one on the track with no suffix; the
  suffixed releases with the same base version are steps towards it. Cutting
  on a suffixed track takes the base version of the next planned release and
  the next free number.
- **Promotion.** With `promotes_from = "beta"`, the production track's
  candidates are published beta releases, not the branch head. "Promote to
  production" on a beta release cuts a production release at the same commit.
  The release run verifies in full and asks for approval again: the evidence
  at the gate has to be for this release, the changelog entry is a different
  one (everything since the last production release), and a beta is not
  trusted blindly. Reusing the beta's evidence when the commit is identical is
  a possible later shortcut and is not planned. This is Kargo's model: an
  immutable candidate moved forward, with rollback as promoting an earlier
  one.
- **Planned items.** An item is assigned to one planned release, which is to
  say to a base version. Where it has actually reached is derived from Git and
  shown per track: "in 1.4.0-beta.2", "released in 1.4.0". No one records that
  by hand.
- **A tracker's grouping maps to a version, not a track.** A GitHub milestone
  or a Linear release has no notion of beta against production, and does not
  need one. A grouping named for a base version (`1.4.0` or `v1.4.0`) is the
  plan for every release with that base version, on every track; the suffix
  convention supplies the track. So the tracker owns which version an item is
  in, and Fabro works out from tags how far each item has travelled.

Limits of the convention, which are accepted:

- A grouping that is not named for a version ("Q1 launch") cannot be matched
  by convention. It needs an explicit link from the planned release to the
  grouping, added with the first tracker provider.
- A track whose versions are not tied to the planned release has no base
  version in common with it. This repository's nightlies are an example: the
  version is derived from the calendar, so tonight's nightly and next week's
  stable release differ in more than the suffix. Planned items do not attach
  to such a release by version. Which items it contains is still correct,
  because that comes from the commits (D3).
- **The UI.** The Releases tab shows the default track first with a switcher
  for the others. A project with one track never sees the word.

One track per project is the whole of phase 1's user-visible behaviour; the
table exists from the first migration so that adding tracks later is not a
schema change. Monorepos that ship several apps from one repository are the
same mechanism with one more field (a path filter on which changes count), and
are not built here.

### D11. Permissions

Who may cut, approve and configure releases follows the server's sign-in, and
the rule is the owner's:

- **Dev token.** A server signed in to with the dev token has one user, and
  that user can do everything. No flags are consulted.
- **Multi-user sign-in.** Each user holds a set of feature flags, managed in
  settings by an admin. An action is allowed when the user holds its flag.
- **The first user.** The first user ever to sign in to a server is its admin
  and holds every flag, including the ones added later.

The flags do not exist today. The server has two sign-in methods, `dev-token`
and `github` with a username allowlist (`AuthMethod` in
`lib/foundation/fabro-types/src/principal.rs`), and no user records, roles or
flags. What releases ask of the flags:

| Flag | Allows |
|---|---|
| `releases.plan` | Create and edit planned releases and planned items |
| `releases.cut` | Cut a release, cancel a cut, promote between tracks |
| `releases.approve` | Answer a release run's approval gate |
| `releases.rollback` | Start a rollback |
| `releases.manage` | Add and change tracks, cadence and the planning provider |
| `releases.integration_branches` | Point a track at an integration branch (D12) |

The owner has confirmed these six as the right grain.

Until flags exist every signed-in user passes the first five checks, which is
the behaviour the owner accepted. The sixth is different in kind: it turns a
feature on, so without a flag to hold it is off (D12).

Multi-user sign-in itself works today through the `github` method, so nothing
blocks building the flags: user records, the first user as admin, the flags
and their settings page. That work has its own plan,
`docs/internal/user-flags-plan.md`, and can run beside the release phases.

The release code asks one question in one place
(may this principal do this action), so that when flags arrive the answer
changes and the callers do not. A gate's answer already records the principal
who gave it (`fabro-interview`), so who approved each release is on record
from the first release.

`releases.approve` is the first place in the product where a gate is
restricted to some users. Restricting the answer to a workflow gate by flag is
therefore something the flags plan has to provide for gates in general,
not something to build for releases alone.

### D12. Integration branches, behind a feature flag

The default stays trunk-based: changes merge to the default branch and a
release is cut from it. Some teams want to see several agent-built changes
working together before any of them reach the default branch, and do not hide
unfinished work behind toggles in their app. For them a track can cut from an
integration branch instead. Gemini's assessment argued for this option; the
owner's decision is to offer it, off by default.

How it works, using only what D4 and D10 already define:

- A track's `branch` names the integration branch. It is one standing branch
  that serves every release on the track (`next` by default), not a branch
  per release. Fabro creates it from the default branch when the track is
  saved, if it does not exist.
- Runs started for a release on that track target the integration branch, so
  their pull requests merge into it and not into the default branch.
- The unreleased list, the cut, verification and the changelog all work on
  the track's branch, as they do for any track.
- After the release is published the release run opens a pull request from
  the integration branch to the default branch, using the release pull
  request mode. Until that merges, the release page says the release has not
  landed on the default branch.
- Fixes found before the release lands merge into the integration branch. The
  landing pull request carries them to the default branch; nothing is
  cherry-picked by hand.
- The landing pull request is merged with a merge commit, not squashed, so
  that the integration branch can then be fast-forwarded to the default branch
  and start the next release level with it. A squash would leave the two
  branches with different commits for the same changes, and the next landing
  would conflict. Where a repository allows only squash merges, Fabro merges
  the default branch back into the integration branch after landing instead.
- Work for the next release can merge into the integration branch as soon as
  the current release is cut: the cut pinned a commit, so later merges are not
  in it. They are in the landing pull request, though, so that pull request is
  opened from the released commit, not from the branch head.

The flag:

- `releases.integration_branches` is a feature flag in the sense of D11. A
  user who holds it can set a track's `branch` to something other than the
  project's default branch. Once a track is set up that way, everyone on the
  project works with it; the flag governs turning the feature on, not using
  it.
- On a dev-token server the one user holds it. On a multi-user server the
  first user holds it as admin and grants it in settings.
- Unlike the permission flags, this one does not pass by default. On a
  multi-user server the feature stays off until flags exist and a user holds
  this one. Without it the `branch` field is not shown and the API refuses a
  value other than the default branch.

Costs a team takes on by turning it on, shown where the flag is granted:

- The default branch no longer has everything that is merged, so a run started
  from the default branch does not see work waiting on the integration branch.
- A standing integration branch drifts from the default branch whenever
  something merges to the default branch directly, and its landing pull
  request then conflicts. The release page shows how far the two have
  diverged, and bringing the integration branch level after each landing keeps
  the drift to one release's worth.
- Two places to merge means two places for a change to be forgotten. The
  reconciliation at cut (D4) lists planned items whose pull request merged to
  the wrong branch.

The launch path already allows this: a run started from a project takes an
optional `branch` and falls back to the project's default branch
(`lib/apps/fabro-server/src/server/handler/projects.rs:455-459`). What is new
is choosing that branch from the release's track instead of leaving it to the
caller.

## 5. API summary

OpenAPI first, types owned by `fabro-release` and reused with
`with_replacement`.

| Endpoint | Phase |
|---|---|
| `GET /projects/{id}/release-tracks`, `GET, PUT …/{track}` | 1 |
| `POST /projects/{id}/release-tracks`, `DELETE …/{track}` | 2 |
| `GET /projects/{id}/unreleased?track=` | 1 |
| `GET, POST /projects/{id}/releases` (filter and field `track`) | 1 |
| `GET, PUT, DELETE /projects/{id}/releases/{release}` | 1 |
| `POST /projects/{id}/releases/{release}/cut` | 1 |
| `POST /projects/{id}/releases/{release}/promote` | 3 |
| `GET, POST /projects/{id}/planned-items`, `GET, PUT, DELETE …/{key}` | 2 |
| `POST, DELETE /projects/{id}/planned-items/{key}/runs` | 2 |
| `POST /projects/{id}/releases/{release}/rollback` | 3 |
| `GET /projects/{id}/releases/{release}/deployments` | 3 |

The planned-item endpoints are served through the project's planning provider.
The list response names the provider and its capabilities; a mutation the
provider does not support returns a typed error, not a 500.

MCP tools (people only) and Slack commands for releases follow the API in
phase 2 or 3.

## 6. Phases

| Phase | Delivers | Depends on |
|---|---|---|
| 0. Workflow | The `release` workflow in the sdlc pack (this repository adopts it in phase 2, section 8), with the changelog prompt and template as separate files and the changelog published in the GitHub Release body. A release can be cut from the CLI or the launch dialog with the existing UI. No server change. | Check that a run blocked on a gate for days resumes cleanly (section 7). |
| 1. Ledger | `fabro-release`; `release_tracks` with the one default track, `releases` and `release_changes`; the `fabro-github` calls; the unreleased list; the Releases tab; the release page with the gate docked; "Cut release"; history including tags made outside Fabro. | Phase 0. No App permission change. |
| 2. Planning | The `PlanningProvider` trait and the Fabro provider, planned items and their derived states; cutting on the target date, automatic by default, and recurring cadence; adding tracks; the launch dialog picker, carry-over, the reconciliation view; release pull request mode, and with it the changelog kept in the repository and the setup question for it. | Phase 1. |
| 3. Deployment | Deployment observation, deploy targets per track, promotion between tracks, the `rollback` workflow, release notifications in Slack. | Phase 2 and an App permission update on existing installs. |
| 4. Metrics | Release metrics. | Phase 3 for the deployment-based measures; the rest needs only phase 1. |
| 5. Integration branches | D12, behind `releases.integration_branches`. | Tracks and the release pull request mode (phase 2). Usable on dev-token servers at once; on multi-user servers it waits for the flags. |
| Separate plan | `docs/internal/user-flags-plan.md`: user records, the first user as admin, per-user feature flags and their settings page. When it lands, the six release flags are enforced, including for answering a release gate. | Nothing in the release phases. Phase 5 needs it on multi-user servers. |
| Later, unplanned | A GitHub Issues or Linear planning provider; continuous projects; reusing evidence on promotion; an integration branch per release. | The provider needs phase 2. |

Phase 0 is the smallest useful step: one workflow file pair, usable the day it
merges, and it tests the two riskiest assumptions (long gates, publishing from
a sandbox) before any schema exists.

The current test environment signs in with the dev token, where the one user
holds every flag. Phases 0 to 5 can therefore be tested end to end there,
integration branches included, before the flags exist. What that environment
cannot show is a user being refused, so the flags plan needs a server with
`github` sign-in and at least two users to be verified.

Planning comes after the ledger because a planned item's later states (merged,
released) are only true if Fabro can see merges and releases. A plan that
cannot tell what shipped is a to-do list.

## 7. Risks

- **A release gate may wait for days.** Whether a run blocked on a gate
  survives its sandbox stopping (`auto_stop`) and resumes to run the publish
  stage was not verified by either assessment. `deliver` has the same
  exposure at its spec gate, so this must work regardless. Phase 0 looked into
  it (see Progress): a crash is survived, and since the fix recorded there a
  graceful server stop is too. The fallback, had it not been reliable, was two
  short runs (prepare, then publish on approval) with the approval held on the
  release record, at the cost of a server-side step that is no longer in the
  workflow graph.
- **Fabro's record and GitHub disagree.** People will push tags and delete
  releases by hand. D2 and D3 are the mitigation: GitHub is the fact, the
  record is the intent.
- **Planned items grow into an issue tracker.** Hold the line in D5: derived
  state, no discussion, link out to the issue. The provider interface is the
  answer for teams that want more: they plug in their tracker.
- **An interface with one implementation fits only that implementation.** The
  trait is written before any external provider exists. Mitigation: before the
  trait is merged, sketch (without building) how a GitHub Issues provider and
  a Linear provider would implement each method over `fabro-tracker`, and fix
  whatever does not fit. The ownership table in D5 is the part most likely to
  be wrong for a tracker that wants to own release assignment through
  milestones.
- **A repository's existing tags do not follow the suffix convention.** D10
  supports one tag shape. Tags of another shape are shown as untracked history
  and are not folded into a track, so such a project's first release under
  Fabro has no previous release to compare with and lists every commit. The
  person cutting can name the base tag by hand for that one release.
- **A customised changelog prompt produces a worse entry.** The project owns
  the prompt and template, so it can break them. The gate shows the drafted
  entry before anything is published, and the pack's defaults can be restored
  with `fabro repo init --force`.
- **App permission changes** for phase 3 need an owner to accept them on each
  installation. Phases 0 to 2 need none.
- **Commit-to-run mapping is incomplete** for squash merges made outside
  GitHub's merge button or history rewritten after merge. Such changes show as
  unplanned, which is the safe direction.
- **Anyone signed in can approve a release.** Accepted for now by the owner.
  D11 names the flags that will restrict it and keeps the check in one place.
  The gate's answer already records who gave it, so the audit trail exists
  before the flags do.

## 8. Fabro's own releases

Fabro is released by `cargo dev release` (a calendar-derived `0.<days>.<patch>`
version, a bump commit and a tag pushed together to `main`), built by GitHub
Actions, with the changelog written separately by a skill into
`docs/public/changelog/`.

The build, signing, images and the Homebrew tap stay in GitHub Actions. What
moves onto this capability is the part before the tag: the inventory, the
verification, the changelog entry and the approval.

- **Tracks.** Fabro has two already, and its tags already follow the suffix
  convention: stable (no suffix, the default) and nightly (suffix `nightly`,
  on a daily cadence). Its versions come from the calendar, so a nightly does
  not share a base version with the stable release that follows it (D10).
- **Changelog.** The release workflow writes the `docs/public/changelog/`
  entry, with `changelog_path = "docs/public/changelog/{date}.mdx"`,
  `file_per_release`, and a template carrying the `title` and `date` front
  matter those files use. The changelog skill and its watermark file are
  retired when this works; the range comes from the previous stable tag
  instead of a stored commit.
- **Order.** The changelog entry and the version bump are commits, so Fabro
  itself needs the release pull request mode (phase 2). Until then its tags,
  pushed by `cargo dev release`, appear in the phase 1 history as releases made
  outside Fabro, which exercises D3.

The product must not be shaped around this repository's Rust and Homebrew
mechanics; it is a test case, not the template.

## 9. The two assessments compared

Both assessments reached the same core design independently: the capability is
for users' projects first and Fabro's own releases second; a release is a
SQLite record for planning plus a workflow run for execution; links to runs
live in their own tables; trunk-based by default with no release branch;
deployment stays outside Fabro and is observed through GitHub; notes are
written from specs; releases sit under the project; GitHub Milestones are not
the store; and every release reconciles what was planned against what actually
merged.

Taken from Gemini's report:

- The App manifest facts: `contents: write` already covers tags and releases,
  `deployments` is absent and the `workflows` permission is refused by a test.
  This is why phases 0 to 2 need no permission change. Verified in
  `install.rs`.
- The release pull request mode, for protected branches and repositories with
  a version file. The first draft here had tag-only publishing.
- The multi-day gate as the sharpest risk, and the two-run fallback.
- The reconciliation named as planned and included, unplanned, planned and
  missing.
- Open question 3 (any signed-in user can approve).

Where this proposal differs from Gemini's, and why:

| Point | Gemini | Here | Reason |
|---|---|---|---|
| Release state | Eight stored states | Derived from the run and the tag (D2) | A stored state drifts from GitHub; Gemini lists that drift as a risk and this removes its cause. |
| First increment | Planning board and five tables, no way to release | The workflow, then the ledger, then planning | The workflow is usable alone and tests the risky assumptions; planning states depend on the ledger. |
| Release settings | A new `[release]` table in `project.toml` read by the catalog | The workflow's own `workflow.toml` and `ProjectSettings` | Avoids a third place for configuration and matches the rule that workflows carry their settings. |
| Planned item fields | Feature flag key and state, design URL, intent, flag sync | Title, slug, issue, release | Hand-entered fields with nothing to keep them true. |
| Project tabs | Five (Overview, Releases, Runs, Workflows, Settings) | Add Releases only | Less churn to a page that works. |
| Continuous delivery | A `strategy` field | A separate, later mode with no gate (D8) | It is a different flow, not a variant of the gated one. |

Points that were open between the two:

- Whether planned items belong in Fabro at all, or planning stays in GitHub
  Issues or Linear and Fabro only cuts and ships. Both assessments chose items
  in Fabro, and Gemini set out the case for the other side. The owner's
  decision takes both: items in Fabro by default, behind an interface a
  tracker can implement (D5).
- Whether teams without feature flags need a short-lived integration branch so
  several agent-built changes can be seen together before any reach the
  default branch. Revision 1 said no: use the `ready` or `draft` pull request
  modes to hold changes back, and cut from trunk. Gemini set out the case for
  it. The owner's decision: trunk stays the default, and integration branches
  are offered behind a feature flag (D12).

## 10. Open questions

The owner's decisions at the top settle the questions raised in earlier
revisions. What remains:

None. Questions about users, the admin and flags are in
`docs/internal/user-flags-plan.md`.

## 11. Sources

- Trunk-based development, branch for release:
  https://trunkbaseddevelopment.com/branch-for-release ,
  https://trunkbaseddevelopment.com/release-from-trunk
- DORA metrics: https://dora.dev/guides/dora-metrics/ ; trunk-based capability:
  https://dora.dev/capabilities/trunk-based-development/
- Linear Releases: https://linear.app/docs/releases ,
  https://linear.app/changelog/2026-04-30-releases ,
  https://github.com/linear/linear-release
- Shape Up: https://basecamp.com/shapeup
- Kargo concepts: https://docs.kargo.io/user-guide/core-concepts
- GitHub: generated release notes
  https://docs.github.com/en/repositories/releasing-projects-on-github/automatically-generated-release-notes ;
  deployments https://docs.github.com/en/rest/deployments/deployments ;
  environments https://docs.github.com/en/rest/deployments/environments ;
  merge queue
  https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/merging-a-pull-request-with-a-merge-queue
- Decoupling deploy from release (vendor sources):
  https://docs.getunleash.io/feature-flag-tutorials/use-cases/trunk-based-development ,
  https://launchdarkly.com/blog/release-management-guide/
- Release tooling (secondary comparisons): release-please
  https://github.com/googleapis/release-please , Changesets
  https://github.com/changesets/changesets , semantic-release
  https://github.com/semantic-release/semantic-release
- Review as the constraint for agent-written code (secondary):
  https://repowise.dev/blog/engineering/code-review-at-agent-scale ,
  https://ingenire.com/blog/fixing-ai-code-review-bottleneck
- From Gemini's report, not re-checked here: Fowler on feature toggles
  https://martinfowler.com/articles/feature-toggles.html , the DORA 2024 report
  https://dora.dev/research/2024/dora-report/ , Software Engineering at Google
  https://abseil.io/resources/swe-book

## Progress

Each phase records here what was built, with its commits, when it lands.

### Phase 0: the workflow (7e97bac11)

The sdlc pack has a `release` workflow, written by `fabro repo init --pack sdlc`
and cut with `fabro run release -I version=1.4.0` or from the launch dialog. It
pins the commit, lists what is in it, runs the shared checks, has an agent write
the changelog entry and the risk brief, asks a person, and creates the tag and
the GitHub Release. `prompts/changelog.md` and `changelog-template.md` are plain
files a project edits. The pack's README and the public docs describe it.

Tests: `workflow::release_pack` runs each command stage against a throwaway
repository and a fake GitHub; `scenario::release` runs the whole workflow on a
server, with typed feedback and a crash while the gate waits. Nothing has been
published to the real GitHub yet; phase 2 is the first time.

**What happens to a run that waits at a gate:**

- Nothing stops its sandbox. Petri turns Daytona's own auto-stop off for run
  sandboxes, Docker and local have none, and the server's idle stop touches
  finished runs only. So a waiting run also keeps its sandbox running, and it
  counts against the server's limit of concurrent runs.
- **A crash of the server and its worker is survived** (tested, local
  environment): the restarted server resumes the run, the gate asks again, and
  the answer runs the stages after it.
- **A graceful server stop is not** (tried by hand, same environment): shutdown
  marks every live run failed (`persist_shutdown_run_failures`). `fabro resume`
  is then accepted by the server, but the worker refuses with "run already
  finished" (`fabro-cli/src/commands/run/runner.rs`). An upgrade therefore ends
  every run that waits at a gate, `deliver` included. A release loses only the
  drafted entry, because running it again publishes what is missing, but this
  should be fixed before phase 1 docks the gate on the release page.
  **Fixed after phase 5** ("Keep a run that waits for a person across a
  server stop", the commit this branch is based on): a stopping server leaves
  a run that waits for a person in flight, kills its worker as a crash would,
  and the next server resumes it and asks again
  (`scenario::petri::a_run_waiting_at_a_gate_outlives_a_server_stop`). A run
  in the middle of a stage still ends with the server, because its worker has
  to end the stage's own processes.
- Not tried: a Daytona or Docker sandbox stopped from outside while the gate
  waits. From the code, the next stage fails, and a deleted sandbox cannot be
  resumed.

### Phase 1 (server)

The ledger is on the server: planned and past releases, what is in them, what is
unreleased, and a cut that starts the `release` workflow. The web pages are the
other half of the phase, below. The contract is in
`fabro-api.yaml` under the `Releases` tag, and the TypeScript client is
generated from it.

| Endpoint, under `/api/v1/projects/{id}` | What it does |
|---|---|
| `GET /release-tracks`, `GET`, `PUT /release-tracks/{track}` | The tracks. `production` is created on the first read. |
| `GET /unreleased?track=&refresh=` | The changes since the track's last release, and the suggested next version. |
| `GET /releases?track=&refresh=`, `POST /releases` | A page of releases with the untracked tags; plan one. |
| `GET`, `PUT`, `DELETE /releases/{release}` | One release with its changes. `{release}` is its id or its tag. |
| `POST /releases/{release}/cut` | Pin the branch head and start the release run. |

Where it is: `fabro-release` has the model, the versions, the status and the
store; `fabro-github/src/releases.rs` reads GitHub; and
`fabro-server/src/server/releases.rs` puts the record, the run and the tag
together, caches GitHub, and cuts. `fabro_release::permits` is the one place
that answers the six flags, and it lets every signed-in user through.

Choices the plan left open:

- **Version order.** Versions are compared number by number, and then by the
  number after the suffix. A calendar version is ordered the same way. A tag that
  is not exactly the prefix, the version in the track's scheme and the track's
  suffix is untracked: `v0.449.0-nightly.0` is, until there is a nightly track.
- **The next version** is the next minor in `semver`, `{year}.{month}.{n}` in
  `calver`, and the next number on a track with a suffix. Versions that are
  already planned are skipped.
- **A change is a commit on the first-parent line**, so a merged pull request is
  one change. The pull request comes from the message (`Merge pull request #n`,
  `(#n)`); GitHub is asked only for commits that name none, for at most the 100
  newest of a release.
- **Limits.** 5000 tags, the 1000 newest GitHub Releases, and the 1000 newest
  commits between two releases, merged side commits included. A list that was cut
  has `truncated: true`.
- **What is kept.** Tags, GitHub Releases and branch heads are read again after
  a minute, after a push webhook for a branch or a tag, on `refresh=true`, at a
  cut, and when a release run ended since they were read. The changes of a
  published release are stored in `release_changes` with the two commits they
  are between, and used while the tags still name those commits.
- **A cut** reads the tags and the head from GitHub, not from the cache. The base
  is the highest version below this one on the track; `base_tag` in the request
  overrides it, for a repository whose old tags fit no track. It takes the
  highest version without asking whether the commit is in the branch's history.
- **A cancelled release** can be restored, and has to be before it can be cut. A
  release whose version changes after its run failed is planned again.
- **A run that was retried** stands for its retry. A run that was deleted leaves
  its release planned.
- **Reading needs no flag.** D11 has none for it, so the `GET`s need only a
  signed-in user.
- **Runs are found by pull request** with one query over a new expression index
  on `runs`, not a column.

Tests: the store, including 16 first reads at once; tag and version rules; each
row of D2; the GitHub calls against scripted pages; and the endpoints against a
fake GitHub that pages and compares like the real one. Nothing has run against
the real GitHub.

Known limits:

- **A release whose tag was made and whose GitHub Release was not** counts as
  published, with `url: null`. It cannot be cut again, because its tag exists;
  retrying the run publishes the rest.
- **Finding the pull request of an unnamed commit needs `pull_requests: read`**,
  which the App already has. A token without it still lists the changes, without
  those pull requests, and such a list is not stored.
- Stopping the server ended a release run that waited at its gate, as phase 0
  found. It no longer does; see the note there.

### Phase 1 (web)

A project has a Releases tab, each release has a page, and both work in demo
mode. The public docs are in `docs/public/core-concepts/releases.mdx`.

| Page | What it does |
|---|---|
| `/projects/:id` | Overview and Releases tabs, and a card for the release that needs attention: the one waiting, else the one being cut, else the next planned, else the last published. |
| `/projects/:id/releases` | What is unreleased, with "Cut release" and "Refresh"; planned and open releases; the history, with releases made outside Fabro; tags that fit no track. |
| `/projects/:id/releases/:release` | Status, details, changes, and what the status calls for: the stage and the run, the gate, the failure and "Cut again", or the notes and the GitHub Release. Edit, cancel, restore and delete. |
| `/projects/:id/settings` | A Releases panel for the default track: name, tag prefix, version scheme and workflow. |

Where it is, in `apps/fabro-web/app`: `routes/project-releases.tsx`,
`routes/project-release.tsx`, `components/releases/`, and
`components/projects/releases-panel.tsx`. `lib/releases.ts` has the rules, among
them the message for each refusal of the API, and `lib/release-events.ts` keeps
the pages current.

Choices the plan left open:

- **The gate is the run page's own dock**, with its queries and its answers. The
  draft notes and the risk brief are read from the question's `context_display`,
  split at the markers the workflow's `entry_ok` stage looks for. A workflow that
  shows something else has it shown whole.
- **Nothing polls for a release.** The pages listen to the run stream the app
  already has open, and read the release again when its run changes status, stage
  or question.
- **Cutting a new version plans it first and then cuts it.** If only the cut is
  refused, the planned release stays, and trying again cuts that one.
- **A failed release says that it can be cut again**, also when the server was
  stopped while it waited.

The server changed only in demo mode: the demo's release runs have a page, the
waiting one has its question and draft and is in the attention list, and a new
release that was cut can be followed.

Tests: `routes/release-pages.test.tsx` drives both pages over a stubbed API, in
each status, through a cut, its refusals and an answered gate. The demo pages
were also checked in a browser, at desktop and phone width. No page has been
used with a real release run or the real GitHub.

Known limits:

- **There is no track switcher**, because no second track can be added yet. The
  pages show the default track.
- **A repository whose old tags fit no track** cannot choose its base in the web
  UI. `base_tag` is only in the API.
- **Without a stream item, a page is not refreshed.** A release made on GitHub
  while the list is open shows after a reload or "Refresh".

### Phase 2 (server)

What goes into a release can be planned, a project can have more tracks, and a
release is cut on its date. The web pages and the release pull request mode are
not part of this. The contract is in `fabro-api.yaml` under the `Releases` tag.

| Endpoint, under `/api/v1/projects/{id}` | What it does |
|---|---|
| `POST /release-tracks`, `DELETE /release-tracks/{track}` | Add a track; delete one that is not the default and has no planned release or active run. |
| `PUT /release-tracks/{track}` | Now also `cadence`, `cut`, `promotes_from` and `is_default`. |
| `GET`, `POST /planned-items` | The items, for one release with `release=`, or in none with `unscheduled=true`; add one. |
| `GET`, `PATCH`, `DELETE /planned-items/{key}` | One item with its runs and how far it has got. |
| `POST /planned-items/{key}/runs`, `DELETE …/runs/{run_id}` | Attach a run; take one off. |
| `PUT`, `DELETE /releases/{release}/carry-over/{key}` | Choose where a missing item goes; drop the choice. |
| `POST /runs` | `planned_item: {provider, key}` starts the run for an item. |
| `GET /releases/{release}` | Now with `plan` (the items and the reconciliation) and `schedule` (when it is due). |
| `GET /attention` | Now with `release_due`, which has a `release_id` and no `run_id`. |

Where it is: `fabro-release/src/planning.rs` has the trait,
`planning/fabro.rs` the default provider, and `planning/view.rs` the derived
states; the server's `releases/planning.rs` puts items, runs and Git together,
and `releases/schedule.rs` does what happens without anyone asking.

**The three choices about dates:**

- **Time zone: UTC.** A target date is a day in UTC. The release is due when that
  day starts, or at the time the track's cadence names when the cadence falls on
  that day. Automations use UTC too, and a project has no time zone.
- **A missed date is made up for.** The scheduler's first round after a start cuts
  what became due meanwhile, from the branch head at that moment. A date in the
  past is due at once. Every release still waits at its gate.
- **A refused automatic cut is said, and tried again every hour.** The refusal is
  stored on the release (`schedule.refusal`), so a restart does not retry early.
  The release is listed as `release_due` until it is cut, or its date or version
  changes. Two releases of one track are not cut at once: the second is refused
  with `release_track_busy`. A cut whose run fails is not cut again by itself.

Other choices the plan left open:

- **An item's state is that of its run that is furthest behind.** An item with one
  pull request merged and another open is in review. A closed pull request counts
  for nothing, so abandoned work does not hold an item back. When GitHub cannot
  be read, a pull request is `unknown` and its item in review.
- **"Released" means on the item's own track**: the one of the release it is in,
  else the default one. `shipped_in` has every track.
- **A run started from an item gets `slug` and `request`** when the workflow has
  those inputs and the caller did not set them. A run that was taken off an item
  stays off, even when its slug matches.
- **The settlement.** Once a recorded release is published, the server does three
  things, once: it plans the next release if the track has a cadence and none is
  planned, moves the missing items, and tells the provider what was released. A
  provider or GitHub that fails is asked again after ten minutes. The first
  release on a cadence is planned by a person.
- **On a suffixed track** the suggested version is a prerelease of the next planned
  release of the main track. Its plan also shows that release's items, and moves
  none of them.
- **A track cannot be deleted** while another names it in `promotes_from`. A
  suffix cannot change.
- **The cut sends `planned_items`** with each item's key, title, slug, link and
  pull requests, for the items that are not out yet. The pack's inventory stage
  now matches an item by its pull requests first. A project that already has the
  workflow keeps matching by slug, issue and title.

After an upgrade, planned releases that already have a target date are cut on it,
because `automatic` is the default. One whose date has passed is cut at once.

Demo mode has all of it on `api-server`: an item in every state, a release with
all three groups of the reconciliation, a beta track with history, and a beta
that is due.

Tests: the provider contract; every state; the reconciliation and carry-over,
with a choice per item, with a provider that can only be read and with one that
is down; tracks that take over existing tags; and the schedule, with the time
given by the test. Nothing has run against the real GitHub or a real release run.

Known limits:

- **A commit a person made, with no run, cannot be tied to an item.** It is in
  "unplanned", and its item stays missing until a run is attached.
- **At most 50 releases of a track are searched for a pull request**, and the
  changes of 10 are worked out for one request. The next request goes on.
- **The item list is not paged.**
- **A cadence is a plain cron expression**, so "every second Thursday" of any two
  weeks cannot be written. The second Thursday of a month can: `0 9 * * 4#2`.
- **Items stay in a release that was cancelled** until someone moves them.
- **`promotes_from` is recorded and orders nothing** until promotion (phase 3).
- **`PlannedItemProgress::Merged` is never reported**; only a release is.

### Phase 2 (release pull request mode)

A project can keep its changelog, its version, or both in the repository. An
approved release is then a commit and a pull request, and the tag and the GitHub
Release follow the merge. With neither configured, the `release` workflow
commits nothing and publishes as before.

| Input in `workflow.toml` | What it does |
|---|---|
| `changelog_path` | Where the entry also goes. Empty by default. `{date}` and `{version}` are filled in. |
| `changelog_mode` | `prepend` (one file) or `file_per_release`. |
| `bump_command` | A shell command that writes the version, given as `$VERSION` and `$TAG`. Empty by default. |
| `branch` | The base of the pull request. The server fills in the track's branch. |

**How a release goes, end to end:**

1. After the checks, `earlier` looks for an approval of this tag that a previous
   run left on GitHub, and `prepare` runs the bump in a clean copy of the
   candidate. A bump that fails therefore fails before anyone is asked.
2. After the approval, `propose` makes one commit on the pinned `head_sha`: the
   verified files, the bump and the entry. It pushes the commit to
   `fabro/release/<tag>` and opens the pull request, and the run ends. The
   commit's last line is `Fabro-Release: <tag>`.
3. The release is `approved`. Its `pull_request` says where the pull request is
   and what is in the way.
4. After the merge **the server creates the tag and the GitHub Release**
   (`releases/publish.rs`), and then settles the release as any other.

**Which commit gets the tag.** The approved commit, when it is in the history of
the merge: a merge commit or a fast-forward, also after the branch moved.
Otherwise the commit the merge left, if its tree is the approved tree.
Otherwise nothing is published, and the release fails with what to do. The server
also refuses when the pull request no longer ends with the commit the run
reported, when it merges into another branch than the track's, and when the
commit is not a release commit on top of the `head_sha` that was cut.

Choices the plan left open:

- **The server learns the approved commit from the run**, from the context update
  `release_pull_request` in its projection, and not from the pull request, which
  anyone with write access can push to.
- **When the server looks.** After a push webhook for the repository, when someone
  opens the releases, and else every five minutes for as long as the pull request
  is open. A failed try is repeated after ten minutes, a refused or closed one
  after an hour. A refusal is remembered in memory only, so a restart looks again.
- **A release that was cut without the server** (`fabro run release`) has no
  record. Running the workflow again after the merge publishes it, under the same
  rules for the tag, and asks nobody. The checks run again first: they are a goal
  gate, and no run ends well without them.
- **Closed without merging: `failed`**, with "reopen and merge it, or cut the
  release again" as its failure. Reopening makes it `approved` again.
  Cancelling an approved release keeps a later merge from publishing it.
- **An automatic cut waits** while an approved release of the same track is not
  merged (`release_track_busy`).
- **The mode follows from the path at init**: a path with a placeholder is
  `file_per_release`. The question has three answers: the GitHub Releases only,
  one file, a file per release. `fabro repo init --changelog <path>` answers it
  without a terminal, and `changelog_path` does in the setup API.
- **The date is the day of the cut**, in UTC, so a second try writes the same file.
- **An entry replaces what the file already says about its version**, and front
  matter goes only into a file of its own.
- **A release's own commit and the merge of its pull request are not changes**, in
  the inventory and in the ledger.

Tests: `workflow::release_pack` runs each stage against a throwaway repository,
with both modes, the bump, a merge commit, a fast-forward, a rebase, a squash
with and without the branch having moved, a closed pull request, and everything
twice. `scenario::release` runs the workflow twice in the engine, before and
after the merge. The server's tests do the same for its half against a fake
GitHub, with the status at each step and publications that were cut short.
Nothing has run against the real GitHub, and no single test has both halves.

Known limits:

- **GitHub's "Rebase and merge" always writes a new commit**, so it behaves as a
  squash does. The pull request's text asks for a merge commit; the repository's
  settings have to allow one.
- **Nothing merges the release pull request by itself**, and its checks are the
  repository's own.
- **The release commit is not signed**, so a branch rule that requires signatures
  blocks its merge.
- **Stages that a project adds after `publish`** do not run when the server
  publishes. A build that starts from the tag does.
- **The approval is lost with the run.** Deleting the run of an approved release
  makes it planned again, and the server no longer publishes its merge.
- **A project that already has the workflow** has to take the new one, with
  `fabro repo init --pack sdlc --force` or by hand.

### Phase 2 (web)

Planning, tracks, dates and approved releases have their pages, in demo mode too.
This closes phase 2, and the two limits of phase 1 about tracks and old tags.

| Page | What was added |
|---|---|
| `/projects/:id` | The attention list names releases: "Release" for one at its gate, "Release due" and "Merge" for an approved one. The launch dialog has a picker of planned items. |
| `/projects/:id/releases` | A track switcher (`?track=`) when there is more than one track, the unscheduled items, each open release's progress, and the tag a first release follows in the cut dialog. |
| `/projects/:id/releases/:release` | The planned items, or once it was cut the reconciliation with where each missing item goes; when it is cut and why a cut was refused; what to do about an approved release. |
| `/projects/:id/settings` | Every track: cadence, cut, default, add and delete. |
| Every page | The badge at the top counts whatever waits for a person, and calls a release a release. |

Where it is, in `apps/fabro-web/app`: `components/releases/planned-items.tsx`,
`plan-panel.tsx`, `item-dialogs.tsx` and `use-plan-writes.ts`;
`components/projects/releases-panel.tsx` and `launch-dialog.tsx`; and
`lib/planning.ts`.

The server changed in three small ways, spec first:

- `GET /attention` has the kind `release_approved`, and `release_id` on a run
  that cuts a release (`releases/attention.rs`).
- A change's run has `cost_usd_micros`, from a column of the same query.
- The demo has an approved release.

Choices the plan left open:

- **The attention list reads no GitHub for an approved release.** It uses what was
  last read, so an entry can stay for up to a minute after the merge with
  webhooks, and about six without.
- **After the cut the reconciliation replaces the item list**, so that no item is
  shown twice. The rows are the same, with their actions, until the release is
  published. Then they are only shown.
- **Only what the provider's capabilities allow is offered.** Starting a workflow
  and attaching a run are Fabro's own and always there.
- **A page that waits for something with no stream item is read every 30
  seconds**: an approved release, and one that Fabro is about to cut.

Tests: `routes/release-pages.test.tsx` drives planning, reconciliation, tracks and
dates over a stubbed API; the settings, the launch dialog, the attention list and
the badge have tests of their own. The demo pages were checked in a browser at
desktop and phone width. No page has been used with a real release run or the real
GitHub.

Known limits:

- **For each change, the approver does not see** its spec, its size, or who
  answered its gates and whether they were auto-approved. The run summary has none
  of them, so each would take a request per row. The run is linked.
- **The verification result is not a field**: it is the stage the run has passed,
  and what the risk brief says.
- **`branch` and `deploy_target` of a track are not in the settings.**
- **The first base is chosen from the 100 tags the API lists.**
- **Attaching a run offers the 50 newest runs of the project**, or takes an id.
- **The runs table on a project's overview is wider than a phone**, as before.

### Phase 3 (server)

Fabro shows where a release runs, promotes a release from one track to another,
rolls one back with a workflow, and tells Slack. The web pages are not part of
this; the web app only knows the new status and the Slack switches. The contract
is in `fabro-api.yaml` under the `Releases` tag.

| Endpoint, under `/api/v1/projects/{id}` | What it does |
|---|---|
| `POST /releases/{release}/promote` | Cut a release on the promoting track at the commit of this one. |
| `POST /releases/{release}/rollback` | Start the `rollback` workflow for this release. |
| `GET /releases/{release}/deployments` | Every deployment of it that GitHub knows. |
| `POST /releases/{release}/cut` | Now with `from_branch`, and refused without it on a promoting track. |
| `GET /releases`, `GET /releases/{release}` | Now with the status `deployed`, and `deployments`, `promoted_from`, `promoted_to`, `can_promote_to`, `candidate` and `rollbacks`. |
| `GET /unreleased` | Now with `candidate`, the newest release that can be promoted. |
| `PUT /release-tracks/{track}` | Now also `deploy_target`. |

Where it is: `fabro-release/src/deployment.rs` places deployments and is pure;
`fabro-github/src/deployments.rs` reads them; the server has
`releases/deployments.rs`, `promotion.rs`, `rollback.rs` and `notify.rs`. The
migration is `2026122104_release_deployment.sql`.

**Deployments:**

- **A deployment belongs to the release whose tag it names, else to one on its
  commit.** When several releases are on the commit, as after a promotion, it is
  the one whose track deploys to that target.
- **`deployed` is the release that runs on its track's deploy target now.** A
  track without a target has none: its releases stay `published`. So does a
  release that was replaced; its deployment then has `ended_at` and
  `replaced_by`. A deployment that is going or failed changes nothing. Those on
  other targets are listed and give no status.
- **One GraphQL request reads all of a repository**: the newest 100 deployments,
  and the newest 100 of each deploy target, with their statuses. It is kept for a
  minute like the rest, and a `deployment_status` webhook drops it. Without
  webhooks the cache's minute is the fallback for a reader, and the release round
  looks every five minutes for the projects that have something to tell Slack.
  There is no second timer.
- **They have a token of their own**, asked with `deployments: read`. A refusal
  costs the releases nothing but this: `deployments.unavailable` has
  `missing_permission`, and the GitHub settings panel names the permission and
  the event. When GitHub fails, it is `github_error` with what was known before.

**Promotion:**

- **A cut from the branch on a promoting track is refused** (`promotion_required`)
  unless it says `from_branch: true`. A fix that cannot wait for a beta needs a
  way, and it should not be the one taken by mistake.
- **The promoted version is the base version**: `1.4.0-beta.2` becomes `1.4.0`, or
  the next free prerelease on a track with a suffix. A release planned with that
  version is cut; else one is added, and removed again if the cut is refused.
- **The two refer to each other by tag.** The cut stores `promoted_from`;
  `promoted_to` is read back from the cuts. A tag is what a release made outside
  Fabro has too.
- **Everything runs again**: the checks, an entry since the last release of the
  promoting track, a new approval.
- **After a failed run, "cut" takes the same candidate.**
- **On its date** such a release is cut from the newest published candidate with
  its base version. Without one the cut is refused (`candidate_not_found`), shown
  and tried again each hour, as other refusals are. It never takes the branch.
- **With the release pull request mode** the new commit goes on top of the
  candidate, which may itself be a release commit with the beta's entry. The entry
  of the promoted release goes above it. Neither commit counts as a change. The
  pull request needs a merge commit, as before.

**Rollback:**

- **Rolling back is deploying an earlier release again, and there is one path for
  it**, the workflow. It is D10's "promoting an earlier candidate" without the
  cut: no version, no tag and no release are made. The status follows what
  GitHub then reports, so a rollback that Fabro did not start looks the same.
- **It goes back to what ran on the target before**, when that is known and an
  earlier release of the track, else to the release before. `to` names another.
- **`rollback_command`** in the workflow's `workflow.toml` is the one place for the
  project's command. It gets the release in `$TAG`, `$VERSION` and `$COMMIT`, and
  not Fabro's GitHub token. Empty, as at init, means a revert pull request.
- **No model takes part.** The summary and the warning about migrations come from
  Git, so they are there at once. Migrations are found by their path.
- **The revert is made before anyone is asked**, so one that conflicts costs no
  approval. It takes out the difference between the two tags and keeps later work.
- **`release_rollbacks`** has a row for each: the run, both releases, the target,
  who and when. Whether it worked is read from the run (`rolled_back` after a
  command, `revert_proposed` after a pull request). It survives the deletion of
  the run and of the release, for D9.
- **A track has one rollback at a time** (`rollback_active`).

**Slack:** five events in the project's `notify` setting, off by default:
`release.waiting`, `.published`, `.deployed`, `.failed` and `.rolled_back`.

- **The round sends them, not the place where something happens**, so a release
  made by hand and one that changed while the server was down are told too.
- **Once.** `release_notifications` is written before the message is sent, and
  taken back when Slack refuses it. A crash between the two loses the message; it
  is never sent twice.
- **Only news**: nothing from before the event was turned on, nothing older than
  seven days. A run that a person cancelled is not told as failed. One that was
  held is.
- The question of the gate, with its buttons, is still posted as for any run.

Demo mode has all of it on `api-server`: both tracks with deploy targets, a
production release that replaced another and has a rollback under way, one that was
rolled back, betas that can be and that were promoted, and one with deployments
that cannot be read.

Tests: placing deployments, as pure functions; the server's half against a fake
GitHub and a fake Slack, with the webhook and the poll, a missing permission, each
refusal, and a restart between two rounds; each stage of the `rollback` workflow
against a throwaway repository, with and without a command; and the workflow in
the engine up to the revert pull request. Nothing has run against the real GitHub
or Slack.

Known limits:

- **Not checked with the real GitHub**: how a deployment names a tag in GraphQL, and
  the order of statuses that share a second. If the first differs, the commit
  still ties the deployment to its release.
- **A deployment that names neither a tag nor a release's commit** belongs to no
  release, such as one of a merge commit that came after the tag.
- **Older deployments than the newest 100 of a target** are not read
  (`truncated`).
- **A revert also takes out the undone release's changelog entry and version**
  when the repository keeps them.
- **A revert that touches `.github/workflows/` is refused**: Fabro's token may not
  write there.
- **`fabro run rollback` from the command line leaves no record**, as
  `fabro run release` leaves none.
- **Two promoted entries can conflict** in the changelog when the branch has moved.
  The release pull request then has to be merged by hand, with a merge commit.
- **A project that already has the pack** gets the workflow with
  `fabro repo init --pack sdlc --force` or by hand. Without it a rollback is
  refused with `workflow_not_found`.

### Phase 3 (web)

Where releases run, promotion and rollback have their pages, in demo mode too.
This closes phase 3.

| Page | What was added |
|---|---|
| `/projects/:id` | The release card says which release runs on each track's deploy target, and since when. The attention list labels a rollback that waits for a person "Rollback". |
| `/projects/:id/releases` | A "Deploy target" panel with what runs there now and what is being deployed. On a promoting track the unreleased section shows the candidate, and "Cut release" promotes it; the branch's changes are folded below, with "Cut from the branch…". |
| `/projects/:id/releases/:release` | "Deploy targets": the last deployment to each target, with its state, since when, what it replaced and what replaced it, and links to it and its log; every deployment behind "Show all deployments", read only when opened. "Promote", with the track to choose when there are several. "Roll back", with the release to go back to. A "Rollbacks" panel with each one's status, the pull request of a proposed revert, and the gate of the one that waits docked at the bottom. A due release with `candidate_not_found` says what is missing. |
| `/projects/:id/settings` | A track's deploy target, in the panel and when adding a track. "Promotes from" in place of "Tried first on". The Slack switches are split into runs and releases, and say that release messages are off until turned on. |
| Every page | The badge counts a rollback that waits for a person, and its menu labels it. `deployments.unavailable` is explained where deployments would be: a missing permission names the App's owner and links to the project's settings. |

Where it is, in `apps/fabro-web/app`: `components/releases/deployments-panel.tsx`,
`promote-dialog.tsx`, `rollback-dialog.tsx`, `rollbacks-panel.tsx`,
`candidate-panel.tsx` and `base-tag-field.tsx`; `lib/deployments.ts`; and the
three release routes.

The server changed in one small way, spec first: `AttentionItem` has a required
`rollback`, true on a run that rolls a release back, whose `release_id` is then the
release rolled back (its record id, or its tag when it was made outside Fabro).
`releases/attention.rs` finds it in the project's rollbacks and follows retried
runs. The demo's rollback of `v1.4.0` now waits for approval with a question of its
own, so the docked gate and the attention entry show in demo mode.

Choices the plan left open:

- **The candidate is promoted with the button that cuts.** On a promoting track
  "Cut release" opens the promote dialog, so the usual way is the safe one. Cutting
  from the branch is a secondary button that opens the cut dialog with a warning.
- **The rollback dialog always sends `to`.** The release it shows as the default is
  the one that is sent, so nobody approves going back to another release than the
  one they read. It is the one that ran before, else the previous release, as the
  server would choose.
- **"Roll back" is off while a rollback of the release is under way**, and offered
  on every published release; the server says why it refuses the rest.
- **The deployments list is its own request**, made when it is opened, and kept with
  the release's other keys so it is refreshed with them.

Tests: `routes/release-pages.test.tsx` has each deployment state, a replaced
release, each reason deployments are unavailable, the list read on demand,
promotion to one and to several tracks with its refusals, the candidate and the
branch override, a rollback to the default and to a chosen release, each rollback
status, the docked gate and the refusals; the attention list, the badge and the
settings have tests of their own; `lib/releases.test.ts` has the new polling. The
demo pages were opened in a browser at desktop and phone width: the Releases tab,
the overview, the pages of `v1.4.0`, `v1.3.0`, `v1.4.0-beta.1` and `v1.6.0`, the
settings, the badge's menu, and the promote, rollback and both cut dialogs. No
page has been used with a real release, a real deployment or the real GitHub.

Known limits:

- **Writes in demo mode are not kept**, so a promotion or rollback started there is
  gone at the next read.
- **The rollback dialog offers the releases on the track's first page** (50). An
  older one can be named through the API.
- **A deployment that names neither a tag nor a release's commit is not shown**, as
  the server does not tie it to a release.
- **The badge calls a rollback a release** in its count ("4 releases are waiting
  for a person"); the menu labels it.
- **`branch` of a track is not in the settings**, as before (phase 5).
- **The runs table on a project's overview is wider than a phone**, as before.

### Phase 4 (metrics)

Release metrics for a track over a period, and for one published release, from
one endpoint, with a Metrics view under the Releases tab and figures on a
published release's page, in demo mode too. This closes phase 4.

| Endpoint, under `/api/v1/projects/{id}` | What it does |
|---|---|
| `GET /release-metrics?track=&days=` | The track's measures over the last `days` (1 to 3650, 90 by default): aggregates, one point per release oldest first, and for each measure how many releases it covers and how many it left out, by reason. Any signed-in user. |
| `GET /release-metrics?release={tag}` | The same for that one published release, which is what its page shows. |

The response is `ReleaseMetrics`: `track_id`, `from`, `to`, `releases`, `undated`,
`lead_time`, `deploy_lead_time` (null on a track without a deploy target),
`unplanned`, `recut`, `rolled_back`, `gate_answers`, `cost` and `series`. Each
measure has `covered` and `left_out`, a list of `{reason, releases}`; the reasons
are `undated`, `not_recorded`, `run_missing`, `changes_unknown`,
`changes_truncated`, `no_run_changes`, `not_deployed`, `nothing_planned`,
`plan_unavailable` and `no_cost`. A bad `days` is 400 `invalid_period`; an
unknown track or release is 404.

Where it is: the definitions are pure, in `fabro-release/src/metrics.rs`, and its
types are the API's (`with_replacement`). The server gathers the facts in
`server/releases/metrics.rs` and the handler is in `handler/releases.rs`.
`fabro-store` gained `release_runs_by_tag_input` and `answer_counts`, and
`runs_by_pull_request` now reads in chunks of 500. Migration
`2026122105_release_metrics.sql` adds one index,
`platform_records_by_tag_input`, on the `tag` input of `run.created` records.
No column was added. The demo is `demo/release_metrics.rs`. The web side is
`routes/project-release-metrics.tsx`, `components/releases/metrics.tsx` and
`lib/release-metrics.ts`.

The definitions, as served, in the docs and behind "How this is counted":

| Measure | Definition |
|---|---|
| Releases (frequency) | The track's published releases whose publication falls in `from <= at < to`, those made outside Fabro included. Publication is the GitHub Release's `published_at`, else the `completed_at` of the run the record names. A release with neither is counted in `undated` and is in no period; `release=` still gives its own figures. Shown as a count and a rate a week. |
| Lead time to release | For each change of a release whose pull request has a Fabro run: publication minus the creation of the first run on that pull request (the time in its run id). The median over all such changes of the period pooled, not a median of medians. A change whose first run began after the publication counts as a change without a run. |
| Lead time to deployment | The same to the first `deployed_at` of the release on the track's deploy target, among the deployments the board read. Null on a track without a target; `not_deployed` for a release not seen there. |
| Unplanned changes | Of the changes of a release Fabro recorded and that had items planned into it: those whose pull request is no planned item's run, as the reconciliation decides. Pooled count over pooled changes. A change without a run is unplanned. |
| Cut more than once | Releases Fabro recorded with more than one release run. Release runs are the runs created with the release's tag as the `tag` input (and a `head_sha`), retries and cuts again included, together with the run the record names now. |
| Rolled back | Releases with a rollback started through Fabro, whatever its outcome. Covers every release. |
| Gate answers | The `interview.answered` records of a release's runs, summed. The page shows the mean per covered release. |
| Cost per release | The known costs of the first runs behind a release's changes and of its release runs, each run counted once. Median per release, total, and the count of runs with no known cost. |

Choices the plan left open:

- **What a change without a run contributes.** Nothing to a lead time, since it
  has no start, and the count of such changes is reported with it. It does count
  in a release's changes, as unplanned, and it costs nothing.
- **Which releases count.** Every published release of the track, made outside
  Fabro or not. Measures that need a record (unplanned, cut more than once, gate
  answers) leave the others out as `not_recorded`.
- **A truncated change list** (`changes_truncated`) is left out of lead time,
  unplanned and cost: its oldest changes, the ones with the longest lead times,
  are the ones missing, so a figure from it would be biased, not just thin.
- **Medians for lead time and cost**, because one long-lived pull request or one
  expensive release would move a mean a long way. Gate answers use the mean, as
  most releases have one or two answers and a median would hide the ones that
  needed more. The median of an even count is the floor of the middle two's mean.
- **A release nothing was planned into is left out of unplanned changes**
  (`nothing_planned`), not counted as all unplanned: a project that does not plan
  would otherwise read as 100% unplanned. A planning provider that fails leaves
  every release out as `plan_unavailable` rather than failing the request.
- **Never zero for unknown.** A release a measure cannot know is left out and
  counted under its reason. A release with no Fabro run at all costs $0, which
  is known; a release with runs none of which has a cost is left out as
  `no_cost`.
- **A published release whose changes were never worked out** is left out as
  `changes_unknown` of the measures that need its changes, and stays in the
  others. After the response, up to 10 such releases of the request, newest
  first, are worked out in the background, one project at a time; the next read
  has them. Stored changes count only while their head and base commits still
  match the tags.
- **No GitHub call per release.** Tags, GitHub Releases and deployments are what
  the board reads for every release request (cached for a minute); the rest is
  read in a fixed number of queries: the stored changes, the runs of their pull
  requests, the runs created with each tag, their answer counts, and one call to
  the planning provider.
- **Thin data.** A sparkline is drawn only when four releases have a value for
  that measure; fewer say "Too few releases for a trend", and fewer than four
  releases in the period add a note that the numbers show what happened, not a
  trend. A period with no releases is an empty state, with the undated count.
- **Periods offered** are 30 days, 90 days and a year; the API takes any number
  of days up to ten years.
- **The release page's figures** are a "Figures" panel on a published or deployed
  release, with the reason in words for each figure it cannot give, and a link
  to the track's metrics.

Demo mode: the production track has eight releases from 15 December 2025 to 25
February 2026, with a recut, two rollbacks, three releases made outside Fabro,
one whose changes are not worked out and deployments; the beta track has three,
too few for a trend. Every release measured is one the demo's release list has,
under the same id, date and record, so the table's links open it; five older
production releases (v1.0.0 to v1.2.1) were added to the list for this. The demo
measures against a fixed clock, 10 March 2026, so its 90 days take in its history.
The browser check was made against a temporary server (its own storage directory
and settings, port 38517, dev token, demo cookie), stopped afterwards: the Metrics
view of both tracks at desktop and phone width, the period and track links, the
table's links, and the Figures panel of v1.1.0.

Tests: `fabro-release/src/metrics_tests.rs` has each measure on hand-built
histories (the period bounds, pooled medians, deployment, unplanned with and
without a plan, recuts, answers, costs with unpriced runs, an empty period, an
undated release, a run that began after its release). `handler/release_metrics_tests.rs`
has the endpoint's parameters and refusals, what is left out and why with no
GitHub request made, changes worked out after the response, planned items
making other changes unplanned, the demo, and a history of 300 releases, 3,000
changes and 3,000 runs read in under two seconds with `EXPLAIN QUERY PLAN`
showing `platform_records_by_tag_input`, `platform_records_by_kind` and
`runs_by_pull_request` on a migrated database. `fabro-api` checks the types are
the domain's and the JSON matches the schema. In the web app,
`routes/release-metrics.test.tsx` has the page with plenty of data, two releases
and none, a track with a deploy target, a refusal, and a release page's figures
with and without what they need; `lib/release-metrics.test.ts` has the wording.

Known limits:

- **The releases measured are the ones the board reads**, the same as the
  Releases tab's history.
- **A rollback or deployment done outside Fabro or GitHub deployments is not
  seen.**
- **Lead time starts at the first run on a pull request.** A change worked on
  before its first Fabro run looks shorter than it was.
- **Cost counts a change's first run only**, not every run on its pull request.
- **Changes are worked out 10 releases per read**, so a project with a long
  history that was never worked out fills in over several reads.
- **The demo's figures do not change with the date**, as its clock is fixed.
- **The demo's older releases are thinner on their own pages than in their
  figures**: they have no deployments, planned items or release run there, while
  the metrics give them deployments, a plan and cuts.

### Phase 5 (integration branches)

A track can cut from a standing integration branch, behind the
`releases.integration_branches` flag, with the landing of each published
release on the default branch, in the server, the web app and demo mode.
Built against D12; where it differs is under Departures.

**The flag.** `fabro_release::permits(principal, ReleaseAction)` is the one
place that answers: the five permission actions pass for every signed-in user,
and `IntegrationBranches` (`is_feature()`) only for a user whose `auth_method`
is `dev_token`. Nothing that is not a user passes anything. `held_flags`
lists what a principal holds, and `GET /api/v1/auth/me` returns it as `flags`
(`["releases.plan", …, "releases.integration_branches"]` for the dev-token
user, without the last for a GitHub user). The web app keeps the list in a
`FlagsProvider` beside the demo-mode one (`app/lib/flags.tsx`); the `branch`
field is shown when the user holds the flag or in demo mode. When users hold
flags, `permits` changes and nothing else.

**API.**

| Where | What |
|---|---|
| `PUT /release-tracks/{track}`, `POST /release-tracks` | `branch` is accepted. Omitted on a replace keeps it; `null` or the default branch's name is the default branch. Naming a branch the track does not have needs the flag: 403 `integration_branches_off`. A name that is no valid branch, or under `fabro/`: 422 `invalid_branch`. Changing or removing it while a cut runs: 409 `release_track_in_use`; while the branch has commits the default branch does not: 409 `integration_branch_not_level`. The branch is created from the default branch's head when GitHub lacks it (502 `integration_branch_not_created` when that fails, 422 `branch_not_found` for a repository with no commit). Keeping the branch, or going back to the default branch, needs no flag. |
| `Release.landing` | `ReleaseLanding {branch, into, state, pull_request, level, problem}`, null for a release cut from the default branch or not yet published. `state` is `not_opened`, `open`, `closed`, `merged` (on the default branch, branch not level yet) or `landed`. `level` is `{method: fast_forward | merge_back | none, problem}`. |
| `Release.divergence`, `UnreleasedChanges.divergence` | `BranchDivergence {branch, default_branch, exists, ahead_by, behind_by}` for a track with an integration branch, on one release's page and on the unreleased list; null otherwise and in lists. |
| `ReleaseReconciliation.wrong_branch` | `WrongBranchItem {key, pull_request, merged_into, expected}`: missing items whose merged pull request's base is not the branch the release is cut from. |
| `UnreleasedChanges.branch` | Already there; now the track's branch. |
| `AuthMeResponse.flags` | The flags the user holds. |

**How it works.** The cut records the branch it was cut from
(`releases.cut_branch`, migration `2026122106_integration_branches.sql`, which
also adds `landing_number`, `landing_url`, `landed_at_ms`, `landed_level` and a
partial index of releases that wait to land). A release lands from where it
was cut even if the track changes. Each automation round, after publishing and
settling, `releases/landing.rs::land_all` looks at the releases that were cut
from an integration branch, are settled and not landed:

1. No landing yet: if the released commit is already in the default branch's
   history (merged by hand) the release is treated as merged. Otherwise Fabro
   creates `fabro/land/<tag>` at the released commit (refusing when that
   branch exists elsewhere), finds or opens a pull request from it to the
   default branch through `fabro_github::find_open_pull_request` /
   `create_pull_request` (titled "Land release <tag> on <default>", asking for
   a merge commit) and records it.
2. Open: wait. Looked at again after 5 minutes, at once after a push webhook.
3. Closed without merging: shown with "Reopen and merge it"; asked again
   hourly.
4. Merged: bring the integration branch level (below), then record `landed`.

Bringing it level is decided from what the merge did, not from the
repository's merge settings (`fabro_release::level_method`): if the branch
already contains the commit the merge left on the default branch, nothing;
else if the branch head is in the default branch's history (a merge commit and
no work since the cut), fast-forward it (`PATCH git/refs/heads/<b>`,
`force: false`); else (a squash or rebase, or later work on the branch) merge
the default branch into it (`POST merges`). A fast-forward GitHub refuses as
not a fast-forward falls back to the merge back. A merge conflict, or any
other refusal (a protected branch), leaves the release `merged` with
`level.problem`: what failed and "Bring <b> level with <default> by hand (merge
<default> into <b>)". Fabro tries again (10 minutes after a failure, an hour
after a conflict) and records `landed` once the branch is level.

The landing's merge (`Merge pull request #n from …/fabro/land/…`), a squashed
landing (`Land release … (#n)`) and the merge back (`Merge <default> into <b>
after landing <tag>`) are release commits: not changes of the next release.

**Runs for items.** A run started for a planned item (from the item, or the
launch dialog's picker) whose release was cut from an integration branch, or is
on a track that has one, targets that branch, whatever branch the caller
asked for (`planned_items::prepare_launch`). The release's own run already
took the track's branch as its `branch` input. Runs with no release, or in a
release on the default branch, are as before.

**Item 4: what was checked to use the track's branch.**

| Part | Before | Now |
|---|---|---|
| Unreleased list | Track's branch (phase 1) | Unchanged; adds `divergence` |
| Cut, scheduled cut | Head of the track's branch | Unchanged; records the branch |
| Verification, changelog | The release workflow's `branch` and `head_sha` inputs | Unchanged |
| Release PR mode | Watched the PR against the track's current branch | The branch the release was cut from (`release_branch_of`) |
| Promotion | Tags the candidate's commit | Unchanged; see limits |
| Rollback | Track's branch | Unchanged |
| Metrics | Reads releases and runs, not branches | Unchanged |
| Planned-item delivery state | Unreleased list of the default track only, so a PR merged into `next` showed as closed | Every distinct track branch is read |
| Wrong-branch check | None | Added |

**Changing the branch and deleting it.** Changing or removing a track's branch
is refused while a cut runs and while the old branch has commits the default
branch does not (so nothing is left behind); a missing branch counts as level.
Releases already cut keep landing from the branch they were cut from. A branch
deleted on GitHub is not made again on its own: the Releases tab and release
page say `exists: false` and that saving the track makes it again; a landing
finding it gone does nothing to it (`none`).

**Web.** The track settings show the field with the three costs of D12 to a
user who may set it, and a track's existing branch read only to others. The
release page has a Landing panel (state, pull request, how the branch was
brought level, what to do by hand) and the divergence; the plan has a
"Merged into the wrong branch" group; the Releases tab's unreleased panel names
the branch and the divergence, and the history marks "Not landed on <default>".
The launch dialog replaces its branch field with "Works on <b>, the
integration branch <release> is cut from" for such an item. No direct
`useEffect`.

**Demo.** `web-dashboard`'s production track cuts from `next`: `v0.1.0` has
landed (fast-forward), `v0.2.0` waits for landing pull request #61, `next` is 3
ahead of `main` and 1 behind, and the PDF export item's pull request #59 merged
into `main`. The demo's track writes honour `branch`.

The browser check was made against a temporary server (its own storage
directory and settings, port 38591, dev token, demo cookie), stopped
afterwards: `/auth/me` listing the flag; `web-dashboard`'s Releases tab at
desktop width (the branch and divergence, "Not landed on main" in the history);
the v0.2.0 page at phone width (Landing panel, divergence, the wrong-branch
group, no horizontal overflow); and the track settings at phone width (the
field and its three costs). The launch dialog's branch line is covered by its
test only: the demo's item on an integration branch is in a published release,
which the picker does not offer.

Known limits:

- **Promoting from a track on an integration branch** tags the candidate's
  commit, which reaches the default branch only through the candidate's
  landing.
- **The attention list does not list a landing that waits** for a merge or a
  person; the release page and the history do.
- **No launch-time check that the integration branch exists**: a run for an
  item on a deleted branch fails when it is materialized, not before.
- **Problems found while landing are kept in memory**, so a restart forgets
  them until the next look (within an hour).
- **The wrong-branch check reads at most 20 pull requests per release page**,
  and only in a project where some track has an integration branch.
- **A landing pull request merged by rebase** is handled as a squash: the
  default branch is merged back into the integration branch.

## Departures

Where the implementation differs from the decisions above, and why.

### Phase 0, from D4

- **More stages than five.** A `candidate` stage validates the inputs and pins
  the commit before the inventory, so nothing runs on a release that would be
  refused at the end. Publishing is two stages, `tag` and `publish`, after a
  small one that takes the entry out of the agent's reply, because a command
  stage can read only one value from the run's context.
- **A check that repairs the code stops the release.** The shared checks have an
  agent that fixes failures, and an immutable candidate cannot take a fix. An
  `unchanged` stage compares the files with the pinned commit after the checks.
- **No optional end-to-end or smoke command.** A project adds a stage to the
  graph, or a command to the shared checks.
- **No `changelog_path` or `changelog_mode`, and no question about them at
  init.** They need the release pull request mode, so they arrive with it.
- **`head_sha`, `base_tag` and the other inputs have defaults**, since a person
  types them in this phase. Only `version` is required. The default base is the
  latest earlier release of the same kind: a beta follows the last beta.
- **Versions have three numbers.** `fabro run -I version=1.10` reads the value as
  the number 1.1, so two-part versions are refused.
- **A release that already exists gets the approved text.** A build that the tag
  starts may create it first. The text it had is printed in the stage's output.
- **Publishing uses the REST API from `python3`.** The default image has no `gh`.

### Phase 1 (server)

- **`release_changes` has one row for a published release, not one for each
  change.** The list is only ever read whole, and is replaced whole when a tag
  moves. The row holds the changes as JSON and their count.
- **`release_changes` is keyed by tag, not by release id**, because releases made
  outside Fabro have changes too, and no record.
- **`releases` also has `tag_name`**, set at the cut, so that changing a track's
  prefix later does not lose a release's tag.
- **`releases.integration_branches` is allowed to everyone, and still nobody can
  use it.** D11 asks for a check that lets everyone through, and D12 for a branch
  setting that is off without the flag. The check passes, and a track's `branch`
  is then refused with `integration_branch_unavailable`, until phase 5 builds
  what a track on another branch needs.
- **A cut sends `planned_items` empty.** Nothing can be planned into a release
  before phase 2.

### Phase 1 (web)

- **Only the project's overview labels a waiting release as a release.** The
  attention badge at the top of every page still shows it as a question of its
  run. The label is worked out in the browser from the project's releases, and
  the badge covers all projects.
- **The evidence above the gate is the draft, the risk brief and the changes with
  their runs.** The verification result, each change's spec, gates, size and cost
  come from the runs and are not on the page. The reconciliation, the planner's
  items and the launch dialog's picker need planned items, which are phase 2.

### Phase 2 (server)

- **`architecture` runs count as shaping too.** D5 names `brief`, `explore` and
  `spec`. An architecture run also writes about the work and does not do it.
- **An item is changed with `PATCH`, not `PUT`, and has no revision.** A provider
  may not know every field, and may have no revision to compare. Moving an item
  and renaming it at the same time do not undo each other.
- **A run is taken off with `DELETE …/runs/{run_id}`**, since a `DELETE` body is
  not reliably passed on.
- **Carry-over has its own endpoint and table** (`release_carry_overs`). It is
  about a release and an item of any provider, so it is on neither record. After
  the publication its rows say what was moved, so a release still shows what it
  did not have.
- **The new fields of a track replace may be left out**, and then stay as they
  are. The settings panel of phase 1 sends the old fields and must not clear them.
- **The approver's choice needs `releases.plan`, not `releases.approve`**: it moves
  an item, as planning does.

### Phase 2 (release pull request mode)

- **D2 has one more status, `approved`.** The run has ended well and there is no
  tag, which D2 calls failed. "In progress" and "waiting for approval" are not
  true either: nothing runs, and the person has answered.
- **The workflow opens the pull request itself**, and `[run.pull_request]` stays
  off. The run's own branch has a commit for each stage and whatever the checks
  left behind, and its pull request text is written by a model. This commit may
  hold nothing that was not approved.
- **`release.pull_request` and the approval are not stored.** They are read from
  the run and from GitHub, as D2 has it for the rest.
- **The bump is an input, not a stage a project adds.** A stage could change
  files, but only `prepare` can put them on the candidate without moving a branch.
- **Two parts create tags.** The server does it for the releases it cut, and the
  workflow's `tag` stage does it when nothing is committed and for a release that
  was cut from the command line, which the server does not know.

### Phase 2 (web)

- **The launch dialog picks a planned item, not a release** (D6). The items are
  grouped by release, and the item decides which release the run counts for.
- **The unscheduled list is on the Releases tab**, not on each release's page.
- **The evidence is not complete** for a change: its cost is there; its spec, its
  size and its gates are not (see the known limits above).
- **`promotes_from` is offered as "Tried first on"**, with the note that Fabro does
  not enforce it and can't promote yet.
- **Something polls.** Phase 1 had no polling; the two cases above need it.

### Phase 3 (server)

- **Deployments are read with GraphQL.** The REST list has no statuses, so it
  would cost a request for each deployment.
- **The polling fallback does not read every project's deployments each round.**
  Nobody waits for them unless a page is open, which reads them itself, or Slack
  has to be told.
- **`deployed` does not replace `published` for good.** D2 lists them as one
  after the other. A release that was replaced is out but runs nowhere, and
  `published` with its `deployments` says so without a status of its own.
- **`promotes_from` keeps its name in the settings panel** ("Tried first on")
  until the web task, although it now decides what a cut takes.

### Phase 3 (web)

- **"Promotes from" waited for this task**, as phase 3 (server) said, and is now
  named for what it does.
- **The attention list's rollback label needed the server**: `AttentionItem` had
  no way to tell a rollback's question from a release's, and the badge covers all
  projects, so the browser could not work it out.
- **The demo's rollback waits for approval**, where the server's phase left it in
  progress, so that the gate and the attention entry can be seen.
- **The 30-second poll covers two more cases**: a release that is being deployed
  (for 24 hours at most) and a rollback that has ended until the deployment it
  causes is seen. They have no stream item, like the cases of phase 2 (web).
- **The rollback dialog sends `to` for the default too** (see above).

### Phase 4 (metrics)

- **The endpoint is `/release-metrics`, beside `/release-tracks`**, not under
  `/releases`, where `metrics` could be taken for a release's tag.
- **One endpoint serves a release too** (`release={tag}`), so a release's page
  uses the same definitions as the track's.
- **Release runs are found by the run's `tag` input**, not by the record, which
  names only its latest run; that is what makes "cut more than once" countable,
  and it needed the new index.
- **Unplanned leaves out releases with nothing planned**, where D9 counts a share
  of every release's changes (see above).
- **Gate answers are the mean** where the other per-release measures are medians
  (see above).
- **Cost counts each change's first run and the release runs**, where D9 names
  only "cost per release"; later runs on a pull request are not tied to a change.
- **The demo has a fixed clock** (10 March 2026) so its dated history stays in
  the default period.

### Phase 5 (integration branches)

- **The server opens the landing pull request, not the release run.** D12 has
  the release run open it after publication. In the release pull request mode
  the run has ended before the release is published, so the server, which
  already watches both modes, opens it in one place for both, through the
  platform's own pull request calls.
- **The landing pull request is opened from a branch `fabro/land/<tag>`** at
  the released commit, since GitHub opens pull requests from branches, not
  commits. D12 says "from the released commit" without saying how.
- **The merge method is found from what the merge did**, not from the
  repository's settings ("where a repository allows only squash merges"): a
  merge commit with nothing merged since the cut is fast-forwarded, anything
  else is merged back. This also covers a merge commit after later work merged
  into the integration branch, which a fast-forward cannot follow, and a
  repository that allows several methods.
- **Fixes found before the landing** merge into the integration branch as D12
  says, but the landing pull request carries only what was released; fixes
  after the cut are in the next release, not in this landing.
- **The costs are shown in the track's settings**, where the branch is set,
  not "where the flag is granted": there is no place that grants flags yet.
- **Demo mode shows the `branch` field** to everyone, so that the feature can
  be reviewed, as the brief asked; the server's `flags` stay truthful.
- **Who may change the branch.** D12 says the flag governs turning the feature
  on. Naming a new integration branch needs it; keeping the one a track has, or
  going back to the default branch, does not, since that turns nothing on.
- **A branch is created only once the change is allowed**: validity, the flag,
  an idle track and a level branch are checked first.
