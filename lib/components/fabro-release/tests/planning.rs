#![expect(
    clippy::unwrap_used,
    reason = "SQLite planning-provider integration tests use panic-on-failure fixture setup"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use fabro_db::Database;
use fabro_project::{ProjectDraft, ProjectId, ProjectStore};
use fabro_release::test_support::{FailingPlanningProvider, ReadOnlyPlanningProvider};
use fabro_release::{
    FabroPlanningProvider, NewRelease, PlannedItem, PlannedItemChange, PlannedItemDraft,
    PlannedItemKey, PlannedItemProgress, PlannedItemQuery, PlanningError, PlanningProvider,
    ReleaseId, ReleaseStore,
};
use fabro_types::{Principal, SystemActorKind};

struct Fixture {
    _dir:     tempfile::TempDir,
    database: Database,
    releases: ReleaseStore,
    project:  ProjectId,
}

fn now() -> DateTime<Utc> {
    Utc.timestamp_millis_opt(1_766_000_000_000).unwrap()
}

fn engine() -> Principal {
    Principal::System {
        system_kind: SystemActorKind::Engine,
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .unwrap();
        database.migrate().await.unwrap();
        let project = add_project(&database, "acme/app").await;
        let releases = ReleaseStore::new(database.clone_pool());
        releases.tracks(&project, now()).await.unwrap();
        Self {
            _dir: dir,
            database,
            releases,
            project,
        }
    }

    fn provider(&self) -> FabroPlanningProvider {
        self.provider_of(&self.project)
    }

    fn provider_of(&self, project: &ProjectId) -> FabroPlanningProvider {
        FabroPlanningProvider::new(
            self.database.clone_pool(),
            project.clone(),
            "acme/app".to_string(),
        )
    }

    async fn release(&self, version: &str) -> ReleaseId {
        self.releases
            .create(
                &self.project,
                NewRelease {
                    track_id:    "production".parse().unwrap(),
                    version:     version.to_string(),
                    name:        None,
                    target_date: None,
                },
                engine(),
                now(),
            )
            .await
            .unwrap()
            .id
    }
}

async fn add_project(database: &Database, repository: &str) -> ProjectId {
    ProjectStore::new(database.clone_pool())
        .create(
            ProjectDraft {
                id:             None,
                name:           None,
                repository:     repository.to_string(),
                default_branch: "main".to_string(),
                environment_id: "default".to_string(),
                settings:       None,
            },
            engine(),
            now(),
        )
        .await
        .unwrap()
        .id
}

fn draft(title: &str, release: Option<&ReleaseId>) -> PlannedItemDraft {
    PlannedItemDraft {
        title: title.to_string(),
        release: release.cloned(),
        ..PlannedItemDraft::default()
    }
}

fn places(items: &[PlannedItem]) -> Vec<(&str, u32)> {
    items
        .iter()
        .map(|item| (item.title.as_str(), item.position))
        .collect()
}

/// What every provider that supports everything must do.
#[tokio::test]
async fn the_fabro_provider_keeps_the_contract() {
    let fixture = Fixture::new().await;
    let provider = fixture.provider();
    let capabilities = provider.capabilities();
    assert!(
        capabilities.create
            && capabilities.edit
            && capabilities.assign
            && capabilities.reorder
            && capabilities.delete
    );
    let release = fixture.release("1.4.0").await;
    let other = fixture.release("1.5.0").await;

    let first = provider
        .create_item(PlannedItemDraft {
            title:        "  Saved carts ".to_string(),
            slug:         Some("saved-carts".to_string()),
            issue_number: Some(341),
            release:      Some(release.clone()),
            position:     None,
        })
        .await
        .unwrap();
    assert_eq!(first.title, "Saved carts");
    assert_eq!(
        first.url.as_deref(),
        Some("https://github.com/acme/app/issues/341")
    );
    assert_eq!(first.release.as_ref(), Some(&release));
    assert_eq!(
        provider.get_item(&first.key).await.unwrap().as_ref(),
        Some(&first)
    );

    let second = provider
        .create_item(draft("Tax", Some(&release)))
        .await
        .unwrap();
    provider
        .create_item(PlannedItemDraft {
            position: Some(0),
            ..draft("Refunds", Some(&release))
        })
        .await
        .unwrap();
    let loose = provider.create_item(draft("Search", None)).await.unwrap();
    let in_release = PlannedItemQuery::Releases(vec![release.clone()]);
    assert_eq!(places(&provider.list_items(&in_release).await.unwrap()), [
        ("Refunds", 0),
        ("Saved carts", 1),
        ("Tax", 2)
    ]);
    assert_eq!(
        places(
            &provider
                .list_items(&PlannedItemQuery::Unscheduled)
                .await
                .unwrap()
        ),
        [("Search", 0)]
    );
    assert_eq!(
        provider
            .list_items(&PlannedItemQuery::All)
            .await
            .unwrap()
            .len(),
        4
    );
    assert!(
        provider
            .list_items(&PlannedItemQuery::Releases(Vec::new()))
            .await
            .unwrap()
            .is_empty()
    );

    // Reorder within the release.
    provider
        .update_item(&second.key, PlannedItemChange {
            position: Some(0),
            ..PlannedItemChange::default()
        })
        .await
        .unwrap();
    assert_eq!(places(&provider.list_items(&in_release).await.unwrap()), [
        ("Tax", 0),
        ("Refunds", 1),
        ("Saved carts", 2)
    ]);

    // Move to another release, and take out of any. Nothing else changes.
    let moved = provider
        .update_item(&first.key, PlannedItemChange {
            release: Some(Some(other.clone())),
            ..PlannedItemChange::default()
        })
        .await
        .unwrap();
    assert_eq!(moved.release.as_ref(), Some(&other));
    assert_eq!(moved.position, 0);
    assert_eq!(moved.slug.as_deref(), Some("saved-carts"));
    let out = provider
        .update_item(&first.key, PlannedItemChange {
            release: Some(None),
            slug: Some(None),
            issue_number: Some(None),
            ..PlannedItemChange::default()
        })
        .await
        .unwrap();
    assert_eq!((out.release, out.position), (None, 1));
    assert_eq!((out.slug, out.url), (None, None));

    provider.delete_item(&loose.key).await.unwrap();
    assert_eq!(provider.get_item(&loose.key).await.unwrap(), None);
    provider
        .report_progress(&first.key, &PlannedItemProgress::Merged)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_fabro_provider_refuses_what_does_not_fit() {
    let fixture = Fixture::new().await;
    let provider = fixture.provider();
    let item = provider
        .create_item(PlannedItemDraft {
            slug: Some("saved-carts".to_string()),
            ..draft("Saved carts", None)
        })
        .await
        .unwrap();

    for (title, slug, issue_number) in [
        ("  ", None, None),
        ("Two\nlines", None, None),
        ("Tax", Some("Saved Carts"), None),
        ("Tax", Some("-tax"), None),
        ("Tax", None, Some(0)),
    ] {
        let err = provider
            .create_item(PlannedItemDraft {
                slug: slug.map(ToString::to_string),
                issue_number,
                ..draft(title, None)
            })
            .await
            .unwrap_err();
        assert!(matches!(err, PlanningError::Invalid { .. }), "{err:?}");
    }
    let taken = provider
        .create_item(PlannedItemDraft {
            slug: Some("saved-carts".to_string()),
            ..draft("Again", None)
        })
        .await
        .unwrap_err();
    assert!(
        matches!(taken, PlanningError::SlugTaken { .. }),
        "{taken:?}"
    );

    // A release of nobody, and one of another project.
    let elsewhere = add_project(&fixture.database, "acme/other").await;
    let ours = fixture.release("1.4.0").await;
    for (provider, release) in [
        (fixture.provider(), ReleaseId::generate()),
        (fixture.provider_of(&elsewhere), ours),
    ] {
        let err = provider
            .create_item(draft("Tax", Some(&release)))
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlanningError::ReleaseNotFound { .. }),
            "{err:?}"
        );
    }

    // Another project does not see the item, and may use its slug.
    let other = fixture.provider_of(&elsewhere);
    assert_eq!(other.get_item(&item.key).await.unwrap(), None);
    let missing = other.delete_item(&item.key).await.unwrap_err();
    assert!(
        matches!(missing, PlanningError::NotFound { .. }),
        "{missing:?}"
    );
    other
        .create_item(PlannedItemDraft {
            slug: Some("saved-carts".to_string()),
            ..draft("Saved carts", None)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_deleted_release_leaves_its_items_unscheduled() {
    let fixture = Fixture::new().await;
    let provider = fixture.provider();
    let release = fixture.release("1.4.0").await;
    let item = provider
        .create_item(draft("Tax", Some(&release)))
        .await
        .unwrap();
    let record = fixture
        .releases
        .get(&fixture.project, &release)
        .await
        .unwrap()
        .unwrap();
    fixture
        .releases
        .delete(&fixture.project, &release, &record.revision)
        .await
        .unwrap();
    assert_eq!(
        provider.get_item(&item.key).await.unwrap().unwrap().release,
        None
    );
}

#[tokio::test]
async fn a_provider_without_a_capability_says_so() {
    let key: PlannedItemKey = "PROJ-12".parse().unwrap();
    let read_only = ReadOnlyPlanningProvider {
        items: vec![PlannedItem {
            key:      key.clone(),
            title:    "Saved carts".to_string(),
            slug:     None,
            url:      None,
            release:  None,
            position: 0,
        }],
    };
    assert_eq!(
        read_only
            .list_items(&PlannedItemQuery::Unscheduled)
            .await
            .unwrap()
            .len(),
        1
    );
    let err = read_only
        .update_item(&key, PlannedItemChange {
            release: Some(None),
            ..PlannedItemChange::default()
        })
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "the planning provider does not support this (assign)"
    );

    let down = FailingPlanningProvider;
    let err = down.list_items(&PlannedItemQuery::All).await.unwrap_err();
    assert!(matches!(err, PlanningError::Unavailable { .. }), "{err:?}");
}

#[test]
fn a_change_tells_a_null_field_from_one_that_is_left_out() {
    let change: PlannedItemChange = serde_json::from_str(r#"{"release_id":null}"#).unwrap();
    assert_eq!(change.release, Some(None));
    assert_eq!(change.slug, None);
    assert_eq!(
        serde_json::to_string(&change).unwrap(),
        r#"{"release_id":null}"#
    );
    assert!("".parse::<PlannedItemKey>().is_err());
    assert!("a\nb".parse::<PlannedItemKey>().is_err());
}
