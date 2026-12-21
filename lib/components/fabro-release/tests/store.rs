#![expect(
    clippy::unwrap_used,
    reason = "SQLite release-store integration tests use panic-on-failure fixture setup"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use fabro_db::Database;
use fabro_project::{Project, ProjectDraft, ProjectId, ProjectStore};
use fabro_release::{
    NewRelease, RecordedChange, ReleaseChangeAuthor, ReleaseCut, ReleaseReplace, ReleaseRevision,
    ReleaseStore, ReleaseStoreError, ReleaseTrackReplace, ReleaseVersionScheme, StoredChanges,
};
use fabro_types::{Principal, RunId, SystemActorKind};
use tokio::task::JoinSet;

struct Fixture {
    _dir:     tempfile::TempDir,
    database: Database,
    projects: ProjectStore,
    releases: ReleaseStore,
    project:  Project,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let database = Database::connect(dir.path().join("fabro.sqlite3"))
        .await
        .unwrap();
    database.migrate().await.unwrap();
    let projects = ProjectStore::new(database.clone_pool());
    let project = projects
        .create(
            ProjectDraft {
                id:             None,
                name:           None,
                repository:     "acme/app".to_string(),
                default_branch: "main".to_string(),
                environment_id: "default".to_string(),
                settings:       None,
            },
            creator(),
            now(),
        )
        .await
        .unwrap();
    let releases = ReleaseStore::new(database.clone_pool());
    Fixture {
        _dir: dir,
        database,
        projects,
        releases,
        project,
    }
}

fn creator() -> Principal {
    Principal::System {
        system_kind: SystemActorKind::Engine,
    }
}

fn now() -> DateTime<Utc> {
    Utc.timestamp_millis_opt(1_766_000_000_000).unwrap()
}

fn planned(version: &str) -> NewRelease {
    NewRelease {
        track_id:    "production".parse().unwrap(),
        version:     version.to_string(),
        name:        None,
        target_date: None,
    }
}

fn replace(version: &str) -> ReleaseReplace {
    ReleaseReplace {
        version:     version.to_string(),
        name:        None,
        target_date: None,
        cancelled:   false,
    }
}

fn cut(tag: &str) -> ReleaseCut {
    ReleaseCut {
        run_id:   RunId::new(),
        tag_name: tag.to_string(),
        base_tag: Some("v1.3.0".to_string()),
        head_sha: "a".repeat(40),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_reads_create_one_default_track() {
    let fixture = fixture().await;
    let id = fixture.project.id.clone();
    let mut reads = JoinSet::new();
    for _ in 0..16 {
        let releases = fixture.releases.clone();
        let id = id.clone();
        reads.spawn(async move { releases.tracks(&id, now()).await.unwrap() });
    }
    let results = reads.join_all().await;
    assert_eq!(results.len(), 16);
    for tracks in results {
        assert_eq!(tracks.len(), 1);
        let track = &tracks[0];
        assert_eq!(track.id.as_str(), "production");
        assert!(track.is_default);
        assert_eq!(track.tag_prefix, "v");
        assert_eq!(track.suffix, None);
        assert_eq!(track.branch, None);
        assert_eq!(track.workflow, "release");
        assert_eq!(track.version_scheme, ReleaseVersionScheme::Semver);
    }
}

#[tokio::test]
async fn an_unknown_project_gets_no_track() {
    let fixture = fixture().await;
    let err = fixture
        .releases
        .tracks(&ProjectId::new("gone").unwrap(), now())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::ProjectNotFound { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_second_default_track_and_a_shared_suffix_are_refused_by_the_schema() {
    let fixture = fixture().await;
    fixture
        .releases
        .tracks(&fixture.project.id, now())
        .await
        .unwrap();
    for (is_default, suffix) in [(1, "beta"), (0, "")] {
        let result = sqlx::query(
            "INSERT INTO release_tracks (project_id, id, revision, name, is_default, tag_prefix,
                 suffix, version_scheme, workflow, created_at_ms, updated_at_ms)
             VALUES (?, 'other', ?, 'Other', ?, 'v', ?, 'semver', 'release', 1, 1)",
        )
        .bind(fixture.project.id.as_str())
        .bind("0".repeat(64))
        .bind(is_default)
        .bind(suffix)
        .execute(&fixture.database.clone_pool())
        .await;
        assert!(result.is_err(), "{is_default} {suffix:?}");
    }
}

#[tokio::test]
async fn replacing_a_track_needs_its_current_revision() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let track = fixture
        .releases
        .tracks(project, now())
        .await
        .unwrap()
        .remove(0);
    let change = ReleaseTrackReplace {
        name:           "Stable".to_string(),
        tag_prefix:     "app-v".to_string(),
        version_scheme: ReleaseVersionScheme::Calver,
        branch:         None,
        workflow:       "ship".to_string(),
    };
    let replaced = fixture
        .releases
        .replace_track(project, &track.id, &track.revision, change.clone(), now())
        .await
        .unwrap();
    assert_ne!(replaced.revision, track.revision);
    assert_eq!(
        fixture.releases.tracks(project, now()).await.unwrap(),
        vec![replaced]
    );

    let err = fixture
        .releases
        .replace_track(project, &track.id, &track.revision, change, now())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::StaleTrackRevision { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_release_is_recorded_edited_cut_and_deleted_by_revision() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let created = store
        .create(
            project,
            NewRelease {
                name: Some("  Faster checkout ".to_string()),
                target_date: "2027-01-15".parse().ok(),
                ..planned("1.4.0")
            },
            creator(),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(created.name.as_deref(), Some("Faster checkout"));
    assert_eq!(
        store.get(project, &created.id).await.unwrap().unwrap(),
        created
    );

    let later = now() + chrono::Duration::seconds(5);
    let edited = store
        .replace(
            project,
            &created.id,
            &created.revision,
            replace("1.5.0"),
            later,
        )
        .await
        .unwrap();
    assert_ne!(edited.revision, created.revision);
    assert_eq!(edited.version, "1.5.0");
    assert_eq!(edited.name, None);
    let stale = store
        .replace(
            project,
            &created.id,
            &created.revision,
            replace("1.6.0"),
            later,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(stale, ReleaseStoreError::StaleRevision { .. }),
        "{stale:?}"
    );

    let first = store
        .record_cut(project, &created.id, &edited.revision, cut("v1.5.0"), later)
        .await
        .unwrap();
    assert_ne!(
        first.revision, edited.revision,
        "a cut changes the revision"
    );
    let again = store
        .record_cut(project, &created.id, &first.revision, cut("v1.5.0"), later)
        .await
        .unwrap();
    assert_ne!(
        again.cut.as_ref().unwrap().run_id,
        first.cut.as_ref().unwrap().run_id
    );
    assert_eq!(store.list(project).await.unwrap(), vec![again.clone()]);
    let again = store
        .replace(
            project,
            &created.id,
            &again.revision,
            replace("1.6.0"),
            later,
        )
        .await
        .unwrap();
    assert_eq!(again.cut, None, "the cut was of another version");

    let stale = store
        .delete(project, &created.id, &first.revision)
        .await
        .unwrap_err();
    assert!(
        matches!(stale, ReleaseStoreError::StaleRevision { .. }),
        "{stale:?}"
    );
    store
        .delete(project, &created.id, &again.revision)
        .await
        .unwrap();
    let missing = store
        .delete(project, &created.id, &again.revision)
        .await
        .unwrap_err();
    assert!(
        matches!(missing, ReleaseStoreError::NotFound { .. }),
        "{missing:?}"
    );
}

#[tokio::test]
async fn cancelling_keeps_the_first_time_and_restoring_clears_it() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let mut release = store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    for minutes in [1, 2] {
        release = store
            .replace(
                project,
                &release.id,
                &release.revision,
                ReleaseReplace {
                    cancelled: true,
                    ..replace("1.4.0")
                },
                now() + chrono::Duration::minutes(minutes),
            )
            .await
            .unwrap();
        assert_eq!(
            release.cancelled_at,
            Some(now() + chrono::Duration::minutes(1))
        );
    }
    let restored = store
        .replace(
            project,
            &release.id,
            &release.revision,
            replace("1.4.0"),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(restored.cancelled_at, None);
}

#[tokio::test]
async fn a_version_must_fit_its_track_and_be_new_to_it() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    let other = store
        .create(project, planned("1.5.0"), creator(), now())
        .await
        .unwrap();

    let taken = store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap_err();
    assert!(
        matches!(taken, ReleaseStoreError::VersionTaken { .. }),
        "{taken:?}"
    );
    let taken = store
        .replace(project, &other.id, &other.revision, replace("1.4.0"), now())
        .await
        .unwrap_err();
    assert!(
        matches!(taken, ReleaseStoreError::VersionTaken { .. }),
        "{taken:?}"
    );
    let invalid = store
        .create(project, planned("1.4.0-beta.1"), creator(), now())
        .await
        .unwrap_err();
    assert!(
        matches!(invalid, ReleaseStoreError::Validation { .. }),
        "{invalid:?}"
    );
    let no_track = store
        .create(
            project,
            NewRelease {
                track_id: "beta".parse().unwrap(),
                ..planned("1.6.0")
            },
            creator(),
            now(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(no_track, ReleaseStoreError::TrackNotFound { .. }),
        "{no_track:?}"
    );
}

#[tokio::test]
async fn deleting_a_project_deletes_everything_about_its_releases() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    let stored = StoredChanges {
        head_sha:  "b".repeat(40),
        base_sha:  None,
        changes:   vec![RecordedChange {
            commit:       "b".repeat(40),
            title:        "First".to_string(),
            author:       ReleaseChangeAuthor {
                name:  "Ada".to_string(),
                login: None,
            },
            committed_at: Some(now()),
            pull_request: Some(7),
        }],
        truncated: false,
    };
    store
        .put_changes(project, "v1.3.0", &stored, now())
        .await
        .unwrap();
    assert_eq!(
        store.changes(project, "v1.3.0").await.unwrap(),
        Some(stored)
    );
    assert_eq!(
        store.change_counts(project).await.unwrap().get("v1.3.0"),
        Some(&1)
    );

    fixture
        .projects
        .delete(project, &fixture.project.revision)
        .await
        .unwrap();

    let pool = fixture.database.clone_pool();
    for (table, count) in [
        (
            "release_tracks",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM release_tracks"),
        ),
        (
            "releases",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM releases"),
        ),
        (
            "release_changes",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM release_changes"),
        ),
    ] {
        assert_eq!(count.fetch_one(&pool).await.unwrap(), 0, "{table}");
    }
}

#[test]
fn a_revision_is_not_any_text() {
    assert!("stale".parse::<ReleaseRevision>().is_err());
}
