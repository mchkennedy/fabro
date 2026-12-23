use std::collections::{BTreeMap, HashMap};
use std::str::FromStr as _;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use fabro_types::settings::run::AcpAgentCatalogEntry;
use fabro_types::{
    AcpAgentDefinition, AcpAgentDraft, AcpAgentFields, AcpAgentId, AcpAgentOptions,
    AcpAgentReplace, AcpAgentRevision, AcpAgentView, AcpCredentialMode, AgentBackend,
    RunAgentDefaultSetting, acp_agent_store,
};
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, Sqlite, Transaction};
use tokio::sync::Mutex;

use crate::error::AcpAgentStoreError;

/// SQLite-backed durable store for server-managed ACP agent definitions and
/// the server's default run agent.
///
/// Reads use a synchronous in-memory catalog because settings resolution is
/// synchronous. Mutations are serialized within this process and use
/// revision-guarded SQL so SQLite remains authoritative for concurrency.
/// Writes to the same database from other processes are not observed until
/// this store is reloaded.
pub struct AcpAgentStore {
    pool:      DbPool,
    mutations: Mutex<()>,
    state:     RwLock<State>,
}

#[derive(Default)]
struct State {
    defs:              HashMap<AcpAgentId, AcpAgentDefinition>,
    default_run_agent: Option<RunAgentDefaultSetting>,
}

impl std::fmt::Debug for AcpAgentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpAgentStore").finish_non_exhaustive()
    }
}

impl AcpAgentStore {
    /// Load every persisted definition and the stored default run agent,
    /// and build the synchronous catalog.
    pub async fn load(pool: DbPool) -> Result<Self, AcpAgentStoreError> {
        let defs = load_definitions(&pool).await?;
        let default_run_agent = load_default_run_agent(&pool).await?;
        Ok(Self {
            pool,
            mutations: Mutex::new(()),
            state: RwLock::new(State {
                defs,
                default_run_agent,
            }),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().expect("acp agent store lock poisoned")
    }

    fn write(&self) -> RwLockWriteGuard<'_, State> {
        self.state.write().expect("acp agent store lock poisoned")
    }

    pub fn list(&self) -> Vec<AcpAgentDefinition> {
        let state = self.read();
        let mut values = state.defs.values().cloned().collect::<Vec<_>>();
        values.sort_by(|left, right| left.id.cmp(&right.id));
        values
    }

    pub fn list_views(&self) -> Vec<AcpAgentView> {
        let state = self.read();
        let mut values = state
            .defs
            .values()
            .map(AcpAgentView::from)
            .collect::<Vec<_>>();
        values.sort_by(|left, right| left.id.cmp(&right.id));
        values
    }

    /// The catalog as the settings resolver reads it to replace
    /// `[run.agent.acp] id`, keyed by agent id.
    pub fn catalog_settings(&self) -> HashMap<String, AcpAgentCatalogEntry> {
        self.read()
            .defs
            .iter()
            .map(|(id, definition)| (id.to_string(), definition.catalog_entry()))
            .collect()
    }

    pub fn get(&self, id: &AcpAgentId) -> Option<AcpAgentDefinition> {
        self.read().defs.get(id).cloned()
    }

    pub async fn create(
        &self,
        draft: AcpAgentDraft,
    ) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
        let (id, fields) = draft.into();
        let definition = definition_from_fields(id.clone(), fields, None)?;
        let _mutation = self.mutations.lock().await;
        let row = AcpAgentSqlRow::from_definition(&definition)?;
        let result = sqlx::query(
            r"
            INSERT INTO acp_agents (
                id, revision, display_name, description, command_json, env_json,
                model, reasoning_effort, read_only_mode, detected_json,
                credential_env_json, credentials
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO NOTHING
            ",
        )
        .bind(row.id)
        .bind(row.revision)
        .bind(row.display_name)
        .bind(row.description)
        .bind(row.command_json)
        .bind(row.env_json)
        .bind(row.model)
        .bind(row.reasoning_effort)
        .bind(row.read_only_mode)
        .bind(row.detected_json)
        .bind(row.credential_env_json)
        .bind(row.credentials)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(AcpAgentStoreError::AlreadyExists { id });
        }
        self.write().defs.insert(id, definition.clone());
        Ok(definition)
    }

    /// Replace the definition `id` when its revision is `expected`. Stored
    /// environment values named in `preserve_env_keys` are kept; the detected
    /// options are kept only when the command is unchanged.
    pub async fn replace(
        &self,
        id: &AcpAgentId,
        expected: &AcpAgentRevision,
        replace: AcpAgentReplace,
    ) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        // The cache is current under the mutation lock: the preserved
        // environment values and the detected options come from it.
        let Some(current) = self.get(id) else {
            return Err(AcpAgentStoreError::NotFound { id: id.clone() });
        };
        let fields = replace.into_fields(&current.fields.env);
        let detected = current
            .detected
            .filter(|_| current.fields.command == fields.command);
        let definition = definition_from_fields(id.clone(), fields, detected)?;
        let row = AcpAgentSqlRow::from_definition(&definition)?;
        let mut transaction = self.pool.begin().await?;
        let result = sqlx::query(
            r"
            UPDATE acp_agents SET
                revision = ?,
                display_name = ?,
                description = ?,
                command_json = ?,
                env_json = ?,
                model = ?,
                reasoning_effort = ?,
                read_only_mode = ?,
                detected_json = ?,
                credential_env_json = ?,
                credentials = ?
            WHERE id = ? AND revision = ?
            ",
        )
        .bind(row.revision)
        .bind(row.display_name)
        .bind(row.description)
        .bind(row.command_json)
        .bind(row.env_json)
        .bind(row.model)
        .bind(row.reasoning_effort)
        .bind(row.read_only_mode)
        .bind(row.detected_json)
        .bind(row.credential_env_json)
        .bind(row.credentials)
        .bind(row.id)
        .bind(expected.as_str())
        .execute(&mut *transaction)
        .await?;
        if result.rows_affected() == 0 {
            return Err(revision_mismatch_error(&mut transaction, id, expected).await?);
        }
        transaction.commit().await?;
        self.write().defs.insert(id.clone(), definition.clone());
        Ok(definition)
    }

    /// Delete the definition `id` when its revision is `expected`. The agent
    /// that is the stored default run agent is not deleted.
    pub async fn delete(
        &self,
        id: &AcpAgentId,
        expected: &AcpAgentRevision,
    ) -> Result<(), AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        let mut transaction = self.pool.begin().await?;
        // The revision is checked first, so a stale or unknown agent answers
        // as it would were it not the default.
        match current_revision(&mut transaction, id).await? {
            None => return Err(AcpAgentStoreError::NotFound { id: id.clone() }),
            Some(actual) if &actual != expected => {
                return Err(AcpAgentStoreError::StaleRevision {
                    id: id.clone(),
                    expected: expected.clone(),
                    actual,
                });
            }
            Some(_) => {}
        }
        if self
            .default_run_agent()
            .and_then(|default| default.acp_agent_id)
            .as_ref()
            == Some(id)
        {
            return Err(AcpAgentStoreError::DefaultRunAgent { id: id.clone() });
        }
        sqlx::query("DELETE FROM acp_agents WHERE id = ? AND revision = ?")
            .bind(id.as_str())
            .bind(expected.as_str())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.write().defs.remove(id);
        Ok(())
    }

    /// Insert or replace an agent definition managed by `settings.toml`
    /// reconciliation. Preserves `detected` options when the launch command is
    /// unchanged.
    pub async fn upsert_reconciled(
        &self,
        draft: AcpAgentDraft,
    ) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
        let (id, fields) = draft.into();
        let _mutation = self.mutations.lock().await;
        let detected = self.get(&id).and_then(|current| {
            current
                .detected
                .filter(|_| current.fields.command == fields.command)
        });
        let definition = definition_from_fields(id.clone(), fields, detected)?;
        let row = AcpAgentSqlRow::from_definition(&definition)?;
        sqlx::query(
            r"
            INSERT INTO acp_agents (
                id, revision, display_name, description, command_json, env_json,
                model, reasoning_effort, read_only_mode, detected_json,
                credential_env_json, credentials
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                revision = excluded.revision,
                display_name = excluded.display_name,
                description = excluded.description,
                command_json = excluded.command_json,
                env_json = excluded.env_json,
                model = excluded.model,
                reasoning_effort = excluded.reasoning_effort,
                read_only_mode = excluded.read_only_mode,
                detected_json = excluded.detected_json,
                credential_env_json = excluded.credential_env_json,
                credentials = excluded.credentials
            ",
        )
        .bind(row.id)
        .bind(row.revision)
        .bind(row.display_name)
        .bind(row.description)
        .bind(row.command_json)
        .bind(row.env_json)
        .bind(row.model)
        .bind(row.reasoning_effort)
        .bind(row.read_only_mode)
        .bind(row.detected_json)
        .bind(row.credential_env_json)
        .bind(row.credentials)
        .execute(&self.pool)
        .await?;
        self.write().defs.insert(id, definition.clone());
        Ok(definition)
    }

    /// Delete `id` only when its revision still matches `expected` and it is
    /// not the stored default run agent. Returns `true` if the row was deleted.
    pub async fn delete_if_revision(
        &self,
        id: &AcpAgentId,
        expected: &AcpAgentRevision,
    ) -> Result<bool, AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        if self
            .default_run_agent()
            .and_then(|default| default.acp_agent_id)
            .as_ref()
            == Some(id)
        {
            return Ok(false);
        }
        let result = sqlx::query("DELETE FROM acp_agents WHERE id = ? AND revision = ?")
            .bind(id.as_str())
            .bind(expected.as_str())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        self.write().defs.remove(id);
        Ok(true)
    }

    /// Move the known account credentials in the stored agent `id`'s `env`
    /// to credential slots, returning the values that were in `env`. Empty
    /// when there were none (nothing is written then). The revision
    /// changes; detected options are kept.
    pub async fn take_shared_credentials(
        &self,
        id: &AcpAgentId,
    ) -> Result<BTreeMap<String, String>, AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        let Some(current) = self.get(id) else {
            return Err(AcpAgentStoreError::NotFound { id: id.clone() });
        };
        let mut fields = current.fields.clone();
        let taken =
            acp_agent_store::take_shared_credentials(&mut fields.env, &mut fields.credential_env);
        if taken.is_empty() {
            return Ok(taken);
        }
        let definition = definition_from_fields(id.clone(), fields, current.detected.clone())?;
        let row = AcpAgentSqlRow::from_definition(&definition)?;
        let result = sqlx::query(
            r"
            UPDATE acp_agents SET revision = ?, env_json = ?, credential_env_json = ?
            WHERE id = ? AND revision = ?
            ",
        )
        .bind(row.revision)
        .bind(row.env_json)
        .bind(row.credential_env_json)
        .bind(row.id)
        .bind(current.revision.as_str())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(AcpAgentStoreError::NotFound { id: id.clone() });
        }
        self.write().defs.insert(id.clone(), definition);
        Ok(taken)
    }

    /// Store what the agent `id` offered when its options were detected.
    /// The revision does not change.
    pub async fn set_detected(
        &self,
        id: &AcpAgentId,
        detected: AcpAgentOptions,
    ) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
        let detected_json = encode_json("detected_json", &detected)?;
        let _mutation = self.mutations.lock().await;
        let result = sqlx::query("UPDATE acp_agents SET detected_json = ? WHERE id = ?")
            .bind(detected_json)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(AcpAgentStoreError::NotFound { id: id.clone() });
        }
        let mut state = self.write();
        let definition = state
            .defs
            .get_mut(id)
            .ok_or_else(|| AcpAgentStoreError::NotFound { id: id.clone() })?;
        definition.detected = Some(detected);
        Ok(definition.clone())
    }

    /// The default run agent the web UI stored, if any.
    pub fn default_run_agent(&self) -> Option<RunAgentDefaultSetting> {
        self.read().default_run_agent.clone()
    }

    /// Store the default run agent. `acp` requires an agent, and a named
    /// agent must be in the catalog.
    pub async fn set_default_run_agent(
        &self,
        setting: RunAgentDefaultSetting,
        now: DateTime<Utc>,
    ) -> Result<(), AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        match &setting.acp_agent_id {
            None if setting.backend == AgentBackend::Acp => {
                return Err(AcpAgentStoreError::DefaultAgentRequired);
            }
            Some(id) if !self.read().defs.contains_key(id) => {
                return Err(AcpAgentStoreError::UnknownDefaultAgent { id: id.clone() });
            }
            _ => {}
        }
        sqlx::query(
            "INSERT INTO run_agent_default (singleton, backend, acp_agent_id, updated_at_ms)
             VALUES (1, ?, ?, ?)
             ON CONFLICT(singleton) DO UPDATE SET
                 backend = excluded.backend,
                 acp_agent_id = excluded.acp_agent_id,
                 updated_at_ms = excluded.updated_at_ms",
        )
        .bind(<&'static str>::from(setting.backend))
        .bind(setting.acp_agent_id.as_ref().map(AcpAgentId::as_str))
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        self.write().default_run_agent = Some(setting);
        Ok(())
    }

    /// Remove the stored default run agent, so `settings.toml` applies.
    pub async fn clear_default_run_agent(&self) -> Result<(), AcpAgentStoreError> {
        let _mutation = self.mutations.lock().await;
        sqlx::query("DELETE FROM run_agent_default")
            .execute(&self.pool)
            .await?;
        self.write().default_run_agent = None;
        Ok(())
    }
}

/// Validate `fields` and derive the revision from their canonical JSON (the
/// struct's field order, the environment sorted by name).
fn definition_from_fields(
    id: AcpAgentId,
    fields: AcpAgentFields,
    detected: Option<AcpAgentOptions>,
) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
    acp_agent_store::validate_acp_agent_fields(&fields)?;
    acp_agent_store::validate_acp_agent_credentials(&fields)?;
    let bytes = serde_json::to_vec(&fields).map_err(|source| AcpAgentStoreError::JsonEncode {
        field: "definition",
        source,
    })?;
    Ok(AcpAgentDefinition {
        id,
        revision: AcpAgentRevision::from_bytes(&bytes),
        fields,
        detected,
    })
}

async fn load_definitions(
    pool: &DbPool,
) -> Result<HashMap<AcpAgentId, AcpAgentDefinition>, AcpAgentStoreError> {
    let rows = sqlx::query(
        r"
        SELECT
            id, revision, display_name, description, command_json, env_json,
            model, reasoning_effort, read_only_mode, detected_json,
            credential_env_json, credentials
        FROM acp_agents
        ORDER BY id
        ",
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(definition_from_row)
        .map(|result| result.map(|definition| (definition.id.clone(), definition)))
        .collect()
}

fn definition_from_row(row: &SqliteRow) -> Result<AcpAgentDefinition, AcpAgentStoreError> {
    let id = AcpAgentId::new(row.try_get::<String, _>("id")?)?;
    let revision_text = row.try_get::<String, _>("revision")?;
    let revision = AcpAgentRevision::from_str(&revision_text).map_err(|source| {
        AcpAgentStoreError::StoredRevision {
            id: id.clone(),
            source,
        }
    })?;
    let fields = AcpAgentFields {
        display_name:     row.try_get("display_name")?,
        description:      row.try_get("description")?,
        command:          decode_json(
            &id,
            "command_json",
            &row.try_get::<String, _>("command_json")?,
        )?,
        env:              decode_json::<BTreeMap<String, String>>(
            &id,
            "env_json",
            &row.try_get::<String, _>("env_json")?,
        )?,
        model:            row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        read_only_mode:   row.try_get("read_only_mode")?,
        credential_env:   decode_json(
            &id,
            "credential_env_json",
            &row.try_get::<String, _>("credential_env_json")?,
        )?,
        credentials:      {
            let text = row.try_get::<String, _>("credentials")?;
            AcpCredentialMode::from_str(&text).map_err(|_| AcpAgentStoreError::StoredDefault {
                reason: format!("acp agent {id} has unknown credentials mode {text:?}"),
            })?
        },
    };
    acp_agent_store::validate_acp_agent_fields(&fields)?;
    let detected = row
        .try_get::<Option<String>, _>("detected_json")?
        .map(|json| decode_json(&id, "detected_json", &json))
        .transpose()?;
    Ok(AcpAgentDefinition {
        id,
        revision,
        fields,
        detected,
    })
}

async fn load_default_run_agent(
    pool: &DbPool,
) -> Result<Option<RunAgentDefaultSetting>, AcpAgentStoreError> {
    let Some(row) = sqlx::query("SELECT backend, acp_agent_id FROM run_agent_default")
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let backend_text: String = row.try_get("backend")?;
    let backend =
        AgentBackend::from_str(&backend_text).map_err(|_| AcpAgentStoreError::StoredDefault {
            reason: format!("unknown backend {backend_text:?}"),
        })?;
    let acp_agent_id = row
        .try_get::<Option<String>, _>("acp_agent_id")?
        .map(|id| {
            AcpAgentId::new(id).map_err(|source| AcpAgentStoreError::StoredDefault {
                reason: source.to_string(),
            })
        })
        .transpose()?;
    Ok(Some(RunAgentDefaultSetting {
        backend,
        acp_agent_id,
    }))
}

async fn current_revision(
    transaction: &mut Transaction<'_, Sqlite>,
    id: &AcpAgentId,
) -> Result<Option<AcpAgentRevision>, AcpAgentStoreError> {
    let revision: Option<String> =
        sqlx::query_scalar("SELECT revision FROM acp_agents WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&mut **transaction)
            .await?;
    revision
        .map(|revision| {
            AcpAgentRevision::from_str(&revision).map_err(|source| {
                AcpAgentStoreError::StoredRevision {
                    id: id.clone(),
                    source,
                }
            })
        })
        .transpose()
}

async fn revision_mismatch_error(
    transaction: &mut Transaction<'_, Sqlite>,
    id: &AcpAgentId,
    expected: &AcpAgentRevision,
) -> Result<AcpAgentStoreError, AcpAgentStoreError> {
    let Some(actual) = current_revision(transaction, id).await? else {
        return Ok(AcpAgentStoreError::NotFound { id: id.clone() });
    };
    Ok(AcpAgentStoreError::StaleRevision {
        id: id.clone(),
        expected: expected.clone(),
        actual,
    })
}

struct AcpAgentSqlRow {
    id:                  String,
    revision:            String,
    display_name:        String,
    description:         Option<String>,
    command_json:        String,
    env_json:            String,
    model:               Option<String>,
    reasoning_effort:    Option<String>,
    read_only_mode:      Option<String>,
    detected_json:       Option<String>,
    credential_env_json: String,
    credentials:         &'static str,
}

impl AcpAgentSqlRow {
    fn from_definition(definition: &AcpAgentDefinition) -> Result<Self, AcpAgentStoreError> {
        let fields = &definition.fields;
        Ok(Self {
            id:                  definition.id.to_string(),
            revision:            definition.revision.to_string(),
            display_name:        fields.display_name.clone(),
            description:         fields.description.clone(),
            command_json:        encode_json("command_json", &fields.command)?,
            env_json:            encode_json("env_json", &fields.env)?,
            model:               fields.model.clone(),
            reasoning_effort:    fields.reasoning_effort.clone(),
            read_only_mode:      fields.read_only_mode.clone(),
            detected_json:       definition
                .detected
                .as_ref()
                .map(|detected| encode_json("detected_json", detected))
                .transpose()?,
            credential_env_json: encode_json("credential_env_json", &fields.credential_env)?,
            credentials:         fields.credentials.as_str(),
        })
    }
}

fn encode_json<T: serde::Serialize>(
    field: &'static str,
    value: &T,
) -> Result<String, AcpAgentStoreError> {
    serde_json::to_string(value).map_err(|source| AcpAgentStoreError::JsonEncode { field, source })
}

fn decode_json<T: DeserializeOwned>(
    id: &AcpAgentId,
    field: &'static str,
    value: &str,
) -> Result<T, AcpAgentStoreError> {
    serde_json::from_str(value).map_err(|source| AcpAgentStoreError::JsonDecode {
        id: id.clone(),
        field,
        source,
    })
}
