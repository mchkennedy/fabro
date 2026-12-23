//! Reconciles configuration items declared in `settings.toml` into the
//! server's SQLite-backed configuration stores (`acp_agents`,
//! `run_agent_default`, `run_model_default`, `mcp_servers`, `environments`,
//! `integration_settings`).
//!
//! ACP agents come from two places in the file: every
//! `[server.acp.agents.<id>]` entry is a catalog agent under that id, and an
//! inline `[run.agent.acp]` command is one more under an id derived from its
//! program, unless a declared agent already has that id.
//!
//! Each reconciled scope records the SHA-256 fingerprint of the `settings.toml`
//! input and (for catalog rows) the store revision that reconciliation wrote in
//! `settings_file_reconciliation`:
//! - When `settings.toml` has not changed since the last pass, user edits made
//!   in the web UI are preserved across reloads and restarts.
//! - When an administrator modifies `settings.toml`, the changed fingerprint
//!   triggers an update (or clears stale web overrides for `run_agent_default`,
//!   `run_model_default` and Slack) so the web UI and runtime always reflect
//!   the config file.
//! - When an administrator removes or renames an item in `settings.toml`, the
//!   obsolete row is deleted only if its revision still matches what
//!   reconciliation wrote (unmodified in the web UI).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::str::FromStr as _;

use chrono::Utc;
use fabro_acp::AcpCommand;
use fabro_acp_agent_store::{AcpAgentStore, UserAcpCredentialStore, migrations};
use fabro_automation::AutomationStore;
use fabro_config::{EnvironmentLayer, McpEntryLayer, MergeMap, RunLayer, ServerAcpAgentLayer};
use fabro_db::DbPool;
use fabro_environment::{
    DEFAULT_ENVIRONMENT_ID, EnvironmentDraft, EnvironmentId, EnvironmentRevision, EnvironmentStore,
};
use fabro_mcp_store::McpServerStore;
use fabro_types::settings::run::{
    AcpAgentSettings, AcpStdioConfig, DockerfileSource, EnvironmentSettings, McpHttpProtocol,
    McpTransport,
};
use fabro_types::{
    AcpAgentDraft, AcpAgentId, AcpAgentRevision, ActingUser, AgentBackend, IdpIdentity,
    McpServerDraft, McpServerId, McpServerRevision, ServerSettings, take_shared_credentials,
};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;
use tracing::{info, warn};

use crate::integration_settings::{IntegrationSettingsStore, SlackRuntimeSettings};
use crate::run_model_default::RunModelDefaultStore;

const SCOPE_ACP_AGENT: &str = "acp_agent";
const SCOPE_DECLARED_ACP_AGENT_PREFIX: &str = "acp_agent:";
const SCOPE_RUN_AGENT_DEFAULT: &str = "run_agent_default";
const SCOPE_RUN_MODEL_DEFAULT: &str = "run_model_default";
const SCOPE_SLACK_INTEGRATION: &str = "integration:slack";
const SCOPE_MCP_PREFIX: &str = "mcp_server:";
const SCOPE_ENV_PREFIX: &str = "environment:";
const MANAGED_DESCRIPTION: &str = "Configured in settings.toml";
const RESERVED_LOCAL_ENVIRONMENT: &str = "local";

/// Catalog ids that the current `settings.toml` inline definitions were
/// reconciled to. Held in memory on `AppState` so run defaults and the
/// `/settings/run-agent` view can point at the live catalog records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReconciledSettingsRefs {
    pub(crate) acp_agent_id:   Option<AcpAgentId>,
    pub(crate) mcp_server_ids: HashMap<String, McpServerId>,
}

/// Result of one reconciliation pass over `settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReconciliationOutcome {
    pub(crate) refs:          ReconciledSettingsRefs,
    pub(crate) slack_changed: bool,
}

#[derive(Debug, Clone)]
struct ReconciliationRow {
    scope:            String,
    target_id:        Option<String>,
    fingerprint:      String,
    managed_revision: Option<String>,
}

pub(crate) struct ReconciliationStores<'a> {
    pub(crate) pool:                 &'a DbPool,
    pub(crate) acp_agents:           &'a AcpAgentStore,
    pub(crate) user_credentials:     &'a UserAcpCredentialStore,
    pub(crate) mcp_servers:          &'a McpServerStore,
    pub(crate) environments:         &'a EnvironmentStore,
    pub(crate) integration_settings: &'a IntegrationSettingsStore,
    pub(crate) run_model_default:    &'a RunModelDefaultStore,
}

/// On a server whose only sign-in is the dev token, the `dev` user owns
/// every automation that has no owner, so its scheduled runs keep using the
/// credentials the upgrade gave `dev` (`docs/plans/acp-user-credentials.md`,
/// section 11). Changes nothing the second time.
async fn adopt_unowned_automations(pool: &DbPool, dev: Option<&IdpIdentity>) -> anyhow::Result<()> {
    let Some(dev) = dev else {
        return Ok(());
    };
    let owner = ActingUser::new(dev.clone(), "dev");
    let adopted = AutomationStore::new(pool.clone())
        .adopt_unowned(&owner)
        .await?;
    if adopted > 0 {
        info!(
            count = adopted,
            "Made the dev user the owner of automations that had none"
        );
    }
    Ok(())
}

/// Reconcile `settings.toml`-derived layers into SQLite-backed stores.
pub(crate) async fn reconcile_settings_file(
    stores: &ReconciliationStores<'_>,
    server_settings: &ServerSettings,
    run_layer: &RunLayer,
    environments_layer: &MergeMap<EnvironmentLayer>,
    declared_acp_agents: &MergeMap<ServerAcpAgentLayer>,
) -> anyhow::Result<ReconciliationOutcome> {
    let now_ms = Utc::now().timestamp_millis();
    let seeding = CredentialSeeding {
        store:    stores.user_credentials,
        seed_for: server_settings
            .server
            .auth
            .dev_token_only()
            .then(IdpIdentity::dev),
    };

    // Order matters: clear any stale web `run_agent_default` before reconciling
    // `acp_agents` so an obsolete inline agent is not blocked by FK/default lock.
    reconcile_run_agent_default(stores.pool, stores.acp_agents, run_layer, now_ms).await?;
    reconcile_run_model_default(stores.pool, stores.run_model_default, run_layer, now_ms).await?;
    let declared_ids = reconcile_declared_acp_agents(
        stores.pool,
        stores.acp_agents,
        declared_acp_agents,
        &seeding,
        now_ms,
    )
    .await?;
    let acp_agent_id = reconcile_acp_agent(
        stores.pool,
        stores.acp_agents,
        run_layer,
        &declared_ids,
        &seeding,
        now_ms,
    )
    .await?;
    move_stored_shared_credentials(stores.acp_agents, &seeding).await?;
    adopt_unowned_automations(stores.pool, seeding.seed_for.as_ref()).await?;
    let mcp_server_ids =
        reconcile_mcp_servers(stores.pool, stores.mcp_servers, run_layer, now_ms).await?;
    reconcile_environments(stores.pool, stores.environments, environments_layer, now_ms).await?;
    let slack_changed = reconcile_slack_integration(
        stores.pool,
        stores.integration_settings,
        server_settings,
        now_ms,
    )
    .await?;

    Ok(ReconciliationOutcome {
        refs: ReconciledSettingsRefs {
            acp_agent_id,
            mcp_server_ids,
        },
        slack_changed,
    })
}

/// Where the account credentials found in a `settings.toml` agent's `env`
/// go: to `seed_for` (the `dev` user on a dev-token-only server) once, when
/// the entry is written; otherwise nowhere, with a warning naming the key.
struct CredentialSeeding<'a> {
    store:    &'a UserAcpCredentialStore,
    seed_for: Option<IdpIdentity>,
}

impl CredentialSeeding<'_> {
    /// Warn, on a server with more than the dev token, that the file's
    /// credentials for `agent` are ignored. The file is not Fabro's to
    /// rewrite, so this repeats at every pass.
    fn warn_ignored(&self, table: &str, agent: &AcpAgentId, taken: &BTreeMap<String, String>) {
        if self.seed_for.is_some() || taken.is_empty() {
            return;
        }
        let keys = taken.keys().cloned().collect::<Vec<_>>().join(", ");
        warn!(
            acp_agent = %agent,
            keys = %keys,
            "{table} in settings.toml sets an account credential in env; it is ignored. \
             Each user stores their own in Profile → ACP credentials. Remove it from the file"
        );
    }

    /// Seed the file's values as the `dev` user's credentials, keeping any
    /// value the user already stored.
    async fn seed(
        &self,
        agent: &AcpAgentId,
        taken: &BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        let Some(identity) = &self.seed_for else {
            // A server with GitHub sign-in ignores the file's value; the
            // banner on Settings -> ACP agents asks each user for their own.
            if !taken.is_empty() {
                self.store
                    .mark_shared_value_discarded(agent, Utc::now())
                    .await?;
            }
            return Ok(());
        };
        for (name, value) in taken {
            if self
                .store
                .seed_if_absent(identity, agent, name, value, Utc::now())
                .await?
            {
                info!(
                    acp_agent = %agent,
                    key = %name,
                    "Seeded the dev user's ACP credential from settings.toml"
                );
            }
        }
        Ok(())
    }
}

/// Move the account credentials in stored agents' shared `env` to slots:
/// the upgrade check, which runs at every reconciliation and changes nothing
/// the second time.
async fn move_stored_shared_credentials(
    acp_agents: &AcpAgentStore,
    seeding: &CredentialSeeding<'_>,
) -> anyhow::Result<()> {
    let report = migrations::move_shared_credentials_to_slots(
        acp_agents,
        seeding.store,
        seeding.seed_for.as_ref(),
        Utc::now(),
    )
    .await?;
    for agent in &report.discarded {
        seeding
            .store
            .mark_shared_value_discarded(agent, Utc::now())
            .await?;
    }
    for (agent, keys) in &report.moved {
        if report.discarded.contains(agent) {
            warn!(
                acp_agent = %agent,
                keys = %keys.join(", "),
                removal_deadline = migrations::SHARED_CREDENTIALS_REMOVAL_DEADLINE,
                "Moved an ACP agent's shared account credential to a credential slot and \
                 discarded its value: this server has GitHub sign-in, so nothing says whose \
                 account it was. Each user connects their own in Profile → ACP credentials"
            );
        } else {
            info!(
                acp_agent = %agent,
                keys = %keys.join(", "),
                seeded = report.seeded,
                removal_deadline = migrations::SHARED_CREDENTIALS_REMOVAL_DEADLINE,
                "Moved an ACP agent's shared account credential to the dev user's credential slot"
            );
        }
    }
    Ok(())
}

/// Derive a valid `AcpAgentId` slug from an ACP program path or executable
/// name.
pub(crate) fn derive_acp_agent_id(program: &str) -> AcpAgentId {
    let base = program_basename(program);
    let mut slug = String::with_capacity(base.len());
    let mut last_dash = false;
    for ch in base.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            last_dash = false;
        } else if !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 63 {
        slug.truncate(63);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        slug = "settings-acp".to_string();
    }
    AcpAgentId::new(slug).expect("derived ACP agent id is always valid")
}

fn program_basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(program)
}

#[derive(Serialize)]
struct RunAgentDefaultFingerprint<'a> {
    backend: Option<AgentBackend>,
    id:      Option<&'a str>,
    command: Option<&'a str>,
    config:  Option<&'a AcpStdioConfig>,
}

async fn reconcile_run_agent_default(
    pool: &DbPool,
    acp_agents: &AcpAgentStore,
    run_layer: &RunLayer,
    now_ms: i64,
) -> anyhow::Result<()> {
    let agent = run_layer.agent.as_ref();
    let acp = agent.and_then(|agent| agent.acp.as_ref());
    let fingerprint = sha256_json(&RunAgentDefaultFingerprint {
        backend: agent.and_then(|agent| agent.backend),
        id:      acp.and_then(|acp| acp.id.as_deref()),
        command: acp.and_then(|acp| acp.command.as_deref()),
        config:  acp.and_then(|acp| acp.config.as_deref()),
    })?;

    let prev = load_row(pool, SCOPE_RUN_AGENT_DEFAULT).await?;
    match prev {
        None => {
            // First boot after upgrade: record the baseline fingerprint without
            // clobbering any pre-existing web-saved default.
            upsert_row(
                pool,
                SCOPE_RUN_AGENT_DEFAULT,
                None,
                &fingerprint,
                None,
                now_ms,
            )
            .await?;
        }
        Some(row) if row.fingerprint == fingerprint => {}
        Some(_) => {
            if acp_agents.default_run_agent().is_some() {
                acp_agents.clear_default_run_agent().await?;
                info!(
                    "Cleared stored default run agent because [run.agent] changed in settings.toml"
                );
            }
            upsert_row(
                pool,
                SCOPE_RUN_AGENT_DEFAULT,
                None,
                &fingerprint,
                None,
                now_ms,
            )
            .await?;
        }
    }
    Ok(())
}

/// Only the identity of the model the file names: a change to its fallbacks
/// or controls keeps a default saved from the web; a change to the model
/// clears it.
#[derive(Serialize)]
struct RunModelDefaultFingerprint<'a> {
    provider: Option<&'a str>,
    name:     Option<&'a str>,
}

async fn reconcile_run_model_default(
    pool: &DbPool,
    run_model_default: &RunModelDefaultStore,
    run_layer: &RunLayer,
    now_ms: i64,
) -> anyhow::Result<()> {
    let model = run_layer.model.as_ref();
    let fingerprint = sha256_json(&RunModelDefaultFingerprint {
        provider: model.and_then(|model| model.provider.as_deref()),
        name:     model.and_then(|model| model.name.as_deref()),
    })?;

    // With no row yet (the first pass with this scope), record the baseline
    // without clearing a default saved before it.
    if let Some(row) = load_row(pool, SCOPE_RUN_MODEL_DEFAULT).await? {
        if row.fingerprint == fingerprint {
            return Ok(());
        }
        if run_model_default.get().is_some() {
            run_model_default.clear().await?;
            info!("Cleared stored default model because [run.model] changed in settings.toml");
        }
    }
    upsert_row(
        pool,
        SCOPE_RUN_MODEL_DEFAULT,
        None,
        &fingerprint,
        None,
        now_ms,
    )
    .await
}

async fn reconcile_acp_agent(
    pool: &DbPool,
    acp_agents: &AcpAgentStore,
    run_layer: &RunLayer,
    declared_ids: &HashSet<AcpAgentId>,
    seeding: &CredentialSeeding<'_>,
    now_ms: i64,
) -> anyhow::Result<Option<AcpAgentId>> {
    let acp = run_layer
        .agent
        .as_ref()
        .and_then(|agent| agent.acp.as_ref());

    let desired = match acp {
        Some(acp) if acp.id.is_none() && (acp.command.is_some() || acp.config.is_some()) => {
            match draft_from_acp_settings(acp) {
                Ok((draft, taken)) => {
                    seeding.warn_ignored("[run.agent.acp]", &draft.id, &taken);
                    let fingerprint = sha256_json(&draft)?;
                    Some((draft, fingerprint, taken))
                }
                Err(err) => {
                    warn!(error = %err, "Skipping reconciliation of invalid [run.agent.acp] in settings.toml");
                    return Ok(None);
                }
            }
        }
        _ => None,
    };

    let prev = load_row(pool, SCOPE_ACP_AGENT).await?;

    // A `[server.acp.agents.<id>]` entry under the id the inline command
    // derives to is the agent: the inline table points at it and writes
    // nothing of its own.
    if let Some((draft, _, _)) = &desired {
        if declared_ids.contains(&draft.id) {
            if let Some(row) = prev {
                cleanup_previous_inline_acp_agent(acp_agents, &row, declared_ids).await;
                delete_row(pool, SCOPE_ACP_AGENT).await?;
            }
            return Ok(Some(draft.id.clone()));
        }
    }

    if let Some((draft, fingerprint, taken)) = desired {
        let desired_id = draft.id.clone();
        if let Some(row) = &prev {
            if row.fingerprint == fingerprint {
                return Ok(Some(desired_id));
            }
            // File changed: if the agent id changed, clean up the previous
            // unmodified file-managed row.
            if row.target_id.as_deref() != Some(desired_id.as_str()) {
                cleanup_previous_inline_acp_agent(acp_agents, row, declared_ids).await;
            }
        }

        let definition = acp_agents.upsert_reconciled(draft).await?;
        seeding.seed(&definition.id, &taken).await?;
        upsert_row(
            pool,
            SCOPE_ACP_AGENT,
            Some(definition.id.as_str()),
            &fingerprint,
            Some(definition.revision.as_str()),
            now_ms,
        )
        .await?;
        info!(
            acp_agent = %definition.id,
            "Reconciled [run.agent.acp] from settings.toml into SQLite catalog"
        );
        Ok(Some(definition.id))
    } else {
        if let Some(row) = prev {
            cleanup_previous_inline_acp_agent(acp_agents, &row, declared_ids).await;
            delete_row(pool, SCOPE_ACP_AGENT).await?;
        }
        Ok(None)
    }
}

/// Remove the agent the inline `[run.agent.acp]` table was last reconciled
/// to, unless a `[server.acp.agents.<id>]` entry now owns that id.
async fn cleanup_previous_inline_acp_agent(
    acp_agents: &AcpAgentStore,
    row: &ReconciliationRow,
    declared_ids: &HashSet<AcpAgentId>,
) {
    let Some(old_id_str) = row.target_id.as_deref() else {
        return;
    };
    if declared_ids.iter().any(|id| id.as_str() == old_id_str) {
        return;
    }
    cleanup_stale_acp_agent(acp_agents, old_id_str, row.managed_revision.as_deref()).await;
}

/// Reconcile every `[server.acp.agents.<id>]` entry into the catalog under
/// its id, and remove the unmodified rows of entries the file no longer has.
/// Returns the ids the file declares validly, whether or not they changed.
async fn reconcile_declared_acp_agents(
    pool: &DbPool,
    acp_agents: &AcpAgentStore,
    declared: &MergeMap<ServerAcpAgentLayer>,
    seeding: &CredentialSeeding<'_>,
    now_ms: i64,
) -> anyhow::Result<HashSet<AcpAgentId>> {
    let existing_by_scope: HashMap<String, ReconciliationRow> =
        load_rows_with_prefix(pool, SCOPE_DECLARED_ACP_AGENT_PREFIX)
            .await?
            .into_iter()
            .map(|row| (row.scope.clone(), row))
            .collect();

    let mut declared_ids = HashSet::new();
    let mut desired_scopes = HashSet::new();
    // Sorted, so passes log and write in a stable order.
    let entries: BTreeMap<&String, &ServerAcpAgentLayer> = declared.iter().collect();

    for (key, layer) in entries {
        let (draft, taken) = match draft_from_declared_acp_agent(key, layer) {
            Ok(parts) => parts,
            Err(err) => {
                warn!(
                    acp_agent = %key,
                    error = %err,
                    "Skipping reconciliation of invalid [server.acp.agents.{key}] in settings.toml"
                );
                continue;
            }
        };
        let id = draft.id.clone();
        seeding.warn_ignored(&format!("[server.acp.agents.{key}]"), &id, &taken);
        let fingerprint = sha256_json(&draft)?;
        let scope = format!("{SCOPE_DECLARED_ACP_AGENT_PREFIX}{id}");
        // An entry that fails below keeps its scope: the row it wrote before
        // is not stale, only out of date.
        desired_scopes.insert(scope.clone());

        if existing_by_scope
            .get(&scope)
            .is_some_and(|row| row.fingerprint == fingerprint)
        {
            declared_ids.insert(id);
            continue;
        }

        match acp_agents.upsert_reconciled(draft).await {
            Ok(definition) => {
                seeding.seed(&definition.id, &taken).await?;
                upsert_row(
                    pool,
                    &scope,
                    Some(definition.id.as_str()),
                    &fingerprint,
                    Some(definition.revision.as_str()),
                    now_ms,
                )
                .await?;
                info!(
                    acp_agent = %definition.id,
                    "Reconciled [server.acp.agents.{key}] from settings.toml into SQLite catalog"
                );
                declared_ids.insert(id);
            }
            Err(err) => {
                warn!(
                    acp_agent = %key,
                    error = %err,
                    "Skipping reconciliation of invalid [server.acp.agents.{key}] in settings.toml"
                );
            }
        }
    }

    for (scope, row) in existing_by_scope {
        if desired_scopes.contains(&scope) {
            continue;
        }
        if let Some(old_id_str) = row.target_id.as_deref() {
            cleanup_stale_acp_agent(acp_agents, old_id_str, row.managed_revision.as_deref()).await;
        }
        delete_row(pool, &scope).await?;
    }

    Ok(declared_ids)
}

/// The catalog draft of a `[server.acp.agents.<id>]` entry, with the known
/// account credentials of its `env` moved to slots, and their values.
fn draft_from_declared_acp_agent(
    key: &str,
    layer: &ServerAcpAgentLayer,
) -> anyhow::Result<(AcpAgentDraft, BTreeMap<String, String>)> {
    let id = AcpAgentId::new(key).map_err(anyhow::Error::new)?;
    let parsed = AcpCommand::from_settings(&AcpAgentSettings {
        command: layer.command.clone(),
        config: layer.config.clone().map(Box::new),
        ..AcpAgentSettings::default()
    })
    .map_err(anyhow::Error::new)?;
    let mut command = Vec::with_capacity(1 + parsed.args.len());
    command.push(parsed.program);
    command.extend(parsed.args);
    let mut env = parsed.env;
    let mut credential_env = layer.credential_env.clone();
    let taken = take_shared_credentials(&mut env, &mut credential_env);
    let draft = AcpAgentDraft {
        display_name: layer.display_name.clone().unwrap_or_else(|| id.to_string()),
        id,
        description: Some(
            layer
                .description
                .clone()
                .unwrap_or_else(|| MANAGED_DESCRIPTION.to_string()),
        ),
        command,
        model: layer.model.clone(),
        reasoning_effort: layer.reasoning_effort.clone(),
        read_only_mode: layer.read_only_mode.clone(),
        env,
        credential_env,
        credentials: layer.credentials.unwrap_or_default(),
    };
    Ok((draft, taken))
}

/// The catalog draft of an inline `[run.agent.acp]` command, with the known
/// account credentials of its `env` moved to slots, and their values.
fn draft_from_acp_settings(
    acp: &AcpAgentSettings,
) -> anyhow::Result<(AcpAgentDraft, BTreeMap<String, String>)> {
    let parsed = AcpCommand::from_settings(acp).map_err(anyhow::Error::new)?;
    let id = derive_acp_agent_id(&parsed.program);
    let display_name = program_basename(&parsed.program).to_string();
    let mut command = Vec::with_capacity(1 + parsed.args.len());
    command.push(parsed.program);
    command.extend(parsed.args);
    let mut env = parsed.env;
    let mut credential_env = Vec::new();
    let taken = take_shared_credentials(&mut env, &mut credential_env);
    let draft = AcpAgentDraft {
        id,
        display_name,
        description: Some(MANAGED_DESCRIPTION.to_string()),
        command,
        model: acp.model.clone(),
        reasoning_effort: acp.reasoning_effort.clone(),
        read_only_mode: acp.read_only_mode.clone(),
        env,
        credential_env,
        credentials: fabro_types::AcpCredentialMode::PerUser,
    };
    Ok((draft, taken))
}

async fn cleanup_stale_acp_agent(
    acp_agents: &AcpAgentStore,
    old_id_str: &str,
    managed_revision: Option<&str>,
) {
    let (Ok(old_id), Some(Ok(rev))) = (
        AcpAgentId::new(old_id_str),
        managed_revision.map(AcpAgentRevision::from_str),
    ) else {
        return;
    };
    match acp_agents.delete_if_revision(&old_id, &rev).await {
        Ok(true) => {
            info!(
                acp_agent = %old_id,
                "Removed stale settings.toml-managed ACP agent from SQLite catalog"
            );
        }
        Ok(false) => {}
        Err(err) => {
            warn!(
                acp_agent = %old_id,
                error = %err,
                "Failed to remove stale settings.toml-managed ACP agent"
            );
        }
    }
}

#[derive(Serialize)]
struct CanonicalMcpFingerprint<'a> {
    id:                   &'a str,
    display_name:         &'a str,
    description:          Option<&'a str>,
    transport:            CanonicalMcpTransport<'a>,
    startup_timeout_secs: u64,
    tool_timeout_secs:    u64,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CanonicalMcpTransport<'a> {
    Stdio {
        command: &'a [String],
        env:     BTreeMap<&'a str, &'a str>,
    },
    Http {
        protocol: McpHttpProtocol,
        url:      &'a str,
        headers:  BTreeMap<&'a str, &'a str>,
    },
    Sandbox {
        protocol: McpHttpProtocol,
        command:  &'a [String],
        port:     u16,
        env:      BTreeMap<&'a str, &'a str>,
    },
}

fn canonical_mcp_fingerprint(draft: &McpServerDraft) -> anyhow::Result<String> {
    let transport = match &draft.transport {
        McpTransport::Stdio { command, env } => CanonicalMcpTransport::Stdio {
            command,
            env: env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect(),
        },
        McpTransport::Http {
            protocol,
            url,
            headers,
        } => CanonicalMcpTransport::Http {
            protocol: *protocol,
            url,
            headers: headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
        },
        McpTransport::Sandbox {
            protocol,
            command,
            port,
            env,
        } => CanonicalMcpTransport::Sandbox {
            protocol: *protocol,
            command,
            port: *port,
            env: env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect(),
        },
    };
    sha256_json(&CanonicalMcpFingerprint {
        id: draft.id.as_str(),
        display_name: &draft.display_name,
        description: draft.description.as_deref(),
        transport,
        startup_timeout_secs: draft.startup_timeout_secs,
        tool_timeout_secs: draft.tool_timeout_secs,
    })
}

async fn reconcile_mcp_servers(
    pool: &DbPool,
    mcp_servers: &McpServerStore,
    run_layer: &RunLayer,
    now_ms: i64,
) -> anyhow::Result<HashMap<String, McpServerId>> {
    let existing_rows = load_rows_with_prefix(pool, SCOPE_MCP_PREFIX).await?;
    let existing_by_scope: HashMap<String, ReconciliationRow> = existing_rows
        .into_iter()
        .map(|row| (row.scope.clone(), row))
        .collect();

    let mut desired_scopes = HashSet::new();
    let mut reconciled_ids = HashMap::new();

    if let Some(mcps) = run_layer.agent.as_ref().map(|agent| &agent.mcps) {
        for (name, entry) in mcps.iter() {
            if matches!(entry, McpEntryLayer::Reference { .. }) {
                continue;
            }
            let enabled = match entry {
                McpEntryLayer::Http { enabled, .. }
                | McpEntryLayer::Stdio { enabled, .. }
                | McpEntryLayer::Sandbox { enabled, .. } => enabled.unwrap_or(true),
                McpEntryLayer::Reference { .. } => unreachable!(),
            };
            if !enabled {
                continue;
            }
            let id = match McpServerId::new(name) {
                Ok(id) => id,
                Err(err) => {
                    warn!(
                        mcp = %name,
                        error = %err,
                        "Skipping reconciliation of [run.agent.mcps.{name}] with invalid catalog id"
                    );
                    continue;
                }
            };
            let resolved = fabro_config::resolve_mcp_entry(name, entry);
            let draft = McpServerDraft {
                id:                   id.clone(),
                display_name:         name.clone(),
                description:          Some(MANAGED_DESCRIPTION.to_string()),
                transport:            resolved.transport,
                startup_timeout_secs: resolved.startup_timeout_secs,
                tool_timeout_secs:    resolved.tool_timeout_secs,
            };
            let fingerprint = canonical_mcp_fingerprint(&draft)?;
            let scope = format!("{SCOPE_MCP_PREFIX}{id}");
            desired_scopes.insert(scope.clone());

            if existing_by_scope
                .get(&scope)
                .is_some_and(|row| row.fingerprint == fingerprint)
            {
                reconciled_ids.insert(name.clone(), id);
                continue;
            }

            match mcp_servers.upsert_reconciled(draft).await {
                Ok(definition) => {
                    upsert_row(
                        pool,
                        &scope,
                        Some(definition.id.as_str()),
                        &fingerprint,
                        Some(definition.revision.as_str()),
                        now_ms,
                    )
                    .await?;
                    info!(
                        mcp_server = %definition.id,
                        "Reconciled [run.agent.mcps.{name}] from settings.toml into SQLite catalog"
                    );
                    reconciled_ids.insert(name.clone(), definition.id);
                }
                Err(err) => {
                    warn!(
                        mcp = %name,
                        error = %err,
                        "Skipping reconciliation of invalid [run.agent.mcps.{name}] in settings.toml"
                    );
                }
            }
        }
    }

    for (scope, row) in existing_by_scope {
        if desired_scopes.contains(&scope) {
            continue;
        }
        if let (Some(Ok(old_id)), Some(Ok(rev))) = (
            row.target_id.as_deref().map(McpServerId::new),
            row.managed_revision
                .as_deref()
                .map(McpServerRevision::from_str),
        ) {
            match mcp_servers.delete_if_revision(&old_id, &rev).await {
                Ok(true) => {
                    info!(
                        mcp_server = %old_id,
                        "Removed stale settings.toml-managed MCP server from SQLite catalog"
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(
                        mcp_server = %old_id,
                        error = %err,
                        "Failed to remove stale settings.toml-managed MCP server"
                    );
                }
            }
        }
        delete_row(pool, &scope).await?;
    }

    Ok(reconciled_ids)
}

#[derive(Serialize)]
struct CanonicalEnvironmentFingerprint<'a> {
    id:         &'a str,
    provider:   String,
    cwd:        Option<&'a str>,
    docker:     Option<&'a str>,
    dockerfile: Option<String>,
    cpu:        Option<i32>,
    memory:     Option<String>,
    disk:       Option<String>,
    net_mode:   String,
    net_allow:  &'a [String],
    preserve:   bool,
    stop_term:  bool,
    auto_stop:  Option<String>,
    labels:     BTreeMap<&'a str, &'a str>,
    env:        BTreeMap<&'a str, String>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "environment env maps keep source interpolation strings verbatim in SQLite"
)]
fn canonical_environment_fingerprint(
    id: &EnvironmentId,
    settings: &EnvironmentSettings,
) -> anyhow::Result<String> {
    let dockerfile = settings
        .image
        .dockerfile
        .as_ref()
        .map(|source| match source {
            DockerfileSource::Inline(value) => format!("inline:{value}"),
            DockerfileSource::Path { path } => format!("path:{path}"),
        });
    sha256_json(&CanonicalEnvironmentFingerprint {
        id: id.as_str(),
        provider: settings.provider.to_string(),
        cwd: settings.cwd.as_deref(),
        docker: settings.image.docker.as_deref(),
        dockerfile,
        cpu: settings.resources.cpu,
        memory: settings.resources.memory.map(|size| size.to_string()),
        disk: settings.resources.disk.map(|size| size.to_string()),
        net_mode: settings.network.mode.to_string(),
        net_allow: &settings.network.allow,
        preserve: settings.lifecycle.preserve,
        stop_term: settings.lifecycle.stop_on_terminal,
        auto_stop: settings.lifecycle.auto_stop.map(|dur| dur.to_string()),
        labels: settings
            .labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect(),
        env: settings
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_source()))
            .collect(),
    })
}

async fn reconcile_environments(
    pool: &DbPool,
    environments: &EnvironmentStore,
    environments_layer: &MergeMap<EnvironmentLayer>,
    now_ms: i64,
) -> anyhow::Result<()> {
    let existing_rows = load_rows_with_prefix(pool, SCOPE_ENV_PREFIX).await?;
    let existing_by_scope: HashMap<String, ReconciliationRow> = existing_rows
        .into_iter()
        .map(|row| (row.scope.clone(), row))
        .collect();

    let mut desired_scopes = HashSet::new();

    for (slug, layer) in environments_layer.iter() {
        if slug == RESERVED_LOCAL_ENVIRONMENT {
            continue;
        }
        let id = match EnvironmentId::new(slug) {
            Ok(id) => id,
            Err(err) => {
                warn!(
                    environment = %slug,
                    error = %err,
                    "Skipping reconciliation of [environments.{slug}] with invalid environment id"
                );
                continue;
            }
        };
        let settings = match fabro_config::resolve_environment_layer(layer, slug) {
            Ok(settings) => settings,
            Err(errors) => {
                warn!(
                    environment = %slug,
                    error_count = errors.len(),
                    "Skipping reconciliation of invalid [environments.{slug}] in settings.toml"
                );
                continue;
            }
        };
        let fingerprint = canonical_environment_fingerprint(&id, &settings)?;
        let scope = format!("{SCOPE_ENV_PREFIX}{id}");
        desired_scopes.insert(scope.clone());

        if existing_by_scope
            .get(&scope)
            .is_some_and(|row| row.fingerprint == fingerprint)
        {
            continue;
        }

        match environments
            .upsert_reconciled(EnvironmentDraft {
                id: id.clone(),
                settings,
            })
            .await
        {
            Ok(environment) => {
                upsert_row(
                    pool,
                    &scope,
                    Some(environment.id.as_str()),
                    &fingerprint,
                    Some(environment.revision.as_str()),
                    now_ms,
                )
                .await?;
                info!(
                    environment = %environment.id,
                    "Reconciled [environments.{slug}] from settings.toml into SQLite catalog"
                );
            }
            Err(err) => {
                warn!(
                    environment = %slug,
                    error = %err,
                    "Skipping reconciliation of invalid [environments.{slug}] in settings.toml"
                );
            }
        }
    }

    for (scope, row) in existing_by_scope {
        if desired_scopes.contains(&scope) {
            continue;
        }
        // Never delete the `default` environment automatically if removed from
        // settings.toml — `default` is also seeded by `fabro install`.
        if row.target_id.as_deref() != Some(DEFAULT_ENVIRONMENT_ID) {
            if let (Some(Ok(old_id)), Some(Ok(rev))) = (
                row.target_id.as_deref().map(EnvironmentId::new),
                row.managed_revision
                    .as_deref()
                    .map(EnvironmentRevision::from_str),
            ) {
                match environments.delete_if_revision(&old_id, &rev).await {
                    Ok(true) => {
                        info!(
                            environment = %old_id,
                            "Removed stale settings.toml-managed environment from SQLite catalog"
                        );
                    }
                    Ok(false) => {}
                    Err(err) => {
                        warn!(
                            environment = %old_id,
                            error = %err,
                            "Failed to remove stale settings.toml-managed environment"
                        );
                    }
                }
            }
        }
        delete_row(pool, &scope).await?;
    }

    Ok(())
}

async fn reconcile_slack_integration(
    pool: &DbPool,
    integration_settings: &IntegrationSettingsStore,
    server_settings: &ServerSettings,
    now_ms: i64,
) -> anyhow::Result<bool> {
    let slack = &server_settings.server.integrations.slack;
    let file_slack = SlackRuntimeSettings {
        enabled:            slack.enabled,
        default_channel_id: slack.default_channel.clone(),
    };
    let fingerprint = sha256_json(&file_slack)?;
    let prev = load_row(pool, SCOPE_SLACK_INTEGRATION).await?;

    match prev {
        None => {
            upsert_row(
                pool,
                SCOPE_SLACK_INTEGRATION,
                None,
                &fingerprint,
                None,
                now_ms,
            )
            .await?;
            Ok(false)
        }
        Some(row) if row.fingerprint == fingerprint => Ok(false),
        Some(_) => {
            if integration_settings.slack().await?.is_some() {
                integration_settings.clear_slack().await?;
                info!(
                    "Cleared stored Slack integration override because [server.integrations.slack] changed in settings.toml"
                );
            }
            upsert_row(
                pool,
                SCOPE_SLACK_INTEGRATION,
                None,
                &fingerprint,
                None,
                now_ms,
            )
            .await?;
            Ok(true)
        }
    }
}

fn sha256_json<T: Serialize>(value: &T) -> anyhow::Result<String> {
    let bytes = serde_json::to_vec(value)?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

async fn load_row(pool: &DbPool, scope: &str) -> anyhow::Result<Option<ReconciliationRow>> {
    let row = sqlx::query(
        "SELECT scope, target_id, fingerprint, managed_revision
         FROM settings_file_reconciliation
         WHERE scope = ?",
    )
    .bind(scope)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_from_sqlite).transpose()
}

async fn load_rows_with_prefix(
    pool: &DbPool,
    prefix: &str,
) -> anyhow::Result<Vec<ReconciliationRow>> {
    let pattern = format!("{prefix}%");
    let rows = sqlx::query(
        "SELECT scope, target_id, fingerprint, managed_revision
         FROM settings_file_reconciliation
         WHERE scope LIKE ?",
    )
    .bind(pattern)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_from_sqlite).collect()
}

fn row_from_sqlite(row: &SqliteRow) -> anyhow::Result<ReconciliationRow> {
    Ok(ReconciliationRow {
        scope:            row.try_get("scope")?,
        target_id:        row.try_get("target_id")?,
        fingerprint:      row.try_get("fingerprint")?,
        managed_revision: row.try_get("managed_revision")?,
    })
}

async fn upsert_row(
    pool: &DbPool,
    scope: &str,
    target_id: Option<&str>,
    fingerprint: &str,
    managed_revision: Option<&str>,
    reconciled_at_ms: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO settings_file_reconciliation (
             scope, target_id, fingerprint, managed_revision, reconciled_at_ms
         )
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(scope) DO UPDATE SET
             target_id = excluded.target_id,
             fingerprint = excluded.fingerprint,
             managed_revision = excluded.managed_revision,
             reconciled_at_ms = excluded.reconciled_at_ms",
    )
    .bind(scope)
    .bind(target_id)
    .bind(fingerprint)
    .bind(managed_revision)
    .bind(reconciled_at_ms)
    .execute(pool)
    .await?;
    Ok(())
}

async fn delete_row(pool: &DbPool, scope: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM settings_file_reconciliation WHERE scope = ?")
        .bind(scope)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use fabro_config::{EnvironmentLayer, MergeMap, RunLayer, SettingsLayer};
    use fabro_db::Database;
    use fabro_types::{AcpAgentOptions, AcpAgentReplace, RunAgentDefaultSetting};

    use super::*;

    struct TestHarness {
        _dir:                 tempfile::TempDir,
        pool:                 DbPool,
        acp_agents:           AcpAgentStore,
        user_credentials:     UserAcpCredentialStore,
        mcp_servers:          McpServerStore,
        environments:         EnvironmentStore,
        integration_settings: IntegrationSettingsStore,
        run_model_default:    RunModelDefaultStore,
    }

    impl TestHarness {
        async fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let db = Database::connect(dir.path().join("fabro.sqlite3"))
                .await
                .expect("db connect");
            db.migrate().await.expect("db migrate");
            let pool = db.clone_pool();
            let acp_agents = AcpAgentStore::load(pool.clone()).await.expect("acp store");
            let mcp_servers = McpServerStore::load(pool.clone()).await.expect("mcp store");
            let environments = EnvironmentStore::load(pool.clone(), true)
                .await
                .expect("env store");
            let integration_settings = IntegrationSettingsStore::new(pool.clone());
            let user_credentials = UserAcpCredentialStore::new(pool.clone());
            let run_model_default = RunModelDefaultStore::load(pool.clone())
                .await
                .expect("run model default store");
            Self {
                _dir: dir,
                pool,
                acp_agents,
                user_credentials,
                mcp_servers,
                environments,
                integration_settings,
                run_model_default,
            }
        }

        fn stores(&self) -> ReconciliationStores<'_> {
            ReconciliationStores {
                pool:                 &self.pool,
                acp_agents:           &self.acp_agents,
                user_credentials:     &self.user_credentials,
                mcp_servers:          &self.mcp_servers,
                environments:         &self.environments,
                integration_settings: &self.integration_settings,
                run_model_default:    &self.run_model_default,
            }
        }

        async fn reconcile_toml(&self, source: &str) -> ReconciliationOutcome {
            self.reconcile_toml_with_auth("methods = [\"dev-token\"]", source)
                .await
        }

        async fn reconcile_toml_with_auth(
            &self,
            auth: &str,
            source: &str,
        ) -> ReconciliationOutcome {
            let doc = format!("_version = 1\n[server.auth]\n{auth}\n{source}");
            let layer: SettingsLayer = doc.parse().expect("settings toml parses");
            let server_settings =
                fabro_config::ServerSettingsBuilder::from_toml(&doc).expect("server settings");
            let run_layer: RunLayer = layer.run.unwrap_or_default();
            let env_layer: MergeMap<EnvironmentLayer> = layer.environments;
            let declared = layer
                .server
                .and_then(|server| server.acp)
                .map(|acp| acp.agents)
                .unwrap_or_default();
            reconcile_settings_file(
                &self.stores(),
                &server_settings,
                &run_layer,
                &env_layer,
                &declared,
            )
            .await
            .expect("reconcile succeeds")
        }
    }

    #[test]
    fn derives_valid_acp_agent_ids_from_commands() {
        assert_eq!(derive_acp_agent_id("claude-acp").as_str(), "claude-acp");
        assert_eq!(
            derive_acp_agent_id("/usr/local/bin/claude-agent-acp").as_str(),
            "claude-agent-acp"
        );
        assert_eq!(derive_acp_agent_id("agy").as_str(), "agy");
        assert_eq!(derive_acp_agent_id("My_Agent.sh").as_str(), "my-agent-sh");
        assert_eq!(derive_acp_agent_id("///").as_str(), "settings-acp");
        let long = format!("/bin/{}", "a".repeat(80));
        assert_eq!(derive_acp_agent_id(&long).as_str().len(), 63);
    }

    #[tokio::test]
    async fn reconciles_inline_acp_agent_updates_replaces_and_preserves_ui_edits() {
        let h = TestHarness::new().await;

        // 1. Initial reconciliation creates the inline agent in SQLite.
        let out = h
            .reconcile_toml(
                r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"
"#,
            )
            .await;
        let claude_id = AcpAgentId::new("claude-acp").unwrap();
        assert_eq!(out.refs.acp_agent_id.as_ref(), Some(&claude_id));
        let agent = h.acp_agents.get(&claude_id).expect("agent created");
        assert_eq!(agent.fields.command, vec!["claude-acp"]);
        assert_eq!(agent.fields.model, None);

        // Attach detected options to verify command-preserving updates keep them.
        let detected = AcpAgentOptions {
            detected_at:              Utc::now(),
            environment_id:           "default".into(),
            protocol_version:         1,
            models:                   vec![],
            current_model:            Some("sonnet".into()),
            reasoning_efforts:        vec![],
            current_reasoning_effort: None,
            modes:                    vec![],
        };
        h.acp_agents
            .set_detected(&claude_id, detected.clone())
            .await
            .unwrap();

        // 2. Admin updates model in settings.toml (command unchanged): updates
        // SQLite and preserves detected options.
        h.reconcile_toml(
            r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"
model = "opus"
reasoning_effort = "high"
"#,
        )
        .await;
        let updated = h.acp_agents.get(&claude_id).unwrap();
        assert_eq!(updated.fields.model.as_deref(), Some("opus"));
        assert_eq!(updated.fields.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(updated.detected, Some(detected));

        // 3. User customizes the agent in the web UI while settings.toml does
        // not change: re-reconciling the same settings.toml preserves the UI edit.
        let edited = h
            .acp_agents
            .replace(&claude_id, &updated.revision, AcpAgentReplace {
                display_name:      "My Claude".into(),
                description:       Some("Custom".into()),
                command:           vec!["claude-acp".into()],
                model:             Some("sonnet".into()),
                reasoning_effort:  None,
                read_only_mode:    Some("plan".into()),
                env:               BTreeMap::new(),
                preserve_env_keys: vec![],
                credential_env:    vec![],
                credentials:       fabro_types::AcpCredentialMode::PerUser,
            })
            .await
            .unwrap();
        h.reconcile_toml(
            r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"
model = "opus"
reasoning_effort = "high"
"#,
        )
        .await;
        let after_noop = h.acp_agents.get(&claude_id).unwrap();
        assert_eq!(after_noop.revision, edited.revision);
        assert_eq!(after_noop.fields.display_name, "My Claude");

        // 4. Admin switches settings.toml to a different command: creates the
        // new agent and keeps the user-customized old agent intact.
        let out = h
            .reconcile_toml(
                r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "agy-acp --strict"
"#,
            )
            .await;
        let agy_id = AcpAgentId::new("agy-acp").unwrap();
        assert_eq!(out.refs.acp_agent_id.as_ref(), Some(&agy_id));
        assert!(h.acp_agents.get(&agy_id).is_some());
        assert_eq!(h.acp_agents.get(&agy_id).unwrap().fields.command, vec![
            "agy-acp", "--strict"
        ]);
        // Customized claude-acp was preserved.
        assert!(h.acp_agents.get(&claude_id).is_some());

        // 5. Admin removes [run.agent.acp]: unmodified agy-acp is removed.
        let out = h.reconcile_toml("[run.agent]\nbackend = \"api\"\n").await;
        assert_eq!(out.refs.acp_agent_id, None);
        assert!(h.acp_agents.get(&agy_id).is_none());
        assert!(h.acp_agents.get(&claude_id).is_some());
    }

    #[tokio::test]
    async fn reconciles_declared_acp_agents_beside_the_inline_default() {
        let h = TestHarness::new().await;
        let claude_id = AcpAgentId::new("claude-acp").unwrap();
        let agy_id = AcpAgentId::new("agy").unwrap();
        let both = r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"

[server.acp.agents.agy]
display_name = "Antigravity"
command = "agy-acp"
model = "Gemini 4 Neon"

[server.acp.agents.helper]
config = { command = "helper-acp", args = ["--stdio"], env = { HELPER_MODE = "ci" } }

[server.acp.agents.Bad_Id]
command = "nope"

[server.acp.agents.empty]
description = "names no command"
"#;

        // 1. Declared agents land beside the inline default; invalid entries
        // are skipped without failing the pass.
        let out = h.reconcile_toml(both).await;
        assert_eq!(out.refs.acp_agent_id.as_ref(), Some(&claude_id));
        let agy = h.acp_agents.get(&agy_id).expect("agy declared");
        assert_eq!(agy.fields.display_name, "Antigravity");
        assert_eq!(agy.fields.command, vec!["agy-acp"]);
        assert_eq!(agy.fields.model.as_deref(), Some("Gemini 4 Neon"));
        assert_eq!(agy.fields.description.as_deref(), Some(MANAGED_DESCRIPTION));
        let helper = h
            .acp_agents
            .get(&AcpAgentId::new("helper").unwrap())
            .expect("helper declared");
        assert_eq!(helper.fields.display_name, "helper");
        assert_eq!(helper.fields.command, vec!["helper-acp", "--stdio"]);
        assert_eq!(
            helper.fields.env.get("HELPER_MODE").map(String::as_str),
            Some("ci")
        );
        assert!(h.acp_agents.get(&claude_id).is_some());
        assert_eq!(h.acp_agents.list().len(), 3);

        // 2. A web edit survives while the file is unchanged.
        let edited = h
            .acp_agents
            .replace(&agy_id, &agy.revision, AcpAgentReplace {
                display_name:      "Antigravity".into(),
                description:       None,
                command:           vec!["agy-acp".into()],
                model:             Some("Gemini 4 Argon".into()),
                reasoning_effort:  None,
                read_only_mode:    None,
                env:               BTreeMap::new(),
                preserve_env_keys: vec![],
                credential_env:    vec![],
                credentials:       fabro_types::AcpCredentialMode::PerUser,
            })
            .await
            .unwrap();
        h.reconcile_toml(both).await;
        assert_eq!(h.acp_agents.get(&agy_id).unwrap().revision, edited.revision);

        // 3. The admin edits the entry: the file wins over the web edit.
        // Removing `helper` removes its unmodified row.
        h.reconcile_toml(
            r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"

[server.acp.agents.agy]
display_name = "Antigravity"
command = "agy-acp"
model = "Gemini 4 Xenon"
"#,
        )
        .await;
        assert_eq!(
            h.acp_agents.get(&agy_id).unwrap().fields.model.as_deref(),
            Some("Gemini 4 Xenon")
        );
        assert!(
            h.acp_agents
                .get(&AcpAgentId::new("helper").unwrap())
                .is_none()
        );

        // 4. Removing an entry the web UI customized keeps the agent.
        let current = h.acp_agents.get(&agy_id).unwrap();
        h.acp_agents
            .replace(&agy_id, &current.revision, AcpAgentReplace {
                display_name:      "Mine now".into(),
                description:       None,
                command:           vec!["agy-acp".into()],
                model:             None,
                reasoning_effort:  None,
                read_only_mode:    None,
                env:               BTreeMap::new(),
                preserve_env_keys: vec![],
                credential_env:    vec![],
                credentials:       fabro_types::AcpCredentialMode::PerUser,
            })
            .await
            .unwrap();
        h.reconcile_toml(
            "[run.agent]\nbackend = \"acp\"\n[run.agent.acp]\ncommand = \"claude-acp\"\n",
        )
        .await;
        assert_eq!(
            h.acp_agents.get(&agy_id).unwrap().fields.display_name,
            "Mine now"
        );
    }

    fn slot_value<'a>(
        values: &'a fabro_acp_agent_store::UserCredentialValues,
        agent: &AcpAgentId,
    ) -> Option<&'a str> {
        values
            .get(agent)
            .and_then(|slots| slots.get("ANTHROPIC_API_KEY"))
            .map(String::as_str)
    }

    const CLAUDE_WITH_KEY: &str = r#"
[server.acp.agents.claude]
display_name = "Claude"
config = { command = "claude-agent-acp", env = { ANTHROPIC_API_KEY = "sk-file", ANTHROPIC_BASE_URL = "https://proxy.example" } }
"#;

    #[tokio::test]
    async fn a_settings_file_credential_becomes_a_slot_and_seeds_the_dev_user_once() {
        let h = TestHarness::new().await;
        let claude = AcpAgentId::new("claude").unwrap();
        let dev = IdpIdentity::dev();
        h.reconcile_toml(CLAUDE_WITH_KEY).await;

        let stored = h.acp_agents.get(&claude).unwrap();
        assert_eq!(stored.fields.credential_env, vec!["ANTHROPIC_API_KEY"]);
        assert_eq!(
            stored.fields.env.keys().collect::<Vec<_>>(),
            vec!["ANTHROPIC_BASE_URL"],
            "the credential leaves the shared env"
        );
        let values = h.user_credentials.values(&dev).await.unwrap();
        assert_eq!(slot_value(&values, &claude), Some("sk-file"));

        // The dev user replaces the value; the unchanged file does not
        // overwrite it, at the next pass or on an edit of the entry.
        h.user_credentials
            .set(
                &dev,
                &claude,
                &BTreeMap::from([("ANTHROPIC_API_KEY".to_string(), "sk-mine".to_string())]),
                Utc::now(),
            )
            .await
            .unwrap();
        h.reconcile_toml(CLAUDE_WITH_KEY).await;
        h.reconcile_toml(&CLAUDE_WITH_KEY.replace("\"Claude\"", "\"Claude Code\""))
            .await;
        let values = h.user_credentials.values(&dev).await.unwrap();
        assert_eq!(slot_value(&values, &claude), Some("sk-mine"));
    }

    #[tokio::test]
    async fn a_settings_file_credential_is_ignored_on_a_server_with_github_sign_in() {
        let h = TestHarness::new().await;
        let claude = AcpAgentId::new("claude").unwrap();
        h.reconcile_toml_with_auth(
            "methods = [\"dev-token\", \"github\"]\n[server.auth.github]\nallowed_usernames = [\"alice\"]",
            CLAUDE_WITH_KEY,
        )
        .await;

        let stored = h.acp_agents.get(&claude).unwrap();
        assert_eq!(stored.fields.credential_env, vec!["ANTHROPIC_API_KEY"]);
        assert!(!stored.fields.env.contains_key("ANTHROPIC_API_KEY"));
        let values = h
            .user_credentials
            .values(&IdpIdentity::dev())
            .await
            .unwrap();
        assert_eq!(slot_value(&values, &claude), None);
        assert!(
            h.user_credentials
                .shared_value_discarded()
                .await
                .unwrap()
                .contains(&claude),
            "the banner names the agent whose value was ignored"
        );
    }

    /// An automation with no owner, as one from before owners existed.
    async fn unowned_automation(h: &TestHarness) -> AutomationStore {
        sqlx::query(
            "INSERT INTO environments (id, revision, provider, network_mode, \
             lifecycle_preserve, lifecycle_stop_on_terminal) \
             VALUES ('default', ?, 'docker', 'allow_all', 0, 1)",
        )
        .bind("b".repeat(64))
        .execute(&h.pool)
        .await
        .unwrap();
        let store = AutomationStore::new(h.pool.clone());
        store
            .create(
                fabro_automation::AutomationDraft {
                    id:              fabro_automation::AutomationId::new("nightly").unwrap(),
                    name:            "Nightly".to_string(),
                    description:     None,
                    environment_id:  Some("default".to_string()),
                    target:          fabro_types::RunTarget::Git(fabro_types::GitRunTarget {
                        repo:   "fabro-sh/fabro".to_string(),
                        branch: "main".to_string(),
                        tag:    None,
                        sha:    None,
                    }),
                    workflow:        "release".to_string(),
                    workflow_source: None,
                    triggers:        Vec::new(),
                },
                None,
            )
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn the_dev_user_owns_unowned_automations_on_a_dev_token_only_server() {
        let h = TestHarness::new().await;
        let store = unowned_automation(&h).await;
        h.reconcile_toml("").await;
        let id = fabro_automation::AutomationId::new("nightly").unwrap();
        let owner = store.get(&id).await.unwrap().unwrap().owner;
        assert_eq!(owner, Some(ActingUser::new(IdpIdentity::dev(), "dev")));
    }

    #[tokio::test]
    async fn unowned_automations_stay_unowned_on_a_server_with_github_sign_in() {
        let h = TestHarness::new().await;
        let store = unowned_automation(&h).await;
        h.reconcile_toml_with_auth(
            "methods = [\"dev-token\", \"github\"]\n[server.auth.github]\nallowed_usernames = [\"alice\"]",
            "",
        )
        .await;
        let id = fabro_automation::AutomationId::new("nightly").unwrap();
        assert_eq!(store.get(&id).await.unwrap().unwrap().owner, None);
    }

    #[tokio::test]
    async fn a_declared_acp_agent_owns_the_id_an_inline_command_derives_to() {
        let h = TestHarness::new().await;
        let claude_id = AcpAgentId::new("claude-acp").unwrap();
        let inline = r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"
"#;
        h.reconcile_toml(inline).await;
        assert_eq!(
            h.acp_agents.get(&claude_id).unwrap().fields.display_name,
            "claude-acp"
        );

        // Declaring the same id takes the agent over; the inline table points
        // at it.
        let declared = format!(
            "{inline}\n[server.acp.agents.claude-acp]\ndisplay_name = \"Claude\"\ncommand = \"claude-acp\"\n"
        );
        let out = h.reconcile_toml(&declared).await;
        assert_eq!(out.refs.acp_agent_id.as_ref(), Some(&claude_id));
        assert_eq!(
            h.acp_agents.get(&claude_id).unwrap().fields.display_name,
            "Claude"
        );
        assert_eq!(h.acp_agents.list().len(), 1);

        // Dropping the inline table leaves the declared agent in place.
        let out = h
            .reconcile_toml(
                "[server.acp.agents.claude-acp]\ndisplay_name = \"Claude\"\ncommand = \"claude-acp\"\n",
            )
            .await;
        assert_eq!(out.refs.acp_agent_id, None);
        assert!(h.acp_agents.get(&claude_id).is_some());

        // Dropping the declaration and restoring the inline table hands the id
        // back to the inline agent.
        let out = h.reconcile_toml(inline).await;
        assert_eq!(out.refs.acp_agent_id.as_ref(), Some(&claude_id));
        assert_eq!(
            h.acp_agents.get(&claude_id).unwrap().fields.display_name,
            "claude-acp"
        );
    }

    #[tokio::test]
    async fn admin_editing_run_agent_in_settings_toml_clears_stale_web_default() {
        let h = TestHarness::new().await;
        let initial = r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "claude-acp"
"#;
        h.reconcile_toml(initial).await;

        // User pins a web default.
        let claude_id = AcpAgentId::new("claude-acp").unwrap();
        h.acp_agents
            .set_default_run_agent(
                RunAgentDefaultSetting {
                    backend:      AgentBackend::Acp,
                    acp_agent_id: Some(claude_id.clone()),
                },
                Utc::now(),
            )
            .await
            .unwrap();

        // Reloading with the same [run.agent] keeps the web default.
        h.reconcile_toml(initial).await;
        assert!(h.acp_agents.default_run_agent().is_some());

        // Admin edits [run.agent] in settings.toml: stale web default is
        // cleared and the unmodified old agent is replaced by the new one.
        h.reconcile_toml(
            r#"
[run.agent]
backend = "acp"

[run.agent.acp]
command = "agy-acp"
"#,
        )
        .await;
        assert_eq!(h.acp_agents.default_run_agent(), None);
        assert!(h.acp_agents.get(&claude_id).is_none());
        assert!(
            h.acp_agents
                .get(&AcpAgentId::new("agy-acp").unwrap())
                .is_some()
        );
    }

    #[tokio::test]
    async fn changing_the_model_settings_toml_names_clears_the_saved_default_model() {
        let h = TestHarness::new().await;
        let initial = r#"
[run.model]
provider = "openai"
name = "gpt-5.4"

[run.model.controls]
reasoning_effort = "high"

[run.model.fallbacks]
"gpt-5.4" = ["anthropic"]
"#;
        h.reconcile_toml(initial).await;
        let saved = fabro_types::RunModelDefaultSetting {
            provider: lithos_llm::catalog::ProviderId::new("anthropic"),
            model:    lithos_llm::catalog::ModelId::new("claude-sonnet-5.5"),
        };
        h.run_model_default
            .set(saved.clone(), Utc::now())
            .await
            .unwrap();

        // The same file, and a file whose fallbacks and controls changed,
        // keep the saved default.
        h.reconcile_toml(initial).await;
        h.reconcile_toml(
            r#"
[run.model]
provider = "openai"
name = "gpt-5.4"

[run.model.controls]
reasoning_effort = "low"

[run.model.fallbacks]
"gpt-5.4" = ["gemini"]
"#,
        )
        .await;
        assert_eq!(h.run_model_default.get(), Some(saved.clone()));

        // A changed model clears it.
        h.reconcile_toml(
            "[run.model]
provider = \"openai\"
name = \"gpt-5.5\"
",
        )
        .await;
        assert_eq!(h.run_model_default.get(), None);

        // So does a changed provider.
        h.run_model_default
            .set(saved.clone(), Utc::now())
            .await
            .unwrap();
        h.reconcile_toml(
            "[run.model]
name = \"gpt-5.5\"
",
        )
        .await;
        assert_eq!(h.run_model_default.get(), None);
    }

    #[tokio::test]
    async fn the_first_pass_keeps_a_default_model_saved_before_it() {
        let h = TestHarness::new().await;
        let saved = fabro_types::RunModelDefaultSetting {
            provider: lithos_llm::catalog::ProviderId::new("anthropic"),
            model:    lithos_llm::catalog::ModelId::new("claude-sonnet-5.5"),
        };
        h.run_model_default
            .set(saved.clone(), Utc::now())
            .await
            .unwrap();
        h.reconcile_toml(
            "[run.model]
name = \"gpt-5.4\"
",
        )
        .await;
        assert_eq!(h.run_model_default.get(), Some(saved));
    }

    #[tokio::test]
    async fn reconciles_mcp_servers_environments_and_slack_from_settings_toml() {
        let h = TestHarness::new().await;

        // Seed a pre-existing web Slack override before first boot: first boot
        // records the baseline fingerprint without clobbering it.
        h.integration_settings
            .put_slack(
                &SlackRuntimeSettings {
                    enabled:            true,
                    default_channel_id: Some("C_WEB".into()),
                },
                Utc::now(),
            )
            .await
            .unwrap();

        let out = h
            .reconcile_toml(
                r#"
[run.agent.mcps.docs]
type = "http"
url = "https://docs.example.com/mcp"

[environments.gpu]
provider = "docker"

[environments.gpu.image]
docker = "nvidia/cuda:12.4-base"

[server.integrations.slack]
enabled = false
"#,
            )
            .await;
        assert!(!out.slack_changed);
        assert_eq!(
            h.integration_settings
                .slack()
                .await
                .unwrap()
                .unwrap()
                .default_channel_id
                .as_deref(),
            Some("C_WEB")
        );

        let docs_id = McpServerId::new("docs").unwrap();
        assert_eq!(out.refs.mcp_server_ids.get("docs"), Some(&docs_id));
        let docs = h.mcp_servers.get(&docs_id).expect("docs mcp reconciled");
        assert!(matches!(
            docs.transport,
            McpTransport::Http { ref url, .. } if url == "https://docs.example.com/mcp"
        ));

        let gpu_id = EnvironmentId::new("gpu").unwrap();
        let gpu = h.environments.get(&gpu_id).expect("gpu env reconciled");
        assert_eq!(
            gpu.settings.image.docker.as_deref(),
            Some("nvidia/cuda:12.4-base")
        );

        // Admin updates MCP URL, updates Slack in settings.toml, and drops gpu env.
        let out = h
            .reconcile_toml(
                r#"
[run.agent.mcps.docs]
type = "http"
url = "https://docs-v2.example.com/mcp"

[server.integrations.slack]
enabled = true
default_channel = "C_FILE"
"#,
            )
            .await;
        assert!(out.slack_changed);
        assert_eq!(h.integration_settings.slack().await.unwrap(), None);
        let docs_v2 = h.mcp_servers.get(&docs_id).unwrap();
        assert!(matches!(
            docs_v2.transport,
            McpTransport::Http { ref url, .. } if url == "https://docs-v2.example.com/mcp"
        ));
        assert!(h.environments.get(&gpu_id).is_none());
    }
}
