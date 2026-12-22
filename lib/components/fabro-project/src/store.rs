use std::str::FromStr as _;

use chrono::{DateTime, SubsecRound, Utc};
use fabro_db::DbPool;
use fabro_types::auth::IdpIdentity;
use fabro_types::{ActingUser, Principal};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, Sqlite, Transaction};

use crate::model::ValidatedProject;
use crate::{
    Project, ProjectDraft, ProjectId, ProjectReplace, ProjectRevision, ProjectSettings,
    ProjectStoreError, canonical_repository,
};

/// The project projection with a suffix. A macro rather than a `const`
/// because sqlx requires `&'static str` SQL.
macro_rules! select_projects_sql {
    ($suffix:expr) => {
        concat!(
            "SELECT id, revision, name, repository, default_branch, environment_id,
                    settings_json, created_by, created_at_ms, updated_at_ms,
                    run_as_issuer, run_as_subject, run_as_login
             FROM projects ",
            $suffix
        )
    };
}

/// The projects registered with this server, in SQLite.
#[derive(Clone)]
pub struct ProjectStore {
    pool: DbPool,
}

impl std::fmt::Debug for ProjectStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectStore").finish_non_exhaustive()
    }
}

impl ProjectStore {
    #[must_use]
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Every project, by name.
    pub async fn list(&self) -> Result<Vec<Project>, ProjectStoreError> {
        let rows = sqlx::query(select_projects_sql!("ORDER BY name COLLATE NOCASE, id"))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(project_from_row).collect()
    }

    pub async fn get(&self, id: &ProjectId) -> Result<Option<Project>, ProjectStoreError> {
        let row = sqlx::query(select_projects_sql!("WHERE id = ?"))
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(project_from_row).transpose()
    }

    /// The project for a GitHub `owner/name`, in any letter case. A value
    /// that is not a repository slug finds nothing.
    pub async fn get_by_repository(
        &self,
        repository: &str,
    ) -> Result<Option<Project>, ProjectStoreError> {
        let Ok(repository) = canonical_repository(repository) else {
            return Ok(None);
        };
        let row = sqlx::query(select_projects_sql!("WHERE repository = ?"))
            .bind(repository)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(project_from_row).transpose()
    }

    pub async fn create(
        &self,
        draft: ProjectDraft,
        created_by: Principal,
        now: DateTime<Utc>,
    ) -> Result<Project, ProjectStoreError> {
        // Stored to the millisecond, so returned the same way.
        let now = now.trunc_subsecs(3);
        let validated = ValidatedProject::from_draft(draft)?;
        let revision = validated.revision()?;
        let project = Project {
            id: validated.id,
            revision,
            name: validated.name,
            repository: validated.repository,
            default_branch: validated.default_branch,
            environment_id: validated.environment_id,
            settings: validated.settings,
            run_as: None,
            created_by,
            created_at: now,
            updated_at: now,
        };
        let settings_json = settings_json(&project.settings)?;
        let created_by_json = serde_json::to_string(&project.created_by)
            .map_err(|source| ProjectStoreError::Serialize { source })?;

        let mut transaction = self.pool.begin().await?;
        let taken = sqlx::query("SELECT 1 FROM projects WHERE repository = ?")
            .bind(&project.repository)
            .fetch_optional(&mut *transaction)
            .await?;
        if taken.is_some() {
            return Err(ProjectStoreError::RepositoryTaken {
                repository: project.repository,
            });
        }
        let result = sqlx::query(
            r"
            INSERT INTO projects (
                id, revision, name, repository, default_branch, environment_id,
                settings_json, created_by, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO NOTHING
            ",
        )
        .bind(project.id.as_str())
        .bind(project.revision.as_str())
        .bind(&project.name)
        .bind(&project.repository)
        .bind(&project.default_branch)
        .bind(&project.environment_id)
        .bind(settings_json)
        .bind(created_by_json)
        .bind(now.timestamp_millis())
        .bind(now.timestamp_millis())
        .execute(&mut *transaction)
        .await
        .map_err(|err| repository_conflict(err, &project.repository))?;
        if result.rows_affected() == 0 {
            return Err(ProjectStoreError::AlreadyExists { id: project.id });
        }
        transaction.commit().await?;
        Ok(project)
    }

    /// Replace a project's definition as `editor`. When anyone but the
    /// run-as user changes the GitHub trigger settings, the run-as user is
    /// cleared: nobody can widen what starts runs on someone else's account.
    pub async fn replace(
        &self,
        id: &ProjectId,
        expected: &ProjectRevision,
        replace: ProjectReplace,
        editor: Option<&IdpIdentity>,
        now: DateTime<Utc>,
    ) -> Result<Project, ProjectStoreError> {
        let now = now.trunc_subsecs(3);
        let mut transaction = self.pool.begin().await?;
        let Some(current) = load_in(&mut transaction, id).await? else {
            return Err(ProjectStoreError::NotFound { id: id.clone() });
        };
        if &current.revision != expected {
            return Err(ProjectStoreError::StaleRevision {
                id:       id.clone(),
                expected: expected.clone(),
                actual:   current.revision,
            });
        }
        let validated =
            ValidatedProject::from_replace(id.clone(), current.repository.clone(), replace)?;
        let revision = validated.revision()?;
        let triggers_changed = current.settings.github != validated.settings.github
            || current.settings.trigger_workflows != validated.settings.trigger_workflows;
        let editor_is_run_as = current
            .run_as
            .as_ref()
            .is_some_and(|run_as| Some(&run_as.identity) == editor);
        let run_as = if triggers_changed && !editor_is_run_as {
            None
        } else {
            current.run_as.clone()
        };
        let result = sqlx::query(
            r"
            UPDATE projects SET
                revision = ?, name = ?, default_branch = ?, environment_id = ?,
                settings_json = ?, updated_at_ms = ?,
                run_as_issuer = ?, run_as_subject = ?, run_as_login = ?
            WHERE id = ? AND revision = ?
            ",
        )
        .bind(revision.as_str())
        .bind(&validated.name)
        .bind(&validated.default_branch)
        .bind(&validated.environment_id)
        .bind(settings_json(&validated.settings)?)
        .bind(now.timestamp_millis())
        .bind(run_as.as_ref().map(|user| user.identity.issuer()))
        .bind(run_as.as_ref().map(|user| user.identity.subject()))
        .bind(run_as.as_ref().map(|user| user.login.as_str()))
        .bind(id.as_str())
        .bind(expected.as_str())
        .execute(&mut *transaction)
        .await?;
        if result.rows_affected() == 0 {
            return Err(ProjectStoreError::StaleRevision {
                id:       id.clone(),
                expected: expected.clone(),
                actual:   current.revision,
            });
        }
        transaction.commit().await?;
        Ok(Project {
            id: id.clone(),
            revision,
            name: validated.name,
            repository: current.repository,
            default_branch: validated.default_branch,
            environment_id: validated.environment_id,
            settings: validated.settings,
            run_as,
            created_by: current.created_by,
            created_at: current.created_at,
            updated_at: now,
        })
    }

    /// Set or clear the user the project's GitHub-started runs act for when
    /// the sender is not a Fabro user. Not an edit: the revision does not
    /// change.
    pub async fn set_run_as(
        &self,
        id: &ProjectId,
        run_as: Option<&ActingUser>,
    ) -> Result<Project, ProjectStoreError> {
        let result = sqlx::query(
            "UPDATE projects SET run_as_issuer = ?, run_as_subject = ?, run_as_login = ? \
             WHERE id = ?",
        )
        .bind(run_as.map(|user| user.identity.issuer()))
        .bind(run_as.map(|user| user.identity.subject()))
        .bind(run_as.map(|user| user.login.as_str()))
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(ProjectStoreError::NotFound { id: id.clone() });
        }
        self.get(id)
            .await?
            .ok_or_else(|| ProjectStoreError::NotFound { id: id.clone() })
    }

    /// Delete a project's record. The project's rows in the trigger, cursor
    /// and thread tables go with it (`ON DELETE CASCADE`); its runs and its
    /// repository are untouched.
    pub async fn delete(
        &self,
        id: &ProjectId,
        expected: &ProjectRevision,
    ) -> Result<(), ProjectStoreError> {
        let mut transaction = self.pool.begin().await?;
        let result = sqlx::query("DELETE FROM projects WHERE id = ? AND revision = ?")
            .bind(id.as_str())
            .bind(expected.as_str())
            .execute(&mut *transaction)
            .await?;
        if result.rows_affected() == 0 {
            return match load_in(&mut transaction, id).await? {
                None => Err(ProjectStoreError::NotFound { id: id.clone() }),
                Some(current) => Err(ProjectStoreError::StaleRevision {
                    id:       id.clone(),
                    expected: expected.clone(),
                    actual:   current.revision,
                }),
            };
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Whether any project runs in `environment_id`.
    pub async fn references_environment(
        &self,
        environment_id: &str,
    ) -> Result<bool, ProjectStoreError> {
        let row = sqlx::query("SELECT 1 FROM projects WHERE environment_id = ? LIMIT 1")
            .bind(environment_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }
}

async fn load_in(
    transaction: &mut Transaction<'_, Sqlite>,
    id: &ProjectId,
) -> Result<Option<Project>, ProjectStoreError> {
    let row = sqlx::query(select_projects_sql!("WHERE id = ?"))
        .bind(id.as_str())
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(project_from_row).transpose()
}

fn settings_json(settings: &ProjectSettings) -> Result<String, ProjectStoreError> {
    serde_json::to_string(settings).map_err(|source| ProjectStoreError::Serialize { source })
}

/// A unique violation on `repository` that slipped past the pre-check (a
/// concurrent create) reads as the repository being taken.
fn repository_conflict(err: sqlx::Error, repository: &str) -> ProjectStoreError {
    if let sqlx::Error::Database(database) = &err {
        if database.is_unique_violation() && database.message().contains("projects.repository") {
            return ProjectStoreError::RepositoryTaken {
                repository: repository.to_string(),
            };
        }
    }
    ProjectStoreError::Db { source: err }
}

fn project_from_row(row: &SqliteRow) -> Result<Project, ProjectStoreError> {
    let id_value: String = row.try_get("id")?;
    let id = ProjectId::new(id_value.clone()).map_err(|source| ProjectStoreError::StoredId {
        value: id_value,
        source,
    })?;
    let revision =
        ProjectRevision::from_str(&row.try_get::<String, _>("revision")?).map_err(|source| {
            ProjectStoreError::StoredRevision {
                id: id.clone(),
                source,
            }
        })?;
    let settings =
        serde_json::from_str(&row.try_get::<String, _>("settings_json")?).map_err(|source| {
            ProjectStoreError::StoredJson {
                id: id.clone(),
                field: "settings",
                source,
            }
        })?;
    let created_by =
        serde_json::from_str(&row.try_get::<String, _>("created_by")?).map_err(|source| {
            ProjectStoreError::StoredJson {
                id: id.clone(),
                field: "created_by",
                source,
            }
        })?;
    let timestamp = |column: &str| -> Result<DateTime<Utc>, ProjectStoreError> {
        let millis: i64 = row.try_get(column)?;
        DateTime::from_timestamp_millis(millis)
            .ok_or_else(|| ProjectStoreError::StoredTimestamp { id: id.clone() })
    };
    Ok(Project {
        revision,
        name: row.try_get("name")?,
        repository: row.try_get("repository")?,
        default_branch: row.try_get("default_branch")?,
        environment_id: row.try_get("environment_id")?,
        settings,
        run_as: run_as_from_columns(
            row.try_get("run_as_issuer")?,
            row.try_get("run_as_subject")?,
            row.try_get("run_as_login")?,
        ),
        created_by,
        created_at: timestamp("created_at_ms")?,
        updated_at: timestamp("updated_at_ms")?,
        id,
    })
}

/// The run-as user stored in three columns, when all three are set.
fn run_as_from_columns(
    issuer: Option<String>,
    subject: Option<String>,
    login: Option<String>,
) -> Option<ActingUser> {
    let identity = IdpIdentity::new(issuer?, subject?).ok()?;
    Some(ActingUser::new(identity, login?))
}
