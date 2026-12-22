# Users, the admin and feature flags: plan outline

Status: outline. The owner's rules are recorded; the design is not done.
Section 7 says what `docs/plans/acp-user-credentials.md` built of it. It was split out of
`docs/internal/release-management-plan.md` (D11), whose six release flags are
its first consumer.

## 1. Goal

On a server with more than one user, say who may do what:

- each user holds a set of feature flags;
- an admin grants and removes them in settings;
- an action or a feature that names a flag is allowed for a user who holds it.

## 2. The owner's rules (2026-12-21)

1. **Dev token.** A server signed in to with the dev token has one user, and
   that user can do everything. No flags are consulted.
2. **Multi-user sign-in.** Each user holds feature flags, managed in settings.
3. **The first user.** The first user ever to sign in to a server is its admin
   and holds every flag, including flags added later.

## 3. What exists today

- Two sign-in methods, `dev-token` and `github`
  (`AuthMethod` in `lib/foundation/fabro-types/src/principal.rs`). GitHub
  sign-in is limited by `[server.auth.github] allowed_usernames`.
- A signed-in person is a `Principal::User` carrying an identity (issuer and
  subject), a login and the method.
- `auth_sessions` stores one row per CLI session with the identity and
  profile. There is no table of users, so there is nowhere to hold a flag, and
  "the first user" is not recorded anywhere.
- No roles, no flags, no admin. Every signed-in user may do everything.

## 4. What has to be designed

These are questions, not decisions.

1. **The user record.** A `users` table keyed by identity (issuer, subject),
   written at first sign-in. Whether the allowlist in `settings.toml` stays
   the gate for who may sign in at all, with flags deciding what they may do
   afterwards.
2. **The first user.** How "first" is decided and made safe against two people
   signing in at once, and what happens on a server that already has sessions
   when this ships (the oldest session's identity, or the next sign-in).
3. **Admin.** Whether admin is itself a flag or a column, how a second admin
   is made, and how a server recovers when its only admin is gone (a CLI
   command on the host, or the dev token).
4. **Two kinds of flag.** The release plan already needs both: permission
   flags that everyone passes until flags exist (`releases.approve`), and
   feature flags that are off until held (`releases.integration_branches`).
   Whether these are one mechanism with a per-flag default or two.
5. **Where flags are declared.** A registry in code, so a flag has a name, a
   description and a default, and the settings page can list them all.
6. **The check.** One function from a principal and a flag to allowed or not,
   with the dev token and the admin answered first. What non-user principals
   get: a worker, a webhook, Slack, an agent, the system.
7. **Gates.** Restricting who may answer a workflow gate by flag, for gates in
   general. The release approval is the first gate that needs it.
8. **Settings and API.** A users page listing users and their flags; the
   endpoints behind it; what a user without a flag sees (the action hidden, or
   shown and refused with a reason).
9. **Slack and MCP.** A gate answered from Slack arrives as a Slack principal,
   not a user. How that maps to a user and their flags.
10. **Reconciliation.** Whether flags can also be declared in `settings.toml`
    and reconciled into SQLite as ACP agents and environments are.

## 5. What releases need from it

The six flags of the release plan's D11: `releases.plan`, `releases.cut`,
`releases.approve`, `releases.rollback`, `releases.manage` and
`releases.integration_branches`. The release code asks one question in one
place, so adopting this plan changes that function and not its callers.

Until then (release management phase 5), that place is
`fabro_release::permits`: the five permission flags pass for every signed-in
user, and `releases.integration_branches`, the one feature flag, passes only
for a user signed in with the dev token (rule 1). `/auth/me` lists the flags
the user holds as `flags`, from `fabro_release::held_flags`, and the web app
reads them from there. Adopting this plan changes `permits`; the `flags` field
then lists what the user holds.

## 6. Verification

The current test environment signs in with the dev token, where rule 1 makes
every check pass. It cannot show a user being refused. This plan needs a
server with `github` sign-in and at least two users to be verified.

## 7. What the ACP user credentials plan built

`docs/plans/acp-user-credentials.md` (phase 1) needed an admin before this
plan was designed, and built the smallest piece of it, meant to be extended
rather than replaced:

- **The user record** (question 1): a `users` table keyed by
  `(identity_issuer, identity_subject)` with `login`, `is_admin` and
  `first_seen_at_ms`, written on both sign-in paths (the browser's GitHub and
  dev-token sign-ins, and the CLI's token exchange). `fabro_store::UserStore`.
  `allowed_usernames` stays the gate for who may sign in at all.
- **The first user** (question 2): when `[server.auth] admins` is empty and
  no row is an admin, the first GitHub user to sign in gets `is_admin = 1`,
  checked and granted in one statement. This holds on an upgraded server as
  on a new one; the oldest session was not used, because browser sign-ins
  leave no session row and `auth_sessions` is pruned. The dev-token user is
  never the first user.
- **Admin** (question 3) is a column, not a flag, plus two rules that are not
  rows: the dev-token user is an admin while `dev-token` is enabled (rule 1),
  and a login in `[server.auth] admins` is one. A second admin is made with
  `PUT /api/v1/users/admin` or `fabro user admin grant <login>`; the last
  admin by row cannot be revoked unless `admins` names someone, which is
  also the recovery path when the only admin is gone.
- **The check** (question 6): `fabro-server`'s `auth::permissions::permits`,
  with one permission, `ServerConfigure`. Non-user principals hold nothing.
  `/auth/me` gains `is_admin`.

Not joined yet: `fabro_release::permits` still answers the release flags on
its own. Until this plan joins them, the first GitHub user is an admin there
and still lacks `releases.integration_branches` here.
