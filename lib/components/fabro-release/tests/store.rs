#![expect(
    clippy::unwrap_used,
    reason = "SQLite release-store integration tests use panic-on-failure fixture setup"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use fabro_db::Database;
use fabro_project::{Project, ProjectDraft, ProjectId, ProjectStore};
use fabro_release::{
    CutRefusal, NewRelease, PlannedItemKey, RecordedChange, ReleaseChangeAuthor, ReleaseCut,
    ReleaseReplace, ReleaseRevision, ReleaseStore, ReleaseStoreError, ReleaseTrackDraft,
    ReleaseTrackReplace, ReleaseVersionScheme, RunLink, StoredCarryOver, StoredChanges,
    StoredRollback, StoredRunLink, TrackCut,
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
        run_id:        RunId::new(),
        tag_name:      tag.to_string(),
        base_tag:      Some("v1.3.0".to_string()),
        head_sha:      "a".repeat(40),
        promoted_from: None,
        branch:        None,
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
        name: "Stable".to_string(),
        tag_prefix: "app-v".to_string(),
        version_scheme: ReleaseVersionScheme::Calver,
        branch: None,
        workflow: "ship".to_string(),
        ..ReleaseTrackReplace::default()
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

    store
        .record_rollback(project, &rollback("v1.4.0", now()))
        .await
        .unwrap();
    store
        .notification_starts(project, &["release.published"], now())
        .await
        .unwrap();
    store
        .claim_notification(project, "release.published", "v1.4.0", now())
        .await
        .unwrap();

    fixture
        .projects
        .delete(project, &fixture.project.revision)
        .await
        .unwrap();

    let pool = fixture.database.clone_pool();
    for (table, count) in [
        (
            "release_rollbacks",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM release_rollbacks"),
        ),
        (
            "release_notifications",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM release_notifications"),
        ),
        (
            "release_notification_starts",
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM release_notification_starts"),
        ),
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

fn beta() -> ReleaseTrackDraft {
    ReleaseTrackDraft {
        name: "Beta".to_string(),
        suffix: Some("beta".to_string()),
        ..ReleaseTrackDraft::default()
    }
}

#[tokio::test]
async fn a_track_is_added_made_the_default_and_deleted() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    let production = store.tracks(project, now()).await.unwrap().remove(0);
    let created = store
        .create_track(
            project,
            ReleaseTrackDraft {
                cadence: Some("0 9 * * 4".to_string()),
                cut: TrackCut::Ask,
                promotes_from: Some(production.id.clone()),
                ..beta()
            },
            now(),
        )
        .await
        .unwrap();
    assert_eq!(store.tracks(project, now()).await.unwrap(), vec![
        production.clone(),
        created.clone()
    ]);

    for (draft, message) in [
        (beta(), "suffix (beta)"),
        (
            ReleaseTrackDraft {
                id: Some("other".to_string()),
                suffix: None,
                ..beta()
            },
            "suffix (none)",
        ),
        (
            ReleaseTrackDraft {
                id: Some("beta".to_string()),
                suffix: Some("rc".to_string()),
                ..beta()
            },
            "already has a release track beta",
        ),
    ] {
        let err = store.create_track(project, draft, now()).await.unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
    }
    let err = store
        .create_track(
            project,
            ReleaseTrackDraft {
                suffix: Some("rc".to_string()),
                promotes_from: Some("gone".parse().unwrap()),
                ..beta()
            },
            now(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::Validation { .. }),
        "{err:?}"
    );

    // The default one stays, and so does one that another needs.
    let err = store
        .delete_track(project, &production.id, &production.revision)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::TrackIsDefault { .. }),
        "{err:?}"
    );
    let promoted = store
        .replace_track(
            project,
            &created.id,
            &created.revision,
            ReleaseTrackReplace {
                name: "Beta".to_string(),
                tag_prefix: "v".to_string(),
                workflow: "release".to_string(),
                is_default: Some(true),
                ..ReleaseTrackReplace::default()
            },
            now(),
        )
        .await
        .unwrap();
    assert!(promoted.is_default);
    assert_eq!(promoted.cadence.as_deref(), Some("0 9 * * 4"));
    let tracks = store.tracks(project, now()).await.unwrap();
    assert_eq!(tracks[0].id, promoted.id);
    assert!(!tracks[1].is_default);
    assert_ne!(
        tracks[1].revision, production.revision,
        "an edit made while it was the default is stale"
    );
    let err = store
        .delete_track(project, &tracks[1].id, &tracks[1].revision)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::TrackInUse { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_track_with_a_planned_release_is_not_deleted() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let track = store.create_track(project, beta(), now()).await.unwrap();
    let release = store
        .create(
            project,
            NewRelease {
                track_id: track.id.clone(),
                ..planned("1.4.0-beta.1")
            },
            creator(),
            now(),
        )
        .await
        .unwrap();
    let err = store
        .delete_track(project, &track.id, &track.revision)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ReleaseStoreError::TrackInUse { .. }),
        "{err:?}"
    );
    store.settle(&release.id, now()).await.unwrap();
    store
        .delete_track(project, &track.id, &track.revision)
        .await
        .unwrap();
    assert_eq!(store.list(project).await.unwrap(), vec![]);
}

#[tokio::test]
async fn a_dated_release_is_due_until_it_is_cut_and_keeps_why_it_was_not() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let date = |text: &str| text.parse().unwrap();
    let release = store
        .create(
            project,
            NewRelease {
                target_date: Some(date("2027-01-14")),
                ..planned("1.4.0")
            },
            creator(),
            now(),
        )
        .await
        .unwrap();
    store
        .create(project, planned("1.5.0"), creator(), now())
        .await
        .unwrap();
    assert_eq!(store.dated_until(date("2027-01-13")).await.unwrap(), vec![]);
    assert_eq!(store.dated_until(date("2027-01-14")).await.unwrap(), vec![
        release.clone()
    ]);

    let refusal = CutRefusal {
        code:   "tag_exists".to_string(),
        detail: "The tag exists.".to_string(),
        at:     now(),
    };
    store.record_refusal(&release.id, &refusal).await.unwrap();
    let refused = store.get(project, &release.id).await.unwrap().unwrap();
    assert_eq!(refused.refusal.as_ref(), Some(&refusal));
    assert_eq!(refused.revision, release.revision);

    // A new name leaves the reason; a new date is a new try.
    let edit = |name: Option<&str>, day: &str| ReleaseReplace {
        name: name.map(ToString::to_string),
        target_date: Some(date(day)),
        ..replace("1.4.0")
    };
    let named = store
        .replace(
            project,
            &release.id,
            &refused.revision,
            edit(Some("Carts"), "2027-01-14"),
            now(),
        )
        .await
        .unwrap();
    assert!(named.refusal.is_some());
    let moved = store
        .replace(
            project,
            &release.id,
            &named.revision,
            edit(None, "2027-01-15"),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(moved.refusal, None);

    store.record_refusal(&release.id, &refusal).await.unwrap();
    let done = store
        .record_cut(project, &release.id, &moved.revision, cut("v1.4.0"), now())
        .await
        .unwrap();
    assert_eq!(done.refusal, None);
    assert_eq!(store.dated_until(date("2027-02-01")).await.unwrap(), vec![]);
    assert_eq!(store.unsettled_cuts().await.unwrap(), vec![done]);
    store.settle(&release.id, now()).await.unwrap();
    assert_eq!(store.unsettled_cuts().await.unwrap(), vec![]);
}

#[tokio::test]
async fn runs_and_carry_overs_are_kept_by_provider_and_key() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let release = store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    let next = store
        .create(project, planned("1.5.0"), creator(), now())
        .await
        .unwrap();
    let key: PlannedItemKey = "PROJ-12".parse().unwrap();
    let run_id = RunId::new();
    for (link, stored) in [
        (RunLink::Started, RunLink::Started),
        (RunLink::Attached, RunLink::Started),
        (RunLink::Detached, RunLink::Detached),
        (RunLink::Attached, RunLink::Attached),
    ] {
        store
            .link_run(project, "linear", &key, &run_id, link, now())
            .await
            .unwrap();
        let links = store.run_links(project, "linear").await.unwrap();
        assert_eq!(links[&key], [StoredRunLink {
            run_id,
            link: stored
        }]);
    }
    assert!(store.run_links(project, "fabro").await.unwrap().is_empty());

    let chosen = StoredCarryOver {
        key:      key.clone(),
        to:       Some(next.id.clone()),
        chosen:   true,
        moved_at: None,
    };
    store
        .put_carry_over(&release.id, "linear", &chosen)
        .await
        .unwrap();
    assert_eq!(
        store.carry_overs(&release.id, "linear").await.unwrap(),
        vec![chosen.clone()]
    );
    store
        .clear_carry_over(&release.id, "linear", &key)
        .await
        .unwrap();
    assert_eq!(
        store.carry_overs(&release.id, "linear").await.unwrap(),
        vec![]
    );
    let moved = StoredCarryOver {
        chosen: false,
        moved_at: Some(now()),
        ..chosen
    };
    store
        .put_carry_over(&release.id, "linear", &moved)
        .await
        .unwrap();
    store
        .clear_carry_over(&release.id, "linear", &key)
        .await
        .unwrap();
    assert_eq!(
        store.carry_overs(&release.id, "linear").await.unwrap(),
        vec![moved],
        "what was done cannot be taken back"
    );
    store.forget_item(project, "linear", &key).await.unwrap();
    assert!(store.run_links(project, "linear").await.unwrap().is_empty());
    assert_eq!(
        store.carry_overs(&release.id, "linear").await.unwrap(),
        vec![]
    );
}

fn rollback(from: &str, at: DateTime<Utc>) -> StoredRollback {
    StoredRollback {
        run_id:        RunId::new(),
        track_id:      "production".parse().unwrap(),
        from_tag:      from.to_string(),
        from_sha:      "b".repeat(40),
        to_tag:        "v1.3.0".to_string(),
        to_sha:        "a".repeat(40),
        deploy_target: Some("production".to_string()),
        started_by:    creator(),
        created_at:    at,
    }
}

#[tokio::test]
async fn rollbacks_are_listed_newest_first() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    let first = rollback("v1.4.0", now());
    let second = rollback("v1.5.0", now() + chrono::TimeDelta::minutes(1));
    for rollback in [&first, &second] {
        store.record_rollback(project, rollback).await.unwrap();
    }
    assert_eq!(store.rollbacks(project).await.unwrap(), vec![second, first]);
}

#[tokio::test]
async fn a_deploy_target_and_where_a_release_was_promoted_from_are_kept() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let draft = ReleaseTrackDraft {
        deploy_target: Some(" staging ".to_string()),
        ..beta()
    };
    store.create_track(project, draft, now()).await.unwrap();
    let tracks = store.tracks(project, now()).await.unwrap();
    let added = tracks.iter().find(|track| !track.is_default).unwrap();
    assert_eq!(added.deploy_target.as_deref(), Some("staging"));

    let record = store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    let promoted = ReleaseCut {
        promoted_from: Some("v1.4.0-beta.2".to_string()),
        ..cut("v1.4.0")
    };
    let record = store
        .record_cut(
            project,
            &record.id,
            &record.revision,
            promoted.clone(),
            now(),
        )
        .await
        .unwrap();
    let stored = store.get(project, &record.id).await.unwrap().unwrap();
    assert_eq!(stored.cut, Some(promoted));
    // Another version is another plan.
    let changed = store
        .replace(
            project,
            &record.id,
            &record.revision,
            replace("1.4.1"),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(changed.cut, None);
}

#[tokio::test]
async fn a_notification_is_claimed_once_and_can_be_taken_back() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    let event = "release.published";
    let claim = || store.claim_notification(project, event, "v1.4.0", now());
    assert!(claim().await.unwrap());
    assert!(!claim().await.unwrap());
    store
        .release_notification(project, event, "v1.4.0")
        .await
        .unwrap();
    assert!(claim().await.unwrap());

    let later = now() + chrono::TimeDelta::hours(1);
    let starts = |events: &'static [&'static str], at| async move {
        store
            .notification_starts(project, events, at)
            .await
            .unwrap()
    };
    assert_eq!(starts(&["release.published"], now()).await[event], now());
    let both = starts(&["release.published", "release.failed"], later).await;
    assert_eq!((both[event], both["release.failed"]), (now(), later));
    // Turned off and on again, it starts anew.
    assert!(starts(&[], later).await.is_empty());
    assert_eq!(starts(&["release.published"], later).await[event], later);
}

#[tokio::test]
async fn a_release_cut_from_an_integration_branch_is_followed_until_it_lands() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    store.tracks(project, now()).await.unwrap();
    let main = store
        .create(project, planned("1.3.0"), creator(), now())
        .await
        .unwrap();
    store
        .record_cut(project, &main.id, &main.revision, cut("v1.3.0"), now())
        .await
        .unwrap();
    let next = store
        .create(project, planned("1.4.0"), creator(), now())
        .await
        .unwrap();
    let on_next = ReleaseCut {
        branch: Some("next".to_string()),
        ..cut("v1.4.0")
    };
    let next = store
        .record_cut(project, &next.id, &next.revision, on_next.clone(), now())
        .await
        .unwrap();
    // Recording the landing is nothing a person edits.
    let revision = next.revision.clone();

    let unlanded = store.unlanded().await.unwrap();
    assert_eq!(
        unlanded.iter().map(|record| &record.id).collect::<Vec<_>>(),
        [&next.id]
    );
    assert_eq!(unlanded[0].cut, Some(on_next));
    assert_eq!(unlanded[0].landing, None);

    let landing = fabro_release::LandingPullRequest {
        number: 12,
        url:    "https://github.com/acme/app/pull/12".to_string(),
    };
    store.record_landing(&next.id, &landing).await.unwrap();
    let stored = store.get(project, &next.id).await.unwrap().unwrap();
    assert_eq!(stored.landing, Some(landing));
    assert_eq!(stored.revision, revision);

    let landed = fabro_release::Landed {
        at:     now(),
        method: fabro_release::LevelMethod::FastForward,
    };
    store.record_landed(&next.id, landed).await.unwrap();
    assert!(store.unlanded().await.unwrap().is_empty());
    let stored = store.get(project, &next.id).await.unwrap().unwrap();
    assert_eq!(stored.landed, Some(landed));
    assert_eq!(stored.revision, revision);
}

#[tokio::test]
async fn a_track_keeps_its_branch_unless_the_replace_names_one() {
    let fixture = fixture().await;
    let project = &fixture.project.id;
    let store = &fixture.releases;
    let track = store.tracks(project, now()).await.unwrap().remove(0);
    let replace = |branch| ReleaseTrackReplace {
        name: track.name.clone(),
        tag_prefix: track.tag_prefix.clone(),
        version_scheme: track.version_scheme,
        branch,
        workflow: track.workflow.clone(),
        ..ReleaseTrackReplace::default()
    };
    let on_next = store
        .replace_track(
            project,
            &track.id,
            &track.revision,
            replace(Some(Some(" next ".to_string()))),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(on_next.branch.as_deref(), Some("next"));
    let kept = store
        .replace_track(project, &track.id, &on_next.revision, replace(None), now())
        .await
        .unwrap();
    assert_eq!(kept.branch.as_deref(), Some("next"));
    let cleared = store
        .replace_track(
            project,
            &track.id,
            &kept.revision,
            replace(Some(None)),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(cleared.branch, None);
}
