//! The server's default model for runs: the model a run's stages use when the
//! workflow and the run name none.
//!
//! `settings.toml` gives it as `[run.model]`. The web UI may store another
//! ([`RunModelDefaultStore`]); the stored value is laid over the file's
//! `[run]` defaults by [`overlay`], which `AppState::manifest_run_defaults`
//! applies on every read. Node, stylesheet, launch, graph and `workflow.toml`
//! choices still win over the result, as they do over the file.

use std::collections::HashSet;
use std::sync::{RwLock, RwLockReadGuard};

use chrono::{DateTime, Utc};
use fabro_config::{RunLayer, RunModelLayer};
use fabro_db::DbPool;
use fabro_llm::selection;
use fabro_types::RunModelDefaultSetting;
use lithos_llm::catalog::{Catalog, ModelId, Offering, ProviderId};
use sqlx::Row as _;
use tokio::sync::Mutex;

/// Why the stored default model could not be read or written.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RunModelDefaultStoreError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("the stored default model is invalid: {reason}")]
    StoredDefault { reason: &'static str },
}

/// SQLite-backed store for the default model the web UI chose.
///
/// Reads are synchronous, because settings resolution is: the row is loaded
/// at startup and held in memory. Writes are serialized within this process
/// and update the in-memory copy after they commit.
pub(crate) struct RunModelDefaultStore {
    pool:      DbPool,
    mutations: Mutex<()>,
    current:   RwLock<Option<RunModelDefaultSetting>>,
}

impl std::fmt::Debug for RunModelDefaultStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunModelDefaultStore")
            .finish_non_exhaustive()
    }
}

impl RunModelDefaultStore {
    /// Load the stored default, if any.
    pub(crate) async fn load(pool: DbPool) -> Result<Self, RunModelDefaultStoreError> {
        let current = load_row(&pool).await?;
        Ok(Self {
            pool,
            mutations: Mutex::new(()),
            current: RwLock::new(current),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, Option<RunModelDefaultSetting>> {
        self.current
            .read()
            .expect("run model default lock poisoned")
    }

    /// The default model the web UI stored, if any.
    pub(crate) fn get(&self) -> Option<RunModelDefaultSetting> {
        self.read().clone()
    }

    /// Store the default model. The caller has resolved both ids against the
    /// catalog.
    pub(crate) async fn set(
        &self,
        setting: RunModelDefaultSetting,
        now: DateTime<Utc>,
    ) -> Result<(), RunModelDefaultStoreError> {
        let _mutation = self.mutations.lock().await;
        sqlx::query(
            "INSERT INTO run_model_default (singleton, provider, model, updated_at_ms)
             VALUES (1, ?, ?, ?)
             ON CONFLICT(singleton) DO UPDATE SET
                 provider = excluded.provider,
                 model = excluded.model,
                 updated_at_ms = excluded.updated_at_ms",
        )
        .bind(setting.provider.as_str())
        .bind(setting.model.as_str())
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        *self
            .current
            .write()
            .expect("run model default lock poisoned") = Some(setting);
        Ok(())
    }

    /// Remove the stored default, so `settings.toml` applies.
    pub(crate) async fn clear(&self) -> Result<(), RunModelDefaultStoreError> {
        let _mutation = self.mutations.lock().await;
        sqlx::query("DELETE FROM run_model_default")
            .execute(&self.pool)
            .await?;
        *self
            .current
            .write()
            .expect("run model default lock poisoned") = None;
        Ok(())
    }
}

async fn load_row(
    pool: &DbPool,
) -> Result<Option<RunModelDefaultSetting>, RunModelDefaultStoreError> {
    let Some(row) = sqlx::query("SELECT provider, model FROM run_model_default")
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let provider: String = row.try_get("provider")?;
    let model: String = row.try_get("model")?;
    if provider.trim().is_empty() {
        return Err(RunModelDefaultStoreError::StoredDefault {
            reason: "empty provider",
        });
    }
    if model.trim().is_empty() {
        return Err(RunModelDefaultStoreError::StoredDefault {
            reason: "empty model",
        });
    }
    Ok(Some(RunModelDefaultSetting {
        provider: ProviderId::new(provider),
        model:    ModelId::new(model),
    }))
}

/// `file` with the stored default model laid over `[run.model]`.
///
/// - `name` becomes the qualified `provider/model`, which pins the route and
///   reaches only stages that name no model.
/// - `provider` is unset. Petri gives the run settings' provider to every stage
///   that names none, including one that names its own model, so a provider
///   here would move such a stage onto the wrong provider.
/// - `controls` are unset: they were written for the file's model, and an
///   effort or speed the saved model lacks fails at the provider.
/// - `fallbacks` are kept: they are keyed by model across the workflow.
pub(crate) fn overlay(file: &RunLayer, stored: &RunModelDefaultSetting) -> RunLayer {
    let mut run = file.clone();
    let model = run.model.get_or_insert_with(RunModelLayer::default);
    model.name = Some(stored.qualified());
    model.provider = None;
    model.controls = None;
    run
}

/// Where the default model comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultModelSource {
    /// Chosen in the web UI.
    Web,
    /// `[run.model]` of `settings.toml` (or `fabro server start --model`).
    SettingsFile,
    /// Nothing names one: the default of the highest-priority ready provider.
    Automatic,
}

/// A catalog offering by its canonical ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelChoice {
    pub(crate) provider: ProviderId,
    pub(crate) model:    ModelId,
}

impl ModelChoice {
    fn from_offering(offering: &Offering<'_>) -> Self {
        Self {
            provider: offering.provider.id().clone(),
            model:    ModelId::new(offering.model.id().to_string()),
        }
    }

    /// The provider-qualified selector, `provider/model`.
    pub(crate) fn qualified(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

/// The model a run's stages use when nothing more specific names one, and
/// what the callers that are not runs use instead when it is not ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefaultModel {
    /// The resolved default, or `None` when nothing resolves.
    pub(crate) resolved:   Option<ModelChoice>,
    /// The text `[run.model]` holds, for showing a value that does not
    /// resolve. `None` when it names nothing.
    pub(crate) configured: Option<String>,
    pub(crate) source:     DefaultModelSource,
    /// The resolved default's provider has a working credential.
    pub(crate) ready:      bool,
    /// What Ask Fabro, pull request text and completions use right now: the
    /// default when it is ready, the automatic choice when it is not, `None`
    /// when no provider is ready.
    pub(crate) in_use:     Option<ModelChoice>,
}

/// Resolve the overlaid `[run.model]` against the catalog. `stored` says
/// whether the web UI's value is laid over it; `ready` is the set of
/// providers with a working credential.
pub(crate) fn resolve_default_model(
    catalog: &Catalog,
    model: Option<&RunModelLayer>,
    stored: bool,
    ready: &HashSet<ProviderId>,
) -> DefaultModel {
    let provider = model
        .and_then(|model| model.provider.as_deref())
        .map(str::trim)
        .filter(|provider| !provider.is_empty());
    let name = model
        .and_then(|model| model.name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let automatic = || {
        selection::select_default(catalog, ready)
            .ok()
            .map(|offering| ModelChoice::from_offering(&offering))
    };
    if provider.is_none() && name.is_none() {
        let resolved = automatic();
        return DefaultModel {
            ready: resolved.is_some(),
            in_use: resolved.clone(),
            resolved,
            configured: None,
            source: DefaultModelSource::Automatic,
        };
    }
    let source = if stored {
        DefaultModelSource::Web
    } else {
        DefaultModelSource::SettingsFile
    };
    let configured = Some(match (provider, name) {
        (Some(provider), Some(name)) if !name.starts_with(&format!("{provider}/")) => {
            format!("{provider}/{name}")
        }
        (_, Some(name)) => name.to_string(),
        (Some(provider), None) => provider.to_string(),
        (None, None) => unreachable!("handled above"),
    });
    let explicit = provider.map(ProviderId::new);
    let resolve = |eligible: &HashSet<ProviderId>| match name {
        Some(name) => selection::select(catalog, name, explicit.as_ref(), eligible)
            .ok()
            .map(|offering| ModelChoice::from_offering(&offering)),
        None => selection::resolve_selection(catalog, None, explicit.as_ref(), eligible)
            .ok()
            .map(|selected| ModelChoice {
                provider: selected.provider,
                model:    ModelId::new(selected.model),
            }),
    };
    if let Some(resolved) = resolve(ready) {
        return DefaultModel {
            in_use: Some(resolved.clone()),
            resolved: Some(resolved),
            configured,
            source,
            ready: true,
        };
    }
    let enabled = catalog.enabled_provider_ids().into_iter().collect();
    DefaultModel {
        resolved: resolve(&enabled),
        configured,
        source,
        ready: false,
        in_use: automatic(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_layer(source: &str) -> RunLayer {
        format!("_version = 1\n{source}")
            .parse::<fabro_config::SettingsLayer>()
            .expect("settings parse")
            .run
            .unwrap_or_default()
    }

    fn stored(provider: &str, model: &str) -> RunModelDefaultSetting {
        RunModelDefaultSetting {
            provider: ProviderId::new(provider),
            model:    ModelId::new(model),
        }
    }

    #[test]
    fn the_overlay_writes_a_qualified_name_and_drops_provider_and_controls() {
        let file = run_layer(
            "[run.model]\nprovider = \"openai\"\nname = \"gpt-5.4\"\n\
             [run.model.controls]\nreasoning_effort = \"xhigh\"\nspeed = \"fast\"\n\
             [run.model.fallbacks]\n\"gpt-5.4\" = [\"anthropic\"]\n\
             [run.agent]\nfabro_tools = true\n",
        );
        let run = overlay(&file, &stored("anthropic", "claude-sonnet-5.5"));
        let model = run.model.as_ref().expect("model");
        assert_eq!(model.name.as_deref(), Some("anthropic/claude-sonnet-5.5"));
        assert_eq!(model.provider, None);
        assert_eq!(model.controls, None);
        assert_eq!(
            model.fallbacks,
            file.model.as_ref().unwrap().fallbacks,
            "the file's fallbacks are kept"
        );
        assert_eq!(run.agent, file.agent, "the rest of [run] is untouched");
    }

    #[test]
    fn a_file_with_no_model_table_gets_one() {
        let run = overlay(&RunLayer::default(), &stored("openai", "gpt-5.4"));
        let model = run.model.expect("model");
        assert_eq!(model.name.as_deref(), Some("openai/gpt-5.4"));
        assert_eq!(model.provider, None);
    }

    #[test]
    fn a_model_id_with_a_slash_keeps_its_provider_prefix() {
        let run = overlay(
            &RunLayer::default(),
            &stored("openrouter", "openai/gpt-5.6-sol"),
        );
        assert_eq!(
            run.model.and_then(|model| model.name).as_deref(),
            Some("openrouter/openai/gpt-5.6-sol")
        );
    }

    #[tokio::test]
    async fn the_store_keeps_its_value_across_a_reload_and_clears_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = fabro_db::Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .expect("db connect");
        db.migrate().await.expect("db migrate");
        let pool = db.clone_pool();
        let store = RunModelDefaultStore::load(pool.clone()).await.unwrap();
        assert_eq!(store.get(), None);
        store
            .set(stored("anthropic", "claude-sonnet-5.5"), Utc::now())
            .await
            .unwrap();
        store
            .set(stored("openai", "gpt-5.4"), Utc::now())
            .await
            .unwrap();
        assert_eq!(store.get(), Some(stored("openai", "gpt-5.4")));
        let reloaded = RunModelDefaultStore::load(pool.clone()).await.unwrap();
        assert_eq!(reloaded.get(), Some(stored("openai", "gpt-5.4")));
        reloaded.clear().await.unwrap();
        assert_eq!(reloaded.get(), None);
        let again = RunModelDefaultStore::load(pool).await.unwrap();
        assert_eq!(again.get(), None);
    }

    fn ids(ids: &[&str]) -> HashSet<ProviderId> {
        ids.iter().map(|id| ProviderId::new(*id)).collect()
    }

    fn model_layer(provider: Option<&str>, name: Option<&str>) -> RunModelLayer {
        RunModelLayer {
            provider: provider.map(str::to_string),
            name: name.map(str::to_string),
            ..RunModelLayer::default()
        }
    }

    fn choice(provider: &str, model: &str) -> ModelChoice {
        ModelChoice {
            provider: ProviderId::new(provider),
            model:    ModelId::new(model),
        }
    }

    fn automatic_for(catalog: &Catalog, ready: &HashSet<ProviderId>) -> ModelChoice {
        ModelChoice::from_offering(&selection::select_default(catalog, ready).unwrap())
    }

    #[test]
    fn a_web_value_resolves_to_its_ids_and_says_so() {
        let catalog = fabro_llm::test_support::test_catalog();
        let file = RunLayer::default();
        let run = overlay(&file, &stored("anthropic", "claude-sonnet-5.5"));
        let ready = ids(&["openai", "anthropic"]);
        let default = resolve_default_model(&catalog, run.model.as_ref(), true, &ready);
        assert_eq!(default, DefaultModel {
            resolved:   Some(choice("anthropic", "claude-sonnet-5.5")),
            configured: Some("anthropic/claude-sonnet-5.5".to_string()),
            source:     DefaultModelSource::Web,
            ready:      true,
            in_use:     Some(choice("anthropic", "claude-sonnet-5.5")),
        });
    }

    #[test]
    fn a_file_value_with_a_provider_resolves_on_that_provider() {
        let catalog = fabro_llm::test_support::test_catalog();
        let model = model_layer(Some("openai"), Some("gpt-5.4"));
        let default = resolve_default_model(
            &catalog,
            Some(&model),
            false,
            &ids(&["openai", "anthropic"]),
        );
        assert_eq!(default.resolved, Some(choice("openai", "gpt-5.4")));
        assert_eq!(default.configured.as_deref(), Some("openai/gpt-5.4"));
        assert_eq!(default.source, DefaultModelSource::SettingsFile);
        assert!(default.ready);
    }

    #[test]
    fn a_file_alias_with_no_provider_is_resolved_not_copied() {
        let catalog = fabro_llm::test_support::test_catalog();
        let model = model_layer(None, Some("sonnet"));
        let default = resolve_default_model(
            &catalog,
            Some(&model),
            false,
            &ids(&["openai", "anthropic"]),
        );
        assert_eq!(
            default.resolved,
            Some(choice("anthropic", "claude-sonnet-5.5"))
        );
        assert_eq!(default.configured.as_deref(), Some("sonnet"));
    }

    #[test]
    fn a_provider_alone_resolves_to_its_default() {
        let catalog = fabro_llm::test_support::test_catalog();
        let ready = ids(&["openai", "anthropic"]);
        let model = model_layer(Some("openai"), None);
        let default = resolve_default_model(&catalog, Some(&model), false, &ready);
        assert_eq!(
            default.resolved,
            Some(automatic_for(&catalog, &ids(&["openai"])))
        );
        assert_eq!(default.configured.as_deref(), Some("openai"));
        assert!(default.ready);
    }

    #[test]
    fn nothing_named_is_the_automatic_choice() {
        let catalog = fabro_llm::test_support::test_catalog();
        let ready = ids(&["openai", "anthropic"]);
        let default = resolve_default_model(&catalog, None, false, &ready);
        assert_eq!(default.source, DefaultModelSource::Automatic);
        assert_eq!(default.resolved, Some(automatic_for(&catalog, &ready)));
        assert_eq!(default.in_use, default.resolved);
        assert!(default.ready);
        assert_eq!(default.configured, None);

        let none = resolve_default_model(&catalog, None, false, &HashSet::new());
        assert_eq!(none.resolved, None);
        assert_eq!(none.in_use, None);
        assert!(!none.ready);
    }

    #[test]
    fn a_default_whose_provider_has_no_key_is_not_ready_and_the_helpers_fall_back() {
        let catalog = fabro_llm::test_support::test_catalog();
        let run = overlay(
            &RunLayer::default(),
            &stored("anthropic", "claude-sonnet-5.5"),
        );
        let ready = ids(&["openai"]);
        let default = resolve_default_model(&catalog, run.model.as_ref(), true, &ready);
        assert_eq!(
            default.resolved,
            Some(choice("anthropic", "claude-sonnet-5.5"))
        );
        assert!(!default.ready);
        assert_eq!(default.in_use, Some(automatic_for(&catalog, &ready)));
        assert_eq!(default.in_use.unwrap().provider, ProviderId::new("openai"));
    }

    #[test]
    fn a_value_that_does_not_resolve_keeps_its_text() {
        let catalog = fabro_llm::test_support::test_catalog();
        let ready = ids(&["openai"]);
        let typo = model_layer(None, Some("gtp-5.4"));
        let default = resolve_default_model(&catalog, Some(&typo), false, &ready);
        assert_eq!(default.resolved, None);
        assert_eq!(default.configured.as_deref(), Some("gtp-5.4"));
        assert!(!default.ready);
        assert_eq!(default.in_use, Some(automatic_for(&catalog, &ready)));

        // A pass-through id pinned to a provider is not a catalog model.
        let passthrough = model_layer(Some("openai"), Some("private-preview"));
        let default = resolve_default_model(&catalog, Some(&passthrough), false, &ready);
        assert_eq!(default.resolved, None);
        assert_eq!(
            default.configured.as_deref(),
            Some("openai/private-preview")
        );
    }
}
