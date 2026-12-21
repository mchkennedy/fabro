//! The default provider: planned items in Fabro's own database. Nothing else
//! reads `release_items`.

use async_trait::async_trait;
use chrono::{SubsecRound as _, Utc};
use fabro_db::DbPool;
use fabro_project::ProjectId;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, Transaction};
use ulid::Ulid;

use super::{
    PlannedItem, PlannedItemChange, PlannedItemDraft, PlannedItemKey, PlannedItemProgress,
    PlannedItemQuery, PlanningCapabilities, PlanningError, PlanningProvider,
};
use crate::{ReleaseId, ReleaseStoreError};

const MAX_TITLE_CHARS: usize = 200;
const MAX_SLUG_CHARS: usize = 100;

const SELECT_ITEMS_SQL: &str = "SELECT key, release_id, position, title, slug, issue_number \
                                FROM release_items WHERE project_id = ";
/// `None` sorts first, so the unscheduled items lead.
const ORDER_ITEMS_SQL: &str = " ORDER BY release_id, position, key";

/// The planned items of one project, in SQLite.
#[derive(Clone)]
pub struct FabroPlanningProvider {
    pool:       DbPool,
    project:    ProjectId,
    /// GitHub `owner/name`, where the items' issues are.
    repository: String,
}

impl FabroPlanningProvider {
    #[must_use]
    pub fn new(pool: DbPool, project: ProjectId, repository: String) -> Self {
        Self {
            pool,
            project,
            repository,
        }
    }

    fn item(&self, row: &SqliteRow) -> Result<PlannedItem, PlanningError> {
        const RESOURCE: &str = "planned item";
        let key: PlannedItemKey = row.try_get::<String, _>("key")?.parse()?;
        let unreadable = |field| ReleaseStoreError::StoredField {
            resource: RESOURCE,
            id: key.to_string(),
            field,
        };
        let release = row
            .try_get::<Option<String>, _>("release_id")?
            .map(|id| id.parse().map_err(|_| unreadable("release_id")))
            .transpose()?;
        Ok(PlannedItem {
            title: row.try_get("title")?,
            slug: row.try_get("slug")?,
            url: row
                .try_get::<Option<i64>, _>("issue_number")?
                .map(|number| format!("https://github.com/{}/issues/{number}", self.repository)),
            release,
            position: u32::try_from(row.try_get::<i64, _>("position")?)
                .map_err(|_| unreadable("position"))?,
            key,
        })
    }

    async fn find(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        key: &PlannedItemKey,
    ) -> Result<PlannedItem, PlanningError> {
        let mut query = QueryBuilder::<Sqlite>::new(SELECT_ITEMS_SQL);
        query
            .push_bind(self.project.as_str())
            .push(" AND key = ")
            .push_bind(key.as_str());
        match query.build().fetch_optional(&mut **transaction).await? {
            Some(row) => self.item(&row),
            None => Err(PlanningError::NotFound { key: key.clone() }),
        }
    }

    /// The keys of the items in `release`, in order.
    async fn keys_in(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        release: Option<&ReleaseId>,
    ) -> Result<Vec<String>, PlanningError> {
        Ok(sqlx::query_scalar(
            "SELECT key FROM release_items WHERE project_id = ? AND release_id IS ? \
             ORDER BY position, key",
        )
        .bind(self.project.as_str())
        .bind(release.map(ReleaseId::as_str))
        .fetch_all(&mut **transaction)
        .await?)
    }

    /// Put `key` at `position` of its release, or at its end, and number the
    /// release's items from 0.
    async fn place(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        release: Option<&ReleaseId>,
        key: &PlannedItemKey,
        position: Option<u32>,
    ) -> Result<(), PlanningError> {
        let mut keys = self.keys_in(transaction, release).await?;
        keys.retain(|other| other != key.as_str());
        let at = position
            .and_then(|position| usize::try_from(position).ok())
            .map_or(keys.len(), |position| position.min(keys.len()));
        keys.insert(at, key.to_string());
        for (position, key) in keys.iter().enumerate() {
            sqlx::query("UPDATE release_items SET position = ? WHERE key = ?")
                .bind(i64::try_from(position).unwrap_or(i64::MAX))
                .bind(key)
                .execute(&mut **transaction)
                .await?;
        }
        Ok(())
    }

    /// Refuse a release of another project, or one that is gone.
    async fn require_release(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        release: Option<&ReleaseId>,
    ) -> Result<(), PlanningError> {
        let Some(id) = release else {
            return Ok(());
        };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM releases WHERE id = ? AND project_id = ?)",
        )
        .bind(id.as_str())
        .bind(self.project.as_str())
        .fetch_one(&mut **transaction)
        .await?;
        if exists {
            Ok(())
        } else {
            Err(PlanningError::ReleaseNotFound { id: id.clone() })
        }
    }
}

#[async_trait]
impl PlanningProvider for FabroPlanningProvider {
    fn capabilities(&self) -> PlanningCapabilities {
        PlanningCapabilities {
            create:  true,
            edit:    true,
            assign:  true,
            reorder: true,
            delete:  true,
        }
    }

    async fn list_items(
        &self,
        query: &PlannedItemQuery,
    ) -> Result<Vec<PlannedItem>, PlanningError> {
        let mut sql = QueryBuilder::<Sqlite>::new(SELECT_ITEMS_SQL);
        sql.push_bind(self.project.as_str());
        match query {
            PlannedItemQuery::All => {}
            PlannedItemQuery::Unscheduled => {
                sql.push(" AND release_id IS NULL");
            }
            PlannedItemQuery::Releases(releases) => {
                if releases.is_empty() {
                    return Ok(Vec::new());
                }
                sql.push(" AND release_id IN (");
                let mut ids = sql.separated(", ");
                for release in releases {
                    ids.push_bind(release.as_str());
                }
                ids.push_unseparated(")");
            }
        }
        sql.push(ORDER_ITEMS_SQL);
        let rows = sql.build().fetch_all(&self.pool).await?;
        rows.iter().map(|row| self.item(row)).collect()
    }

    async fn get_item(&self, key: &PlannedItemKey) -> Result<Option<PlannedItem>, PlanningError> {
        let mut transaction = self.pool.begin().await?;
        match self.find(&mut transaction, key).await {
            Ok(item) => Ok(Some(item)),
            Err(PlanningError::NotFound { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn create_item(&self, draft: PlannedItemDraft) -> Result<PlannedItem, PlanningError> {
        let title = valid_title(&draft.title)?;
        let slug = valid_slug(draft.slug)?;
        let issue_number = valid_issue(draft.issue_number)?;
        let key: PlannedItemKey = Ulid::new().to_string().to_ascii_lowercase().parse()?;
        let now = Utc::now().trunc_subsecs(3).timestamp_millis();
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        self.require_release(&mut transaction, draft.release.as_ref())
            .await?;
        sqlx::query(
            r"
            INSERT INTO release_items (
                key, project_id, release_id, position, title, slug,
                issue_number, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, 0, ?, ?, ?, ?, ?)
            ",
        )
        .bind(key.as_str())
        .bind(self.project.as_str())
        .bind(draft.release.as_ref().map(ReleaseId::as_str))
        .bind(title)
        .bind(&slug)
        .bind(issue_number)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(|err| slug_conflict(err, slug.as_deref()))?;
        self.place(
            &mut transaction,
            draft.release.as_ref(),
            &key,
            draft.position,
        )
        .await?;
        let item = self.find(&mut transaction, &key).await?;
        transaction.commit().await?;
        Ok(item)
    }

    async fn update_item(
        &self,
        key: &PlannedItemKey,
        change: PlannedItemChange,
    ) -> Result<PlannedItem, PlanningError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let current = self.find(&mut transaction, key).await?;
        if let Some(title) = &change.title {
            sqlx::query("UPDATE release_items SET title = ? WHERE key = ?")
                .bind(valid_title(title)?)
                .bind(key.as_str())
                .execute(&mut *transaction)
                .await?;
        }
        if let Some(slug) = change.slug {
            let slug = valid_slug(slug)?;
            sqlx::query("UPDATE release_items SET slug = ? WHERE key = ?")
                .bind(&slug)
                .bind(key.as_str())
                .execute(&mut *transaction)
                .await
                .map_err(|err| slug_conflict(err, slug.as_deref()))?;
        }
        if let Some(issue_number) = change.issue_number {
            sqlx::query("UPDATE release_items SET issue_number = ? WHERE key = ?")
                .bind(valid_issue(issue_number)?)
                .bind(key.as_str())
                .execute(&mut *transaction)
                .await?;
        }
        let release = change.release.unwrap_or_else(|| current.release.clone());
        let moves = release != current.release;
        if moves {
            self.require_release(&mut transaction, release.as_ref())
                .await?;
            sqlx::query("UPDATE release_items SET release_id = ? WHERE key = ?")
                .bind(release.as_ref().map(ReleaseId::as_str))
                .bind(key.as_str())
                .execute(&mut *transaction)
                .await?;
        }
        if moves || change.position.is_some() {
            self.place(&mut transaction, release.as_ref(), key, change.position)
                .await?;
        }
        sqlx::query("UPDATE release_items SET updated_at_ms = ? WHERE key = ?")
            .bind(Utc::now().timestamp_millis())
            .bind(key.as_str())
            .execute(&mut *transaction)
            .await?;
        let item = self.find(&mut transaction, key).await?;
        transaction.commit().await?;
        Ok(item)
    }

    async fn delete_item(&self, key: &PlannedItemKey) -> Result<(), PlanningError> {
        let deleted = sqlx::query("DELETE FROM release_items WHERE project_id = ? AND key = ?")
            .bind(self.project.as_str())
            .bind(key.as_str())
            .execute(&self.pool)
            .await?;
        if deleted.rows_affected() == 0 {
            return Err(PlanningError::NotFound { key: key.clone() });
        }
        Ok(())
    }

    /// Fabro works the progress of an item out itself.
    async fn report_progress(
        &self,
        _key: &PlannedItemKey,
        _progress: &PlannedItemProgress,
    ) -> Result<(), PlanningError> {
        Ok(())
    }
}

fn valid_title(title: &str) -> Result<String, PlanningError> {
    let title = title.trim();
    if title.is_empty()
        || title.chars().count() > MAX_TITLE_CHARS
        || title.chars().any(char::is_control)
    {
        return Err(PlanningError::Invalid {
            message: format!(
                "a planned item's title is one line of 1 to {MAX_TITLE_CHARS} characters"
            ),
        });
    }
    Ok(title.to_string())
}

/// The form the sdlc workflows accept, or `None` when it is blank.
fn valid_slug(slug: Option<String>) -> Result<Option<String>, PlanningError> {
    let Some(slug) = slug
        .map(|slug| slug.trim().to_string())
        .filter(|slug| !slug.is_empty())
    else {
        return Ok(None);
    };
    if slug.len() > MAX_SLUG_CHARS
        || slug.starts_with('-')
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(PlanningError::Invalid {
            message: format!(
                "slug {slug:?} must have only lowercase letters, digits and dashes, and at most \
                 {MAX_SLUG_CHARS} of them"
            ),
        });
    }
    Ok(Some(slug))
}

fn valid_issue(number: Option<u32>) -> Result<Option<u32>, PlanningError> {
    if number == Some(0) {
        return Err(PlanningError::Invalid {
            message: "an issue number is at least 1".to_string(),
        });
    }
    Ok(number)
}

/// The only unique column a write can meet is the slug.
fn slug_conflict(err: sqlx::Error, slug: Option<&str>) -> PlanningError {
    match (&err, slug) {
        (sqlx::Error::Database(database), Some(slug)) if database.is_unique_violation() => {
            PlanningError::SlugTaken {
                slug: slug.to_string(),
            }
        }
        _ => err.into(),
    }
}
