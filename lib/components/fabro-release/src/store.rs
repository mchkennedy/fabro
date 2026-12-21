use std::collections::HashMap;
use std::fmt::Display;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, SubsecRound, Utc};
use fabro_db::DbPool;
use fabro_project::ProjectId;
use fabro_types::{Principal, RunId};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, Sqlite, Transaction};

use crate::release::normalize_name;
use crate::{
    CutRefusal, Landed, LandingPullRequest, PlannedItemKey, RecordedChange, ReleaseCut, ReleaseId,
    ReleaseRecord, ReleaseReplace, ReleaseRevision, ReleaseStoreError, ReleaseTrack,
    ReleaseTrackDraft, ReleaseTrackId, ReleaseTrackReplace, ReleaseValidationError,
};

/// The track projection with a suffix. A macro rather than a `const` because
/// sqlx requires `&'static str` SQL.
macro_rules! select_tracks_sql {
    ($suffix:expr) => {
        concat!(
            "SELECT project_id, id, revision, name, is_default, tag_prefix, suffix,
                    version_scheme, branch, workflow, cadence, cut, promotes_from,
                    deploy_target, created_at_ms, updated_at_ms
             FROM release_tracks ",
            $suffix
        )
    };
}

macro_rules! select_releases_sql {
    ($suffix:expr) => {
        concat!(
            "SELECT id, revision, project_id, track_id, name, version, tag_name,
                    target_date, base_tag, head_sha, run_id, promoted_from, cut_branch,
                    landing_number, landing_url, landed_at_ms, landed_level,
                    cancelled_at_ms, cut_refused_at_ms, cut_refusal_code, cut_refusal, settled_at_ms,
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

/// Why a run belongs to a planned item, or that it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum RunLink {
    Started,
    Attached,
    /// A person took it off, so it is not matched to the item again.
    Detached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredRunLink {
    pub run_id: RunId,
    pub link:   RunLink,
}

/// Where an item that a release does not have goes, or went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCarryOver {
    pub key:      PlannedItemKey,
    /// `None` is unscheduled.
    pub to:       Option<ReleaseId>,
    pub chosen:   bool,
    pub moved_at: Option<DateTime<Utc>>,
}

/// A run that rolls a release back, as it was started.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRollback {
    pub run_id:        RunId,
    pub track_id:      ReleaseTrackId,
    pub from_tag:      String,
    pub from_sha:      String,
    pub to_tag:        String,
    pub to_sha:        String,
    pub deploy_target: Option<String>,
    pub started_by:    Principal,
    pub created_at:    DateTime<Utc>,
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

    /// Add a track to a project that has its default one.
    pub async fn create_track(
        &self,
        project: &ProjectId,
        draft: ReleaseTrackDraft,
        now: DateTime<Utc>,
    ) -> Result<ReleaseTrack, ReleaseStoreError> {
        let now = now.trunc_subsecs(3);
        let takes_over = draft.is_default;
        let mut track = ReleaseTrack::drafted(project.clone(), draft, now)?;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        require_promotes_from(&mut transaction, &track).await?;
        if takes_over {
            demote_default(&mut transaction, project, now).await?;
            track = track.promoted(now)?;
        }
        sqlx::query(
            r"
            INSERT INTO release_tracks (
                project_id, id, revision, name, is_default, tag_prefix, suffix,
                version_scheme, branch, workflow, cadence, cut, promotes_from,
                deploy_target, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(project.as_str())
        .bind(track.id.as_str())
        .bind(track.revision.as_str())
        .bind(&track.name)
        .bind(track.is_default)
        .bind(&track.tag_prefix)
        .bind(track.suffix.as_deref().unwrap_or_default())
        .bind(track.version_scheme.to_string())
        .bind(&track.branch)
        .bind(&track.workflow)
        .bind(&track.cadence)
        .bind(track.cut.to_string())
        .bind(track.promotes_from.as_ref().map(ReleaseTrackId::as_str))
        .bind(&track.deploy_target)
        .bind(track.created_at.timestamp_millis())
        .bind(track.updated_at.timestamp_millis())
        .execute(&mut *transaction)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(database) if database.is_foreign_key_violation() => {
                ReleaseStoreError::ProjectNotFound {
                    id: project.clone(),
                }
            }
            sqlx::Error::Database(database)
                if database.is_unique_violation() && database.message().contains("suffix") =>
            {
                ReleaseStoreError::SuffixTaken {
                    suffix: track.suffix.clone(),
                }
            }
            sqlx::Error::Database(database) if database.is_unique_violation() => {
                ReleaseStoreError::TrackTaken {
                    id: track.id.clone(),
                }
            }
            _ => err.into(),
        })?;
        transaction.commit().await?;
        Ok(track)
    }

    /// Delete a track and the records of its releases. Its tags are left as
    /// they are and belong to no track.
    pub async fn delete_track(
        &self,
        project: &ProjectId,
        id: &ReleaseTrackId,
        expected: &ReleaseRevision,
    ) -> Result<(), ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let track = track_in(&mut transaction, project, id).await?;
        if &track.revision != expected {
            return Err(ReleaseStoreError::StaleTrackRevision {
                id:       id.clone(),
                expected: expected.clone(),
                actual:   track.revision,
            });
        }
        if track.is_default {
            return Err(ReleaseStoreError::TrackIsDefault { id: id.clone() });
        }
        for (reason, sql) in [
            (
                "another track is promoted from it",
                "SELECT EXISTS(SELECT 1 FROM release_tracks
                 WHERE project_id = ? AND promotes_from = ?)",
            ),
            (
                "it has a planned release",
                "SELECT EXISTS(SELECT 1 FROM releases
                 WHERE project_id = ? AND track_id = ? AND run_id IS NULL
                   AND cancelled_at_ms IS NULL AND settled_at_ms IS NULL)",
            ),
        ] {
            let used: bool = sqlx::query_scalar(sql)
                .bind(project.as_str())
                .bind(id.as_str())
                .fetch_one(&mut *transaction)
                .await?;
            if used {
                return Err(ReleaseStoreError::TrackInUse {
                    id: id.clone(),
                    reason,
                });
            }
        }
        sqlx::query("DELETE FROM release_tracks WHERE project_id = ? AND id = ?")
            .bind(project.as_str())
            .bind(id.as_str())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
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
        let now = now.trunc_subsecs(3);
        let track = current.replaced(replace, now)?;
        require_promotes_from(&mut transaction, &track).await?;
        if track.is_default && !current.is_default {
            demote_default(&mut transaction, project, now).await?;
        }
        sqlx::query(
            r"
            UPDATE release_tracks SET
                revision = ?, name = ?, is_default = ?, tag_prefix = ?,
                version_scheme = ?, branch = ?, workflow = ?, cadence = ?,
                cut = ?, promotes_from = ?, deploy_target = ?, updated_at_ms = ?
            WHERE project_id = ? AND id = ?
            ",
        )
        .bind(track.revision.as_str())
        .bind(&track.name)
        .bind(track.is_default)
        .bind(&track.tag_prefix)
        .bind(track.version_scheme.to_string())
        .bind(&track.branch)
        .bind(&track.workflow)
        .bind(&track.cadence)
        .bind(track.cut.to_string())
        .bind(track.promotes_from.as_ref().map(ReleaseTrackId::as_str))
        .bind(&track.deploy_target)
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
            refusal: None,
            settled_at: None,
            landing: None,
            landed: None,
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
            record.refusal = None;
        }
        if replace.target_date != record.target_date {
            record.refusal = None;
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
        record.refusal = None;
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

    // -- Cutting on a date --------------------------------------------------

    /// The releases of every project that have a date up to `today` and were
    /// neither cut nor cancelled.
    pub async fn dated_until(
        &self,
        today: NaiveDate,
    ) -> Result<Vec<ReleaseRecord>, ReleaseStoreError> {
        let rows = sqlx::query(select_releases_sql!(
            "WHERE target_date IS NOT NULL AND target_date <= ? AND run_id IS NULL
               AND cancelled_at_ms IS NULL AND settled_at_ms IS NULL
             ORDER BY target_date, created_at_ms, id"
        ))
        .bind(today.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(release_from_row).collect()
    }

    /// Record why the server did not cut a release that is due. It leaves the
    /// revision alone, since it is nothing a person can edit.
    pub async fn record_refusal(
        &self,
        id: &ReleaseId,
        refusal: &CutRefusal,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            "UPDATE releases SET cut_refused_at_ms = ?, cut_refusal_code = ?, cut_refusal = ?
             WHERE id = ? AND run_id IS NULL",
        )
        .bind(refusal.at.timestamp_millis())
        .bind(&refusal.code)
        .bind(&refusal.detail)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The releases of every project that were cut and not settled.
    pub async fn unsettled_cuts(&self) -> Result<Vec<ReleaseRecord>, ReleaseStoreError> {
        let rows = sqlx::query(select_releases_sql!(
            "WHERE run_id IS NOT NULL AND cancelled_at_ms IS NULL AND settled_at_ms IS NULL
             ORDER BY created_at_ms, id"
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(release_from_row).collect()
    }

    /// Record that what follows from the release's publication is done.
    pub async fn settle(
        &self,
        id: &ReleaseId,
        now: DateTime<Utc>,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query("UPDATE releases SET settled_at_ms = ? WHERE id = ? AND settled_at_ms IS NULL")
            .bind(now.timestamp_millis())
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // -- Landing from an integration branch ---------------------------------

    /// The releases of every project that were cut from an integration branch
    /// and have not landed.
    pub async fn unlanded(&self) -> Result<Vec<ReleaseRecord>, ReleaseStoreError> {
        let rows = sqlx::query(select_releases_sql!(
            "WHERE cut_branch IS NOT NULL AND landed_at_ms IS NULL AND cancelled_at_ms IS NULL
             ORDER BY created_at_ms, id"
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(release_from_row).collect()
    }

    /// Record the pull request that lands a release. It leaves the revision
    /// alone: nobody edits it.
    pub async fn record_landing(
        &self,
        id: &ReleaseId,
        landing: &LandingPullRequest,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            "UPDATE releases SET landing_number = ?, landing_url = ?
             WHERE id = ? AND landed_at_ms IS NULL",
        )
        .bind(i64::try_from(landing.number).unwrap_or(i64::MAX))
        .bind(&landing.url)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that a release landed and its integration branch is level.
    pub async fn record_landed(
        &self,
        id: &ReleaseId,
        landed: Landed,
    ) -> Result<(), ReleaseStoreError> {
        let method: &'static str = landed.method.into();
        sqlx::query(
            "UPDATE releases SET landed_at_ms = ?, landed_level = ?
             WHERE id = ? AND landed_at_ms IS NULL",
        )
        .bind(landed.at.timestamp_millis())
        .bind(method)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // -- Runs of planned items ----------------------------------------------

    /// The runs linked to each item of `provider`, by the item's key.
    pub async fn run_links(
        &self,
        project: &ProjectId,
        provider: &str,
    ) -> Result<HashMap<PlannedItemKey, Vec<StoredRunLink>>, ReleaseStoreError> {
        const RESOURCE: &str = "planned item run";
        let rows = sqlx::query(
            "SELECT item_key, run_id, link FROM planned_item_runs
             WHERE project_id = ? AND provider = ? ORDER BY created_at_ms, run_id",
        )
        .bind(project.as_str())
        .bind(provider)
        .fetch_all(&self.pool)
        .await?;
        let mut links = HashMap::<PlannedItemKey, Vec<StoredRunLink>>::new();
        for row in &rows {
            let key: String = row.try_get("item_key")?;
            let run_id: String = row.try_get("run_id")?;
            let link = StoredRunLink {
                run_id: parsed(&run_id, RESOURCE, &key, "run_id")?,
                link:   parsed(&row.try_get::<String, _>("link")?, RESOURCE, &key, "link")?,
            };
            links
                .entry(parsed(&key, RESOURCE, &key, "item_key")?)
                .or_default()
                .push(link);
        }
        Ok(links)
    }

    /// Record how a run and an item belong together. A run that was started
    /// from the item stays so when it is attached to it.
    pub async fn link_run(
        &self,
        project: &ProjectId,
        provider: &str,
        key: &PlannedItemKey,
        run_id: &RunId,
        link: RunLink,
        now: DateTime<Utc>,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            r"
            INSERT INTO planned_item_runs (
                project_id, provider, item_key, run_id, link, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(project_id, provider, item_key, run_id) DO UPDATE SET
                link = excluded.link
            WHERE NOT (planned_item_runs.link = 'started' AND excluded.link = 'attached')
            ",
        )
        .bind(project.as_str())
        .bind(provider)
        .bind(key.as_str())
        .bind(run_id.to_string())
        .bind(link.to_string())
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forget what is recorded about an item that was deleted.
    pub async fn forget_item(
        &self,
        project: &ProjectId,
        provider: &str,
        key: &PlannedItemKey,
    ) -> Result<(), ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for sql in [
            "DELETE FROM planned_item_runs WHERE project_id = ? AND provider = ? AND item_key = ?",
            "DELETE FROM release_carry_overs
             WHERE release_id IN (SELECT id FROM releases WHERE project_id = ?)
               AND provider = ? AND item_key = ?",
        ] {
            sqlx::query(sql)
                .bind(project.as_str())
                .bind(provider)
                .bind(key.as_str())
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    // -- Carry-over ---------------------------------------------------------

    /// What was chosen for, or done with, the items `release` does not have.
    pub async fn carry_overs(
        &self,
        release: &ReleaseId,
        provider: &str,
    ) -> Result<Vec<StoredCarryOver>, ReleaseStoreError> {
        const RESOURCE: &str = "carry-over";
        let rows = sqlx::query(
            "SELECT item_key, to_release_id, chosen, moved_at_ms FROM release_carry_overs
             WHERE release_id = ? AND provider = ? ORDER BY item_key",
        )
        .bind(release.as_str())
        .bind(provider)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let key: String = row.try_get("item_key")?;
                Ok(StoredCarryOver {
                    to:       row
                        .try_get::<Option<String>, _>("to_release_id")?
                        .map(|id| parsed(&id, RESOURCE, &key, "to_release_id"))
                        .transpose()?,
                    chosen:   row.try_get("chosen")?,
                    moved_at: row
                        .try_get::<Option<i64>, _>("moved_at_ms")?
                        .map(|millis| time_from_millis(millis, RESOURCE, &key, "moved_at_ms"))
                        .transpose()?,
                    key:      parsed(&key, RESOURCE, &key, "item_key")?,
                })
            })
            .collect()
    }

    /// The items that were moved out of a release of `project` once it was
    /// published without them, as (release, item) pairs.
    pub async fn moved_items(
        &self,
        project: &ProjectId,
        provider: &str,
    ) -> Result<Vec<(ReleaseId, PlannedItemKey)>, ReleaseStoreError> {
        const RESOURCE: &str = "carry-over";
        let rows = sqlx::query(
            "SELECT release_carry_overs.release_id AS release_id, item_key
             FROM release_carry_overs JOIN releases ON releases.id = release_carry_overs.release_id
             WHERE releases.project_id = ? AND provider = ? AND moved_at_ms IS NOT NULL",
        )
        .bind(project.as_str())
        .bind(provider)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let key: String = row.try_get("item_key")?;
                let release: String = row.try_get("release_id")?;
                Ok((
                    parsed(&release, RESOURCE, &key, "release_id")?,
                    parsed(&key, RESOURCE, &key, "item_key")?,
                ))
            })
            .collect()
    }

    /// Record where an item goes, or where it went once `moved_at` is set.
    pub async fn put_carry_over(
        &self,
        release: &ReleaseId,
        provider: &str,
        carry: &StoredCarryOver,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            r"
            INSERT INTO release_carry_overs (
                release_id, provider, item_key, to_release_id, chosen, moved_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(release_id, provider, item_key) DO UPDATE SET
                to_release_id = excluded.to_release_id,
                chosen = excluded.chosen,
                moved_at_ms = excluded.moved_at_ms
            ",
        )
        .bind(release.as_str())
        .bind(provider)
        .bind(carry.key.as_str())
        .bind(carry.to.as_ref().map(ReleaseId::as_str))
        .bind(carry.chosen)
        .bind(carry.moved_at.map(|at| at.timestamp_millis()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Take back a choice, so that the item goes to the next release again.
    pub async fn clear_carry_over(
        &self,
        release: &ReleaseId,
        provider: &str,
        key: &PlannedItemKey,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            "DELETE FROM release_carry_overs
             WHERE release_id = ? AND provider = ? AND item_key = ? AND moved_at_ms IS NULL",
        )
        .bind(release.as_str())
        .bind(provider)
        .bind(key.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // -- Rollbacks ----------------------------------------------------------

    /// The project's rollbacks, newest first.
    pub async fn rollbacks(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<StoredRollback>, ReleaseStoreError> {
        const RESOURCE: &str = "release rollback";
        let rows = sqlx::query(
            "SELECT run_id, track_id, from_tag, from_sha, to_tag, to_sha, deploy_target,
                    started_by, created_at_ms
             FROM release_rollbacks WHERE project_id = ? ORDER BY created_at_ms DESC, run_id DESC",
        )
        .bind(project.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("run_id")?;
                Ok(StoredRollback {
                    run_id:        parsed(&id, RESOURCE, &id, "run_id")?,
                    track_id:      parsed(
                        &row.try_get::<String, _>("track_id")?,
                        RESOURCE,
                        &id,
                        "track_id",
                    )?,
                    from_tag:      row.try_get("from_tag")?,
                    from_sha:      row.try_get("from_sha")?,
                    to_tag:        row.try_get("to_tag")?,
                    to_sha:        row.try_get("to_sha")?,
                    deploy_target: row.try_get("deploy_target")?,
                    started_by:    json_column(row, RESOURCE, &id, "started_by")?,
                    created_at:    time_from_millis(
                        row.try_get("created_at_ms")?,
                        RESOURCE,
                        &id,
                        "created_at_ms",
                    )?,
                })
            })
            .collect()
    }

    pub async fn record_rollback(
        &self,
        project: &ProjectId,
        rollback: &StoredRollback,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            r"
            INSERT INTO release_rollbacks (
                run_id, project_id, track_id, from_tag, from_sha, to_tag, to_sha,
                deploy_target, started_by, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(rollback.run_id.to_string())
        .bind(project.as_str())
        .bind(rollback.track_id.as_str())
        .bind(&rollback.from_tag)
        .bind(&rollback.from_sha)
        .bind(&rollback.to_tag)
        .bind(&rollback.to_sha)
        .bind(&rollback.deploy_target)
        .bind(to_json(&rollback.started_by)?)
        .bind(rollback.created_at.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // -- Notifications ------------------------------------------------------

    /// Since when each of `events` is told to the project's channel. One that
    /// is new starts at `now`, and one that is not among them is forgotten, so
    /// that it starts anew when it comes back.
    pub async fn notification_starts(
        &self,
        project: &ProjectId,
        events: &[&str],
        now: DateTime<Utc>,
    ) -> Result<HashMap<String, DateTime<Utc>>, ReleaseStoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(
            "SELECT event, since_ms FROM release_notification_starts WHERE project_id = ?",
        )
        .bind(project.as_str())
        .fetch_all(&mut *transaction)
        .await?;
        let mut starts = HashMap::new();
        for row in &rows {
            let event: String = row.try_get("event")?;
            if events.contains(&event.as_str()) {
                let since = time_from_millis(
                    row.try_get("since_ms")?,
                    "release notification",
                    &event,
                    "since_ms",
                )?;
                starts.insert(event, since);
            } else {
                sqlx::query(
                    "DELETE FROM release_notification_starts WHERE project_id = ? AND event = ?",
                )
                .bind(project.as_str())
                .bind(&event)
                .execute(&mut *transaction)
                .await?;
            }
        }
        for event in events {
            if !starts.contains_key(*event) {
                sqlx::query(
                    "INSERT INTO release_notification_starts (project_id, event, since_ms)
                     VALUES (?, ?, ?)",
                )
                .bind(project.as_str())
                .bind(event)
                .bind(now.timestamp_millis())
                .execute(&mut *transaction)
                .await?;
                starts.insert((*event).to_string(), now.trunc_subsecs(3));
            }
        }
        transaction.commit().await?;
        Ok(starts)
    }

    /// Record that a message is being sent. Returns whether it is this call's
    /// to send: false when it was sent before.
    pub async fn claim_notification(
        &self,
        project: &ProjectId,
        event: &str,
        subject: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, ReleaseStoreError> {
        let done = sqlx::query(
            "INSERT INTO release_notifications (project_id, event, subject, sent_at_ms)
             VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(project.as_str())
        .bind(event)
        .bind(subject)
        .bind(now.timestamp_millis())
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Take back a claim whose message was not sent, so that it is tried
    /// again.
    pub async fn release_notification(
        &self,
        project: &ProjectId,
        event: &str,
        subject: &str,
    ) -> Result<(), ReleaseStoreError> {
        sqlx::query(
            "DELETE FROM release_notifications
             WHERE project_id = ? AND event = ? AND subject = ?",
        )
        .bind(project.as_str())
        .bind(event)
        .bind(subject)
        .execute(&self.pool)
        .await?;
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

    /// Every stored change list of `project`, by tag: what metrics are
    /// worked out from, in one query.
    pub async fn all_changes(
        &self,
        project: &ProjectId,
    ) -> Result<HashMap<String, StoredChanges>, ReleaseStoreError> {
        let rows = sqlx::query(
            "SELECT tag_name, head_sha, base_sha, truncated, changes_json
             FROM release_changes WHERE project_id = ?",
        )
        .bind(project.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let tag: String = row.try_get("tag_name")?;
                let stored = StoredChanges {
                    head_sha:  row.try_get("head_sha")?,
                    base_sha:  row.try_get("base_sha")?,
                    changes:   json_column(row, "release changes", &tag, "changes_json")?,
                    truncated: row.try_get("truncated")?,
                };
                Ok((tag, stored))
            })
            .collect()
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

/// Refuse a track promoted from one that is not there.
async fn require_promotes_from(
    transaction: &mut Transaction<'_, Sqlite>,
    track: &ReleaseTrack,
) -> Result<(), ReleaseStoreError> {
    let Some(from) = &track.promotes_from else {
        return Ok(());
    };
    match track_in(transaction, &track.project_id, from).await {
        Err(ReleaseStoreError::TrackNotFound { id }) => {
            Err(ReleaseValidationError::InvalidPromotesFrom { track: id }.into())
        }
        found => found.map(|_| ()),
    }
}

/// Make the default track one that is not, before another takes its place.
async fn demote_default(
    transaction: &mut Transaction<'_, Sqlite>,
    project: &ProjectId,
    now: DateTime<Utc>,
) -> Result<(), ReleaseStoreError> {
    let row = sqlx::query(select_tracks_sql!(
        "WHERE project_id = ? AND is_default = 1"
    ))
    .bind(project.as_str())
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let track = track_from_row(&row)?.demoted(now)?;
    sqlx::query(
        "UPDATE release_tracks SET is_default = 0, revision = ?, updated_at_ms = ?
         WHERE project_id = ? AND id = ?",
    )
    .bind(track.revision.as_str())
    .bind(now.timestamp_millis())
    .bind(project.as_str())
    .bind(track.id.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(())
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
    let refusal = record.refusal.as_ref();
    sqlx::query(
        r"
        UPDATE releases SET
            revision = ?, name = ?, version = ?, target_date = ?, tag_name = ?,
            base_tag = ?, head_sha = ?, run_id = ?, promoted_from = ?, cut_branch = ?,
            cancelled_at_ms = ?,
            cut_refused_at_ms = ?, cut_refusal_code = ?, cut_refusal = ?,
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
    .bind(cut.and_then(|cut| cut.promoted_from.as_ref()))
    .bind(cut.and_then(|cut| cut.branch.as_ref()))
    .bind(record.cancelled_at.map(|at| at.timestamp_millis()))
    .bind(refusal.map(|refusal| refusal.at.timestamp_millis()))
    .bind(refusal.map(|refusal| &refusal.code))
    .bind(refusal.map(|refusal| &refusal.detail))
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
        cadence: row.try_get("cadence")?,
        cut: parsed(&row.try_get::<String, _>("cut")?, RESOURCE, &id, "cut")?,
        promotes_from: row
            .try_get::<Option<String>, _>("promotes_from")?
            .map(|from| parsed(&from, RESOURCE, &id, "promotes_from"))
            .transpose()?,
        deploy_target: row.try_get("deploy_target")?,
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
            run_id:        parsed(&run_id, RESOURCE, &id, "run_id")?,
            tag_name:      row.try_get("tag_name")?,
            base_tag:      row.try_get("base_tag")?,
            head_sha:      row.try_get("head_sha")?,
            promoted_from: row.try_get("promoted_from")?,
            branch:        row.try_get("cut_branch")?,
        }),
    };
    let landing = match row.try_get::<Option<i64>, _>("landing_number")? {
        None => None,
        Some(number) => Some(LandingPullRequest {
            number: parsed(&number.to_string(), RESOURCE, &id, "landing_number")?,
            url:    row
                .try_get::<Option<String>, _>("landing_url")?
                .unwrap_or_default(),
        }),
    };
    let landed = match row.try_get::<Option<i64>, _>("landed_at_ms")? {
        None => None,
        Some(millis) => Some(Landed {
            at:     time_from_millis(millis, RESOURCE, &id, "landed_at_ms")?,
            method: parsed(
                &row.try_get::<Option<String>, _>("landed_level")?
                    .unwrap_or_else(|| "none".to_string()),
                RESOURCE,
                &id,
                "landed_level",
            )?,
        }),
    };
    let refusal = match row.try_get::<Option<i64>, _>("cut_refused_at_ms")? {
        None => None,
        Some(millis) => Some(CutRefusal {
            code:   row
                .try_get::<Option<String>, _>("cut_refusal_code")?
                .unwrap_or_default(),
            detail: row
                .try_get::<Option<String>, _>("cut_refusal")?
                .unwrap_or_default(),
            at:     time_from_millis(millis, RESOURCE, &id, "cut_refused_at_ms")?,
        }),
    };
    Ok(ReleaseRecord {
        refusal,
        landing,
        landed,
        settled_at: row
            .try_get::<Option<i64>, _>("settled_at_ms")?
            .map(|millis| time_from_millis(millis, RESOURCE, &id, "settled_at_ms"))
            .transpose()?,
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
