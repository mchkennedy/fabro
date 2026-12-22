#![expect(
    clippy::unwrap_used,
    reason = "SQLite ACP agent store integration tests use panic-on-failure fixture setup"
)]

use std::collections::BTreeMap;

use chrono::Utc;
use fabro_acp_agent_store::{AcpAgentStore, AcpAgentStoreError};
use fabro_db::Database;
use fabro_types::{
    AcpAgentDraft, AcpAgentId, AcpAgentOptionValue, AcpAgentOptions, AcpAgentReplace,
    AcpAgentRevision, AcpCredentialMode, AgentBackend, RunAgentDefaultSetting,
};

async fn test_database() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let database = Database::connect(dir.path().join("fabro.sqlite3"))
        .await
        .unwrap();
    database.migrate().await.unwrap();
    (dir, database)
}

fn id(value: &str) -> AcpAgentId {
    AcpAgentId::new(value).unwrap()
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

fn draft(agent: &str) -> AcpAgentDraft {
    AcpAgentDraft {
        id:               id(agent),
        display_name:     "Claude".to_string(),
        description:      Some("Claude Code".to_string()),
        command:          vec!["claude-agent-acp".to_string(), "--stdio".to_string()],
        model:            Some("opus".to_string()),
        reasoning_effort: Some("high".to_string()),
        read_only_mode:   Some("plan".to_string()),
        env:              env(&[("KEEP", "kept"), ("BOTH", "old"), ("DROP", "gone")]),
        credential_env:   Vec::new(),
        credentials:      AcpCredentialMode::PerUser,
    }
}

fn replacement(command: &[&str]) -> AcpAgentReplace {
    AcpAgentReplace {
        display_name:      "Claude 2".to_string(),
        description:       None,
        command:           command.iter().map(ToString::to_string).collect(),
        model:             None,
        reasoning_effort:  Some("low".to_string()),
        read_only_mode:    None,
        env:               env(&[("BOTH", "new"), ("ADDED", "added")]),
        preserve_env_keys: vec!["KEEP".to_string(), "BOTH".to_string()],
        credential_env:    Vec::new(),
        credentials:       AcpCredentialMode::PerUser,
    }
}

fn options() -> AcpAgentOptions {
    AcpAgentOptions {
        detected_at:              Utc::now(),
        environment_id:           "default".to_string(),
        protocol_version:         1,
        models:                   vec![AcpAgentOptionValue {
            value: "opus".to_string(),
            name: "Opus".to_string(),
            ..AcpAgentOptionValue::default()
        }],
        current_model:            Some("opus".to_string()),
        reasoning_efforts:        Vec::new(),
        current_reasoning_effort: None,
        modes:                    Vec::new(),
    }
}

#[tokio::test]
async fn create_get_list_and_reload_round_trip() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert!(store.list_views().is_empty());

    let created = store.create(draft("claude")).await.unwrap();
    assert_eq!(created.revision.as_str().len(), 64);
    store.create(draft("another")).await.unwrap();
    assert_eq!(
        store
            .list_views()
            .iter()
            .map(|view| view.id.to_string())
            .collect::<Vec<_>>(),
        ["another", "claude"]
    );
    let view = &store.list_views()[1];
    assert_eq!(view.env_keys, ["BOTH", "DROP", "KEEP"]);
    assert_eq!(view.detected, None);

    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.get(&id("claude")), Some(created));

    let entry = &reloaded.catalog_settings()["claude"];
    assert_eq!(entry.config.command, "claude-agent-acp");
    assert_eq!(entry.config.args, ["--stdio"]);
    assert_eq!(entry.config.env["KEEP"], "kept");
    assert_eq!(entry.model.as_deref(), Some("opus"));
    assert_eq!(entry.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(entry.read_only_mode.as_deref(), Some("plan"));
}

#[tokio::test]
async fn create_refuses_a_duplicate_id_and_invalid_fields() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    store.create(draft("claude")).await.unwrap();
    assert!(matches!(
        store.create(draft("claude")).await,
        Err(AcpAgentStoreError::AlreadyExists { .. })
    ));
    let mut empty_command = draft("other");
    empty_command.command.clear();
    assert!(matches!(
        store.create(empty_command).await,
        Err(AcpAgentStoreError::Validation { .. })
    ));
    assert!(store.get(&id("other")).is_none());
}

#[tokio::test]
async fn replace_is_revision_guarded_and_merges_the_environment() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    let created = store.create(draft("claude")).await.unwrap();

    let stale = AcpAgentRevision::from_bytes(b"stale");
    assert!(matches!(
        store
            .replace(&id("claude"), &stale, replacement(&["agent"]))
            .await,
        Err(AcpAgentStoreError::StaleRevision { .. })
    ));
    assert!(matches!(
        store
            .replace(&id("missing"), &stale, replacement(&["agent"]))
            .await,
        Err(AcpAgentStoreError::NotFound { .. })
    ));

    let replaced = store
        .replace(&id("claude"), &created.revision, replacement(&["agent"]))
        .await
        .unwrap();
    assert_ne!(replaced.revision, created.revision);
    assert_eq!(
        replaced.fields.env,
        env(&[("ADDED", "added"), ("BOTH", "new"), ("KEEP", "kept")])
    );
    assert_eq!(replaced.fields.model, None);
    assert_eq!(replaced.fields.reasoning_effort.as_deref(), Some("low"));

    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.get(&id("claude")), Some(replaced));
}

#[tokio::test]
async fn detection_keeps_the_revision_and_survives_a_replace_of_the_same_command_only() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    let created = store.create(draft("claude")).await.unwrap();

    let detected = store.set_detected(&id("claude"), options()).await.unwrap();
    assert_eq!(detected.revision, created.revision);
    assert_eq!(detected.detected, Some(options_like(&detected)));
    assert!(matches!(
        store.set_detected(&id("missing"), options()).await,
        Err(AcpAgentStoreError::NotFound { .. })
    ));

    // The same command keeps what was detected; the revision still moves.
    let same = store
        .replace(
            &id("claude"),
            &created.revision,
            replacement(&["claude-agent-acp", "--stdio"]),
        )
        .await
        .unwrap();
    assert!(same.detected.is_some());
    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.get(&id("claude")), Some(same.clone()));

    // Another command is another program: what was detected is dropped.
    let other = store
        .replace(&id("claude"), &same.revision, replacement(&["other-agent"]))
        .await
        .unwrap();
    assert_eq!(other.detected, None);
    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.get(&id("claude")).unwrap().detected, None);
}

fn options_like(definition: &fabro_types::AcpAgentDefinition) -> AcpAgentOptions {
    definition.detected.clone().unwrap()
}

#[tokio::test]
async fn delete_is_revision_guarded() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    let created = store.create(draft("claude")).await.unwrap();
    let stale = AcpAgentRevision::from_bytes(b"stale");
    assert!(matches!(
        store.delete(&id("claude"), &stale).await,
        Err(AcpAgentStoreError::StaleRevision { .. })
    ));
    assert!(matches!(
        store.delete(&id("missing"), &stale).await,
        Err(AcpAgentStoreError::NotFound { .. })
    ));
    store
        .delete(&id("claude"), &created.revision)
        .await
        .unwrap();
    assert!(store.get(&id("claude")).is_none());
    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert!(reloaded.list().is_empty());
}

#[tokio::test]
async fn the_default_run_agent_is_validated_stored_and_protects_its_agent() {
    let (_dir, database) = test_database().await;
    let store = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    let created = store.create(draft("claude")).await.unwrap();
    assert_eq!(store.default_run_agent(), None);

    assert!(matches!(
        store
            .set_default_run_agent(
                RunAgentDefaultSetting {
                    backend:      AgentBackend::Acp,
                    acp_agent_id: None,
                },
                Utc::now()
            )
            .await,
        Err(AcpAgentStoreError::DefaultAgentRequired)
    ));
    assert!(matches!(
        store
            .set_default_run_agent(
                RunAgentDefaultSetting {
                    backend:      AgentBackend::Api,
                    acp_agent_id: Some(id("missing")),
                },
                Utc::now()
            )
            .await,
        Err(AcpAgentStoreError::UnknownDefaultAgent { .. })
    ));
    assert_eq!(store.default_run_agent(), None);

    let on_acp = RunAgentDefaultSetting {
        backend:      AgentBackend::Acp,
        acp_agent_id: Some(id("claude")),
    };
    store
        .set_default_run_agent(on_acp.clone(), Utc::now())
        .await
        .unwrap();
    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.default_run_agent(), Some(on_acp));

    assert!(matches!(
        store.delete(&id("claude"), &created.revision).await,
        Err(AcpAgentStoreError::DefaultRunAgent { .. })
    ));
    assert!(store.get(&id("claude")).is_some());

    // `api` with no agent replaces the row, and frees the agent.
    let on_api = RunAgentDefaultSetting {
        backend:      AgentBackend::Api,
        acp_agent_id: None,
    };
    store
        .set_default_run_agent(on_api.clone(), Utc::now())
        .await
        .unwrap();
    assert_eq!(store.default_run_agent(), Some(on_api));
    store
        .delete(&id("claude"), &created.revision)
        .await
        .unwrap();

    store.clear_default_run_agent().await.unwrap();
    assert_eq!(store.default_run_agent(), None);
    let reloaded = AcpAgentStore::load(database.clone_pool()).await.unwrap();
    assert_eq!(reloaded.default_run_agent(), None);
}
