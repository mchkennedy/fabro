#![expect(
    clippy::unwrap_used,
    reason = "SQLite ACP credential store integration tests use panic-on-failure fixture setup"
)]

use std::collections::BTreeMap;

use chrono::Utc;
use fabro_acp_agent_store::migrations::move_shared_credentials_to_slots;
use fabro_acp_agent_store::{AcpAgentStore, AcpAgentStoreError, UserAcpCredentialStore};
use fabro_db::Database;
use fabro_types::{
    AcpAgentDraft, AcpAgentId, AcpAgentValidationError, AcpCredentialMode, IdpIdentity,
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

fn user(subject: &str) -> IdpIdentity {
    IdpIdentity::new("https://github.com", subject).unwrap()
}

fn dev() -> IdpIdentity {
    IdpIdentity::new("fabro:dev", "dev").unwrap()
}

fn draft(agent: &str, env: &[(&str, &str)], slots: &[&str]) -> AcpAgentDraft {
    AcpAgentDraft {
        id:               id(agent),
        display_name:     "Claude".to_string(),
        description:      None,
        command:          vec!["claude-agent-acp".to_string()],
        model:            None,
        reasoning_effort: None,
        read_only_mode:   None,
        env:              env
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
        credential_env:   slots.iter().map(ToString::to_string).collect(),
        credentials:      AcpCredentialMode::PerUser,
    }
}

fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

#[tokio::test]
async fn a_write_refuses_a_known_credential_in_env_and_a_slot_also_in_env() {
    let (_dir, database) = test_database().await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();

    let error = agents
        .create(draft("claude", &[("CLAUDE_CODE_OAUTH_TOKEN", "t")], &[]))
        .await
        .unwrap_err();
    assert!(
        matches!(error, AcpAgentStoreError::Validation {
            source: AcpAgentValidationError::CredentialInEnv { .. },
        }),
        "{error:?}"
    );
    // `credentials = none` does not open `env` to a known credential.
    let mut none = draft("local", &[("ANTHROPIC_API_KEY", "k")], &[]);
    none.credentials = AcpCredentialMode::None;
    assert!(agents.create(none).await.is_err());

    let error = agents
        .create(draft("claude", &[("MY_TOKEN", "t")], &["MY_TOKEN"]))
        .await
        .unwrap_err();
    assert!(
        matches!(error, AcpAgentStoreError::Validation {
            source: AcpAgentValidationError::SlotInEnv { .. },
        }),
        "{error:?}"
    );

    let created = agents
        .create(draft("claude", &[("HOME_HINT", "x")], &[
            "CLAUDE_CODE_OAUTH_TOKEN",
        ]))
        .await
        .unwrap();
    assert_eq!(created.fields.credential_env, ["CLAUDE_CODE_OAUTH_TOKEN"]);
    // The slots survive a reload.
    let reloaded = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    assert_eq!(
        reloaded.get(&id("claude")).unwrap().fields.credential_env,
        ["CLAUDE_CODE_OAUTH_TOKEN"]
    );
}

#[tokio::test]
async fn a_user_reads_only_their_own_values() {
    let (_dir, database) = test_database().await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    agents
        .create(draft("claude", &[], &["CLAUDE_CODE_OAUTH_TOKEN"]))
        .await
        .unwrap();
    let store = UserAcpCredentialStore::new(database.pool().clone());
    let alice = user("1");
    let bob = user("2");
    store
        .set(
            &alice,
            &id("claude"),
            &values(&[("CLAUDE_CODE_OAUTH_TOKEN", "alice-token")]),
            Utc::now(),
        )
        .await
        .unwrap();

    assert_eq!(
        store.values(&alice).await.unwrap()[&id("claude")]["CLAUDE_CODE_OAUTH_TOKEN"],
        "alice-token"
    );
    assert!(store.values(&bob).await.unwrap().is_empty());
    assert!(store.slots(&bob, &id("claude")).await.unwrap().is_empty());
    assert_eq!(store.slots(&alice, &id("claude")).await.unwrap().len(), 1);

    // The dev user stores and reads its own, apart from everyone else.
    store
        .set(
            &dev(),
            &id("claude"),
            &values(&[("CLAUDE_CODE_OAUTH_TOKEN", "dev-token")]),
            Utc::now(),
        )
        .await
        .unwrap();
    assert_eq!(
        store.values(&dev()).await.unwrap()[&id("claude")]["CLAUDE_CODE_OAUTH_TOKEN"],
        "dev-token"
    );

    // An admin's delete removes a user's values without reading them.
    assert_eq!(store.delete_all(&alice).await.unwrap(), 1);
    assert!(store.values(&alice).await.unwrap().is_empty());
    assert_eq!(store.values(&dev()).await.unwrap().len(), 1);

    // Deleting the agent deletes its values.
    let definition = agents.get(&id("claude")).unwrap();
    agents
        .delete(&id("claude"), &definition.revision)
        .await
        .unwrap();
    assert!(store.values(&dev()).await.unwrap().is_empty());
}

/// Write an agent the way an older release could: a known credential in its
/// shared `env`, which the API now refuses.
async fn insert_legacy_agent(database: &Database, agent: &str) {
    sqlx::query(
        r#"INSERT INTO acp_agents (id, revision, display_name, command_json, env_json)
           VALUES (?, ?, 'Claude', '["claude-agent-acp"]',
                   '{"CLAUDE_CODE_OAUTH_TOKEN":"shared-token","MODE":"fast"}')"#,
    )
    .bind(agent)
    .bind("0".repeat(64))
    .execute(database.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn the_upgrade_moves_shared_credentials_to_slots_and_seeds_the_dev_user_once() {
    let (_dir, database) = test_database().await;
    insert_legacy_agent(&database, "claude").await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    let store = UserAcpCredentialStore::new(database.pool().clone());

    let report = move_shared_credentials_to_slots(&agents, &store, Some(&dev()), Utc::now())
        .await
        .unwrap();
    assert_eq!(report.moved[&id("claude")], ["CLAUDE_CODE_OAUTH_TOKEN"]);
    assert_eq!(report.seeded, 1);
    let migrated = agents.get(&id("claude")).unwrap();
    assert_eq!(migrated.fields.credential_env, ["CLAUDE_CODE_OAUTH_TOKEN"]);
    assert_eq!(migrated.fields.env, values(&[("MODE", "fast")]));
    assert_eq!(
        store.values(&dev()).await.unwrap()[&id("claude")]["CLAUDE_CODE_OAUTH_TOKEN"],
        "shared-token"
    );

    // The second run changes nothing.
    let again = move_shared_credentials_to_slots(&agents, &store, Some(&dev()), Utc::now())
        .await
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(
        agents.get(&id("claude")).unwrap().revision,
        migrated.revision
    );
}

#[tokio::test]
async fn the_upgrade_never_overwrites_a_value_the_user_set() {
    let (_dir, database) = test_database().await;
    insert_legacy_agent(&database, "claude").await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    let store = UserAcpCredentialStore::new(database.pool().clone());
    store
        .set(
            &dev(),
            &id("claude"),
            &values(&[("CLAUDE_CODE_OAUTH_TOKEN", "mine")]),
            Utc::now(),
        )
        .await
        .unwrap();
    let report = move_shared_credentials_to_slots(&agents, &store, Some(&dev()), Utc::now())
        .await
        .unwrap();
    assert_eq!(report.seeded, 0);
    assert_eq!(
        store.values(&dev()).await.unwrap()[&id("claude")]["CLAUDE_CODE_OAUTH_TOKEN"],
        "mine"
    );
}

#[tokio::test]
async fn with_github_sign_in_the_upgrade_discards_the_value() {
    let (_dir, database) = test_database().await;
    insert_legacy_agent(&database, "claude").await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    let store = UserAcpCredentialStore::new(database.pool().clone());

    let report = move_shared_credentials_to_slots(&agents, &store, None, Utc::now())
        .await
        .unwrap();
    assert_eq!(report.discarded, [id("claude")]);
    let migrated = agents.get(&id("claude")).unwrap();
    assert_eq!(migrated.fields.credential_env, ["CLAUDE_CODE_OAUTH_TOKEN"]);
    assert!(!migrated.fields.env.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
    assert!(store.values(&dev()).await.unwrap().is_empty());
    // The discarded value is not in the database at all.
    let leaked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM acp_agents WHERE env_json LIKE '%shared-token%'")
            .fetch_one(database.pool())
            .await
            .unwrap();
    assert_eq!(leaked, 0);
}

#[tokio::test]
async fn a_discarded_shared_value_is_remembered_once_per_agent_and_goes_with_it() {
    let (_dir, database) = test_database().await;
    let agents = AcpAgentStore::load(database.pool().clone()).await.unwrap();
    let credentials = UserAcpCredentialStore::new(database.pool().clone());
    let created = agents
        .create(draft("claude", &[], &["CLAUDE_CODE_OAUTH_TOKEN"]))
        .await
        .unwrap();

    credentials
        .mark_shared_value_discarded(&id("claude"), Utc::now())
        .await
        .unwrap();
    credentials
        .mark_shared_value_discarded(&id("claude"), Utc::now())
        .await
        .unwrap();
    // An agent that is not in the catalog is not remembered.
    credentials
        .mark_shared_value_discarded(&id("nobody"), Utc::now())
        .await
        .unwrap();
    assert_eq!(
        credentials.shared_value_discarded().await.unwrap(),
        [id("claude")].into_iter().collect()
    );

    agents
        .delete(&id("claude"), &created.revision)
        .await
        .unwrap();
    assert!(
        credentials
            .shared_value_discarded()
            .await
            .unwrap()
            .is_empty()
    );
}
