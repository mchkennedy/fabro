use std::collections::HashMap;
use std::fmt::Display;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, SubsecRound, Utc};
use fabro_db::DbPool;
use fabro_project::ProjectId;
use fabro_types::Principal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, Sqlite, Transaction};

use crate::release::normalize_name;
use crate::{
    RecordedChange, ReleaseCut, ReleaseId, ReleaseRecord, ReleaseReplace, ReleaseRevision,
    ReleaseStoreError, ReleaseTrack, ReleaseTrackId, ReleaseTrackReplace,
};

/// The track projection with a suffix. A macro rather than a `const` because
/// sqlx requires `&'static str` SQL.
macro_rules! select_tracks_sql {
    ($suffix:expr) => {
        concat!(
            "SELECT project_id, id, revision, name, is_default, tag_prefix, suffix,
                    version_scheme, branch, workflow, created_at_ms, updated_at_ms
             FROM release_tracks ",
            $suffix
        )
    };
}

macro_rules! select_releases_sql {
    ($suffix:expr) => {
        concat!(
            "SELECT id, revision, project_id, track_id, name, version, tag_name,
                    target_date, base_tag, head_sha, run_id, cancelled_at_ms,
                    created_by, created_at_ms, updated_at_ms
             FROM releases ",
            $suffix
        )
    };
}

/// A release to record.
#[derive(Debug, Clone)]
pub struct NewRelease {
    pub track_id:    ReleaseTrackId,
    pub version:     String,
    pub name:        Option<String>,
    pub target_date: Option<NaiveDate>,
}

/// The changes of a published release, and the commits they are between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChanges {
    pub head_sha:  String,
    pub base_sha:  Option<String>,
    pub changes:   Vec<RecordedChange>,
    pub truncated: bool,
}

/// The release tracks, releases and release contents of this server's
/// projects, in SQLite.
#[derive(Clone)]
pub struct ReleaseStore {
    pool: DbPool,
}

impl std::fmt::Debug for ReleaseStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseStore").finish_non_exhaustive()
    }
}

impl ReleaseStore {
    #[must_use]
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    // -- Tracks -------------------------------------------------------------

    /// The project's tracks, the default one first. The first call for a
    /// project creates its default track; calls at the same time create one.
    pub async fn tracks(
        &self,
        project: &ProjectId,
        now: DateTime<Utc>,
    ) -> Result<Vec<ReleaseTrack>, ReleaseStoreError> {
        let tracks = self.stored_tracks(project).await?;
        if !tracks.is_empty() {
            return Ok(tracks);
        }
        let track = ReleaseTrack::default_for(project.clone(), now.trunc_subsecs(3))?;
        // One statement, so two first calls cannot both insert: the second
        // meets the first one's row and does nothing.
        sqlx::query(
            r"
            INSERT INTO release_tracks (
                project_id, id, revision, name, is_default, tag_prefix, suffix,
                version_scheme, branch, workflow, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, 1, ?, '', ?, ?, ?, ?, ?)
            ON CONFLICT DO NOTHING
            ",
        )
        .bind(project.as_str())
        .bind(track.id.as_str())
        .bind(track.revision.as_str())
        .bind(&track.name)
        .bind(&track.tag_prefix)
        .bind(track.version_scheme.to_string())
        .bind(&track.branch)
        .bind(&track.workflow)
        .bind(track.created_at.timestamp_millis())
        .bind(track.updated_at.timestamp_millis())
        .execute(&self.pool)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(database) if database.is_foreign_key_violation() => {
                ReleaseStoreError::ProjectNotFound {
                    id: project.clone(),
                }
            }
            _ => err.into(),
        })?;
        self.stored_tracks(project).await
    }

    async fn stored_tracks(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<ReleaseTrack>, ReleaseStoreError> {
        let rows = sqlx::query(select_tracks_sql!(
            "WHERE project_id = ? ORDER BY is_default DESC, name COLLATE NOCASE, id"
        ))
        .bind(project.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(track_from_row).collect()
    }

    pub async fn replace_track(
        &self,
        project: &ProjectId,
        id: &ReleaseTrackId,
        expected: &ReleaseRevision,
        replace: ReleaseTrackReplace,
        now: DateTime<Utc>,
    ) -> Result<ReleaseTrack, ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let current = track_in(&mut transaction, project, id).await?;
        if &current.revision != expected {
            return Err(ReleaseStoreError::StaleTrackRevision {
                id:       id.clone(),
                expected: expected.clone(),
                actual:   current.revision,
            });
        }
        let track = current.replaced(replace, now.trunc_subsecs(3))?;
        sqlx::query(
            r"
            UPDATE release_tracks SET
                revision = ?, name = ?, tag_prefix = ?, version_scheme = ?,
                branch = ?, workflow = ?, updated_at_ms = ?
            WHERE project_id = ? AND id = ?
            ",
        )
        .bind(track.revision.as_str())
        .bind(&track.name)
        .bind(&track.tag_prefix)
        .bind(track.version_scheme.to_string())
        .bind(&track.branch)
        .bind(&track.workflow)
        .bind(track.updated_at.timestamp_millis())
        .bind(project.as_str())
        .bind(id.as_str())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(track)
    }

    // -- Releases -----------------------------------------------------------

    /// Every release recorded for the project, newest record first.
    pub async fn list(&self, project: &ProjectId) -> Result<Vec<ReleaseRecord>, ReleaseStoreError> {
        let rows = sqlx::query(select_releases_sql!(
            "WHERE project_id = ? ORDER BY created_at_ms DESC, id DESC"
        ))
        .bind(project.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(release_from_row).collect()
    }

    pub async fn get(
        &self,
        project: &ProjectId,
        id: &ReleaseId,
    ) -> Result<Option<ReleaseRecord>, ReleaseStoreError> {
        let row = sqlx::query(select_releases_sql!("WHERE project_id = ? AND id = ?"))
            .bind(project.as_str())
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(release_from_row).transpose()
    }

    pub async fn create(
        &self,
        project: &ProjectId,
        new: NewRelease,
        created_by: Principal,
        now: DateTime<Utc>,
    ) -> Result<ReleaseRecord, ReleaseStoreError> {
        let now = now.trunc_subsecs(3);
        let created_by_json = to_json(&created_by)?;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let track = track_in(&mut transaction, project, &new.track_id).await?;
        let mut record = ReleaseRecord {
            id: ReleaseId::generate(),
            revision: ReleaseRevision::from_bytes(b""),
            project_id: project.clone(),
            version: track.parse_version(&new.version)?.to_string(),
            track_id: new.track_id,
            name: normalize_name(new.name)?,
            target_date: new.target_date,
            cut: None,
            cancelled_at: None,
            created_by,
            created_at: now,
            updated_at: now,
        };
        record.revision = record.content_revision()?;
        sqlx::query(
            r"
            INSERT INTO releases (
                id, revision, project_id, track_id, name, version, target_date,
                created_by, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(record.id.as_str())
        .bind(record.revision.as_str())
        .bind(project.as_str())
        .bind(record.track_id.as_str())
        .bind(&record.name)
        .bind(&record.version)
        .bind(record.target_date.map(|date| date.to_string()))
        .bind(created_by_json)
        .bind(now.timestamp_millis())
        .bind(now.timestamp_millis())
        .execute(&mut *transaction)
        .await
        .map_err(|err| version_conflict(err, &record))?;
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn replace(
        &self,
        project: &ProjectId,
        id: &ReleaseId,
        expected: &ReleaseRevision,
        replace: ReleaseReplace,
        now: DateTime<Utc>,
    ) -> Result<ReleaseRecord, ReleaseStoreError> {
        let now = now.trunc_subsecs(3);
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut record = release_in(&mut transaction, project, id, expected).await?;
        // A version that stays as it is may no longer fit a track that was
        // changed since; the rest of the release can still be edited. A new
        // version is a new plan: an earlier cut was of another tag.
        if replace.version.trim() != record.version {
            let track = track_in(&mut transaction, project, &record.track_id).await?;
            record.version = track.parse_version(&replace.version)?.to_string();
            record.cut = None;
        }
        record.name = normalize_name(replace.name)?;
        record.target_date = replace.target_date;
        record.cancelled_at = match (replace.cancelled, record.cancelled_at) {
            (false, _) => None,
            (true, Some(at)) => Some(at),
            (true, None) => Some(now),
        };
        record.updated_at = now;
        write_release(&mut transaction, &mut record).await?;
        transaction.commit().await?;
        Ok(record)
    }

    /// Record what a cut pinned and the run it started, in place of an
    /// earlier cut's.
    pub async fn record_cut(
        &self,
        project: &ProjectId,
        id: &ReleaseId,
        expected: &ReleaseRevision,
        cut: ReleaseCut,
        now: DateTime<Utc>,
    ) -> Result<ReleaseRecord, ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut record = release_in(&mut transaction, project, id, expected).await?;
        record.cut = Some(cut);
        record.updated_at = now.trunc_subsecs(3);
        write_release(&mut transaction, &mut record).await?;
        transaction.commit().await?;
        Ok(record)
    }

    /// Delete a release's record. Its run and its tag are untouched.
    pub async fn delete(
        &self,
        project: &ProjectId,
        id: &ReleaseId,
        expected: &ReleaseRevision,
    ) -> Result<(), ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        release_in(&mut transaction, project, id, expected).await?;
        sqlx::query("DELETE FROM releases WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    // -- Contents of published releases -------------------------------------

    pub async fn changes(
        &self,
        project: &ProjectId,
        tag: &str,
    ) -> Result<Option<StoredChanges>, ReleaseStoreError> {
        let row = sqlx::query(
            "SELECT head_sha, base_sha, truncated, changes_json
             FROM release_changes WHERE project_id = ? AND tag_name = ?",
        )
        .bind(project.as_str())
        .bind(tag)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(StoredChanges {
                head_sha:  row.try_get("head_sha")?,
                base_sha:  row.try_get("base_sha")?,
                changes:   json_column(&row, "release changes", tag, "changes_json")?,
                truncated: row.try_get("truncated")?,
            })
        })
        .transpose()
    }

    pub async fn put_changes(
        &self,
        project: &ProjectId,
        tag: &str,
        stored: &StoredChanges,
        now: DateTime<Utc>,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            r"
            INSERT INTO release_changes (
                project_id, tag_name, head_sha, base_sha, change_count,
                truncated, changes_json, recorded_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(project_id, tag_name) DO UPDATE SET
                head_sha = excluded.head_sha,
                base_sha = excluded.base_sha,
                change_count = excluded.change_count,
                truncated = excluded.truncated,
                changes_json = excluded.changes_json,
                recorded_at_ms = excluded.recorded_at_ms
            ",
        )
        .bind(project.as_str())
        .bind(tag)
        .bind(&stored.head_sha)
        .bind(&stored.base_sha)
        .bind(i64::try_from(stored.changes.len()).unwrap_or(i64::MAX))
        .bind(stored.truncated)
        .bind(to_json(&stored.changes)?)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// How many changes each release has whose changes are stored, by tag.
    pub async fn change_counts(
        &self,
        project: &ProjectId,
    ) -> Result<HashMap<String, u32>, ReleaseStoreError> {
        let rows =
            sqlx::query("SELECT tag_name, change_count FROM release_changes WHERE project_id = ?")
                .bind(project.as_str())
                .fetch_all(&self.pool)
                .await?;
        rows.iter()
            .map(|row| Ok((row.try_get("tag_name")?, row.try_get("change_count")?)))
            .collect()
    }
}

async fn track_in(
    transaction: &mut Transaction<'_, Sqlite>,
    project: &ProjectId,
    id: &ReleaseTrackId,
) -> Result<ReleaseTrack, ReleaseStoreError> {
    let row = sqlx::query(select_tracks_sql!("WHERE project_id = ? AND id = ?"))
        .bind(project.as_str())
        .bind(id.as_str())
        .fetch_optional(&mut **transaction)
        .await?;
    match row {
        Some(row) => track_from_row(&row),
        None => Err(ReleaseStoreError::TrackNotFound { id: id.clone() }),
    }
}

/// The release at the revision the caller saw.
async fn release_in(
    transaction: &mut Transaction<'_, Sqlite>,
    project: &ProjectId,
    id: &ReleaseId,
    expected: &ReleaseRevision,
) -> Result<ReleaseRecord, ReleaseStoreError> {
    let row = sqlx::query(select_releases_sql!("WHERE project_id = ? AND id = ?"))
        .bind(project.as_str())
        .bind(id.as_str())
        .fetch_optional(&mut **transaction)
        .await?;
    let Some(row) = row else {
        return Err(ReleaseStoreError::NotFound { id: id.clone() });
    };
    let record = release_from_row(&row)?;
    if &record.revision != expected {
        return Err(ReleaseStoreError::StaleRevision {
            id:       id.clone(),
            expected: expected.clone(),
            actual:   record.revision,
        });
    }
    Ok(record)
}

/// Stamp the record's revision and write everything that can change.
async fn write_release(
    transaction: &mut Transaction<'_, Sqlite>,
    record: &mut ReleaseRecord,
) -> Result<(), ReleaseStoreError> {
    record.revision = record.content_revision()?;
    let cut = record.cut.as_ref();
    sqlx::query(
        r"
        UPDATE releases SET
            revision = ?, name = ?, version = ?, target_date = ?, tag_name = ?,
            base_tag = ?, head_sha = ?, run_id = ?, cancelled_at_ms = ?,
            updated_at_ms = ?
        WHERE id = ?
        ",
    )
    .bind(record.revision.as_str())
    .bind(&record.name)
    .bind(&record.version)
    .bind(record.target_date.map(|date| date.to_string()))
    .bind(cut.map(|cut| &cut.tag_name))
    .bind(cut.and_then(|cut| cut.base_tag.as_ref()))
    .bind(cut.map(|cut| &cut.head_sha))
    .bind(cut.map(|cut| cut.run_id.to_string()))
    .bind(record.cancelled_at.map(|at| at.timestamp_millis()))
    .bind(record.updated_at.timestamp_millis())
    .bind(record.id.as_str())
    .execute(&mut **transaction)
    .await
    .map_err(|err| version_conflict(err, record))?;
    Ok(())
}

/// A unique violation while writing `record` is its version being taken.
fn version_conflict(err: sqlx::Error, record: &ReleaseRecord) -> ReleaseStoreError {
    match &err {
        sqlx::Error::Database(database)
            if database.is_unique_violation() && database.message().contains("version") =>
        {
            ReleaseStoreError::VersionTaken {
                track:   record.track_id.clone(),
                version: record.version.clone(),
            }
        }
        _ => ReleaseStoreError::Db { source: err },
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<String, ReleaseStoreError> {
    serde_json::to_string(value).map_err(|source| ReleaseStoreError::Serialize { source })
}

fn json_column<T: DeserializeOwned>(
    row: &SqliteRow,
    resource: &'static str,
    id: &str,
    field: &'static str,
) -> Result<T, ReleaseStoreError> {
    serde_json::from_str(&row.try_get::<String, _>(field)?).map_err(|source| {
        ReleaseStoreError::StoredJson {
            resource,
            id: id.to_string(),
            field,
            source,
        }
    })
}

/// Parse a stored text column.
fn parsed<T: FromStr>(
    value: &str,
    resource: &'static str,
    id: impl Display,
    field: &'static str,
) -> Result<T, ReleaseStoreError> {
    value.parse().map_err(|_| ReleaseStoreError::StoredField {
        resource,
        id: id.to_string(),
        field,
    })
}

fn revision_from_row(
    row: &SqliteRow,
    resource: &'static str,
    id: impl Display,
) -> Result<ReleaseRevision, ReleaseStoreError> {
    row.try_get::<String, _>("revision")?
        .parse()
        .map_err(|source| ReleaseStoreError::StoredRevision {
            resource,
            id: id.to_string(),
            source,
        })
}

fn time_from_millis(
    millis: i64,
    resource: &'static str,
    id: impl Display,
    field: &'static str,
) -> Result<DateTime<Utc>, ReleaseStoreError> {
    DateTime::from_timestamp_millis(millis).ok_or_else(|| ReleaseStoreError::StoredField {
        resource,
        id: id.to_string(),
        field,
    })
}

fn project_id_from_row(
    row: &SqliteRow,
    resource: &'static str,
    id: impl Display,
) -> Result<ProjectId, ReleaseStoreError> {
    parsed(
        &row.try_get::<String, _>("project_id")?,
        resource,
        id,
        "project_id",
    )
}

fn track_from_row(row: &SqliteRow) -> Result<ReleaseTrack, ReleaseStoreError> {
    const RESOURCE: &str = "release track";
    let id: ReleaseTrackId = row.try_get::<String, _>("id")?.parse()?;
    let suffix: String = row.try_get("suffix")?;
    Ok(ReleaseTrack {
        revision: revision_from_row(row, RESOURCE, &id)?,
        project_id: project_id_from_row(row, RESOURCE, &id)?,
        name: row.try_get("name")?,
        is_default: row.try_get("is_default")?,
        tag_prefix: row.try_get("tag_prefix")?,
        suffix: Some(suffix).filter(|suffix| !suffix.is_empty()),
        version_scheme: parsed(
            &row.try_get::<String, _>("version_scheme")?,
            RESOURCE,
            &id,
            "version_scheme",
        )?,
        branch: row.try_get("branch")?,
        workflow: row.try_get("workflow")?,
        created_at: time_from_millis(
            row.try_get("created_at_ms")?,
            RESOURCE,
            &id,
            "created_at_ms",
        )?,
        updated_at: time_from_millis(
            row.try_get("updated_at_ms")?,
            RESOURCE,
            &id,
            "updated_at_ms",
        )?,
        id,
    })
}

fn release_from_row(row: &SqliteRow) -> Result<ReleaseRecord, ReleaseStoreError> {
    const RESOURCE: &str = "release";
    let id: ReleaseId = row.try_get::<String, _>("id")?.parse()?;
    // The table's checks keep a cut's columns set together.
    let cut = match row.try_get::<Option<String>, _>("run_id")? {
        None => None,
        Some(run_id) => Some(ReleaseCut {
            run_id:   parsed(&run_id, RESOURCE, &id, "run_id")?,
            tag_name: row.try_get("tag_name")?,
            base_tag: row.try_get("base_tag")?,
            head_sha: row.try_get("head_sha")?,
        }),
    };
    Ok(ReleaseRecord {
        revision: revision_from_row(row, RESOURCE, &id)?,
        project_id: project_id_from_row(row, RESOURCE, &id)?,
        track_id: parsed(
            &row.try_get::<String, _>("track_id")?,
            RESOURCE,
            &id,
            "track_id",
        )?,
        name: row.try_get("name")?,
        version: row.try_get("version")?,
        target_date: row
            .try_get::<Option<String>, _>("target_date")?
            .map(|date| parsed(&date, RESOURCE, &id, "target_date"))
            .transpose()?,
        cut,
        cancelled_at: row
            .try_get::<Option<i64>, _>("cancelled_at_ms")?
            .map(|millis| time_from_millis(millis, RESOURCE, &id, "cancelled_at_ms"))
            .transpose()?,
        created_by: json_column(row, RESOURCE, id.as_str(), "created_by")?,
        created_at: time_from_millis(
            row.try_get("created_at_ms")?,
            RESOURCE,
            &id,
            "created_at_ms",
        )?,
        updated_at: time_from_millis(
            row.try_get("updated_at_ms")?,
            RESOURCE,
            &id,
            "updated_at_ms",
        )?,
        id,
    })
}
