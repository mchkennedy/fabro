#![expect(
    clippy::unwrap_used,
    reason = "SQLite project-store integration tests use panic-on-failure fixture setup"
)]

use chrono::{TimeZone as _, Utc};
use fabro_db::Database;
use fabro_project::{
    PollCursor, PollCursorStore, PollStream, ProjectDraft, ProjectId, ProjectReplace,
    ProjectRevision, ProjectSettings, ProjectStore, ProjectStoreError, TriggerEventStore,
    TriggerOutcome,
};
use fabro_types::auth::IdpIdentity;
use fabro_types::{ActingUser, Principal, SystemActorKind};

async fn test_store() -> (tempfile::TempDir, Database, ProjectStore) {
    let dir = tempfile::tempdir().unwrap();
    let database = Database::connect(dir.path().join("fabro.sqlite3"))
        .await
        .unwrap();
    database.migrate().await.unwrap();
    let store = ProjectStore::new(database.clone_pool());
    (dir, database, store)
}

fn creator() -> Principal {
    Principal::System {
        system_kind: SystemActorKind::Engine,
    }
}

fn draft(repository: &str) -> ProjectDraft {
    ProjectDraft {
        id:             None,
        name:           None,
        repository:     repository.to_string(),
        default_branch: "main".to_string(),
        environment_id: "default".to_string(),
        settings:       None,
    }
}

fn now() -> chrono::DateTime<Utc> {
    Utc.timestamp_millis_opt(1_765_000_000_000).unwrap()
}

#[tokio::test]
async fn create_then_read_back_by_id_and_repository() {
    let (_dir, _db, store) = test_store().await;
    let created = store
        .create(draft("Acme/Web-App"), creator(), now())
        .await
        .unwrap();
    assert_eq!(created.id.as_str(), "web-app");
    assert_eq!(created.repository, "acme/web-app");
    assert_eq!(created.settings, ProjectSettings::default());

    let by_id = store.get(&created.id).await.unwrap().unwrap();
    assert_eq!(by_id, created);
    let by_repository = store
        .get_by_repository("ACME/web-app")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_repository, created);
    assert!(
        store
            .get_by_repository("not a slug")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(store.list().await.unwrap(), vec![created]);
}

#[tokio::test]
async fn a_repository_is_one_project_in_any_letter_case() {
    let (_dir, _db, store) = test_store().await;
    store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let mut other = draft("ACME/App");
    other.id = Some(ProjectId::new("other").unwrap());
    let err = store.create(other, creator(), now()).await.unwrap_err();
    assert!(
        matches!(&err, ProjectStoreError::RepositoryTaken { repository } if repository == "acme/app"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_duplicate_id_is_refused() {
    let (_dir, _db, store) = test_store().await;
    store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let err = store
        .create(draft("other/app"), creator(), now())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ProjectStoreError::AlreadyExists { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn replace_needs_the_current_revision() {
    let (_dir, _db, store) = test_store().await;
    let created = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let mut settings = ProjectSettings::default();
    settings.github.label_triggers = true;
    let replace = ProjectReplace {
        name: "App".to_string(),
        default_branch: "trunk".to_string(),
        environment_id: "default".to_string(),
        settings,
    };
    let later = now() + chrono::Duration::seconds(5);
    let replaced = store
        .replace(&created.id, &created.revision, replace.clone(), None, later)
        .await
        .unwrap();
    assert_ne!(replaced.revision, created.revision);
    assert_eq!(replaced.default_branch, "trunk");
    assert_eq!(replaced.created_at, created.created_at);
    assert_eq!(replaced.updated_at, later);
    assert_eq!(store.get(&created.id).await.unwrap().unwrap(), replaced);

    let err = store
        .replace(&created.id, &created.revision, replace, None, later)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ProjectStoreError::StaleRevision { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn delete_needs_the_current_revision_and_reports_missing() {
    let (_dir, _db, store) = test_store().await;
    let created = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let stale = ProjectRevision::from_bytes(b"stale");
    let err = store.delete(&created.id, &stale).await.unwrap_err();
    assert!(
        matches!(err, ProjectStoreError::StaleRevision { .. }),
        "{err:?}"
    );
    store.delete(&created.id, &created.revision).await.unwrap();
    assert!(store.get(&created.id).await.unwrap().is_none());
    let err = store
        .delete(&created.id, &created.revision)
        .await
        .unwrap_err();
    assert!(matches!(err, ProjectStoreError::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn a_trigger_event_is_claimed_once_and_its_outcome_kept() {
    let (_dir, database, store) = test_store().await;
    let project = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let events = TriggerEventStore::new(database.clone_pool());

    assert!(
        events
            .claim("delivery-1", &project.id, "issue_comment", now())
            .await
            .unwrap()
    );
    assert!(
        !events
            .claim("delivery-1", &project.id, "issue_comment", now())
            .await
            .unwrap()
    );
    events
        .finish("delivery-1", TriggerOutcome::Started, Some("run-1"))
        .await
        .unwrap();

    let latest = events.latest(&project.id).await.unwrap().unwrap();
    assert_eq!(latest.event_key, "delivery-1");
    assert_eq!(latest.outcome, TriggerOutcome::Started);
    assert_eq!(latest.detail.as_deref(), Some("run-1"));
    assert_eq!(latest.received_at, now());

    let later = now() + chrono::Duration::days(8);
    assert_eq!(events.prune(later).await.unwrap(), 1);
    assert!(events.get("delivery-1").await.unwrap().is_none());
}

#[tokio::test]
async fn deleting_a_project_deletes_its_trigger_events() {
    let (_dir, database, store) = test_store().await;
    let project = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let events = TriggerEventStore::new(database.clone_pool());
    events
        .claim("delivery-1", &project.id, "issues", now())
        .await
        .unwrap();

    store.delete(&project.id, &project.revision).await.unwrap();

    assert!(events.get("delivery-1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_poll_cursor_is_kept_per_stream_and_deleted_with_its_project() {
    let (_dir, database, store) = test_store().await;
    let project = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    let cursors = PollCursorStore::new(database.clone_pool());
    assert!(
        cursors
            .get(&project.id, PollStream::Comments)
            .await
            .unwrap()
            .is_none()
    );

    let cursor = PollCursor {
        etag:  Some("W/\"abc\"".to_string()),
        since: Some(now()),
    };
    cursors
        .put(&project.id, PollStream::Comments, &cursor)
        .await
        .unwrap();
    let moved = PollCursor {
        etag:  None,
        since: Some(now() + chrono::Duration::minutes(1)),
    };
    cursors
        .put(&project.id, PollStream::Comments, &moved)
        .await
        .unwrap();
    assert_eq!(
        cursors
            .get(&project.id, PollStream::Comments)
            .await
            .unwrap(),
        Some(moved)
    );
    assert!(
        cursors
            .get(&project.id, PollStream::Events)
            .await
            .unwrap()
            .is_none()
    );

    store.delete(&project.id, &project.revision).await.unwrap();
    assert!(
        cursors
            .get(&project.id, PollStream::Comments)
            .await
            .unwrap()
            .is_none()
    );
}

fn user(login: &str, subject: &str) -> ActingUser {
    ActingUser::new(
        IdpIdentity::new("https://github.com", subject).unwrap(),
        login,
    )
}

#[tokio::test]
async fn the_run_as_user_is_cleared_when_someone_else_changes_the_github_triggers() {
    let (_dir, _db, store) = test_store().await;
    let created = store
        .create(draft("acme/app"), creator(), now())
        .await
        .unwrap();
    assert_eq!(created.run_as, None);
    let alice = user("alice", "1001");
    let bob = user("bob", "1002");
    let taken = store.set_run_as(&created.id, Some(&alice)).await.unwrap();
    assert_eq!(taken.run_as.as_ref(), Some(&alice));
    assert_eq!(taken.revision, created.revision, "taking is not an edit");

    let rename = |name: &str, settings: ProjectSettings| ProjectReplace {
        name: name.to_string(),
        default_branch: "main".to_string(),
        environment_id: "default".to_string(),
        settings,
    };
    // Bob renames the project: the triggers are untouched, the run-as user stays.
    let renamed = store
        .replace(
            &created.id,
            &taken.revision,
            rename("Renamed", created.settings.clone()),
            Some(&bob.identity),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(renamed.run_as.as_ref(), Some(&alice));

    // Alice widens the triggers herself: she stays.
    let mut wider = created.settings.clone();
    wider.github.label_triggers = !wider.github.label_triggers;
    let by_alice = store
        .replace(
            &created.id,
            &renamed.revision,
            rename("Renamed", wider.clone()),
            Some(&alice.identity),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(by_alice.run_as.as_ref(), Some(&alice));

    // Bob changes them: the run-as user is cleared.
    let mut narrower = wider;
    narrower.trigger_workflows.push("fix".to_string());
    let by_bob = store
        .replace(
            &created.id,
            &by_alice.revision,
            rename("Renamed", narrower),
            Some(&bob.identity),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(by_bob.run_as, None);
    assert_eq!(store.get(&created.id).await.unwrap().unwrap().run_as, None);
}
