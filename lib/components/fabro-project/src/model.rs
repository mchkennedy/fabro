use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use fabro_types::{ActingUser, GitHubRepositorySlug, Principal, is_valid_git_branch_name};
use serde::{Deserialize, Serialize};

use crate::{ProjectId, ProjectRevision, ProjectStoreError, ProjectValidationError};

/// The only settings version this server reads and writes.
pub const PROJECT_SETTINGS_VERSION: u32 = 1;

/// The highest `max_active_triggered_runs` a project may set.
pub const MAX_ACTIVE_TRIGGERED_RUNS_LIMIT: u32 = 20;

/// A GitHub repository a team tracks on this server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id:             ProjectId,
    pub revision:       ProjectRevision,
    pub name:           String,
    /// GitHub `owner/name`, lowercase.
    pub repository:     String,
    pub default_branch: String,
    /// The Docker or Daytona environment the project's runs use.
    pub environment_id: String,
    pub settings:       ProjectSettings,
    /// The user its GitHub-started runs act for when the sender is not a
    /// Fabro user. Not part of the revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as:         Option<ActingUser>,
    pub created_by:     Principal,
    pub created_at:     DateTime<Utc>,
    pub updated_at:     DateTime<Utc>,
}

/// What a project's integrations may do. Every field has a default, so a
/// partial document fills in the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProjectSettings {
    pub version:           u32,
    /// The workflows GitHub comments, labels and Slack may start.
    pub trigger_workflows: Vec<String>,
    pub github:            GithubProjectSettings,
    pub slack:             SlackProjectSettings,
    pub release:           ReleaseProjectSettings,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version:           PROJECT_SETTINGS_VERSION,
            trigger_workflows: vec!["brief".to_string(), "explore".to_string()],
            github:            GithubProjectSettings::default(),
            slack:             SlackProjectSettings::default(),
            release:           ReleaseProjectSettings::default(),
        }
    }
}

/// What is the same for every release track of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReleaseProjectSettings {
    pub planning: PlanningProjectSettings,
}

/// Where a project's planned items come from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlanningProjectSettings {
    pub provider: PlanningProviderKind,
}

/// The planning providers this server has.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PlanningProviderKind {
    /// Items kept in Fabro's own database.
    #[default]
    Fabro,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GithubProjectSettings {
    /// Start workflows from `/fabro <workflow>` issue and pull request
    /// comments.
    pub comment_commands:          bool,
    /// Start workflows when an issue is labeled `fabro:<workflow>`.
    pub label_triggers:            bool,
    /// The most runs GitHub triggers may have active at once.
    pub max_active_triggered_runs: u32,
}

impl Default for GithubProjectSettings {
    fn default() -> Self {
        Self {
            comment_commands:          true,
            label_triggers:            false,
            max_active_triggered_runs: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SlackProjectSettings {
    /// The Slack channel bound to the project, such as `C0123`.
    pub channel_id:   Option<String>,
    /// The channel's name, for display only.
    pub channel_name: Option<String>,
    /// Whether members of the bound channel may start workflows.
    pub allow_start:  bool,
    /// The run and release events posted to the channel.
    pub notify:       Vec<ProjectNotifyEvent>,
}

impl Default for SlackProjectSettings {
    fn default() -> Self {
        Self {
            channel_id:   None,
            channel_name: None,
            allow_start:  true,
            notify:       vec![
                ProjectNotifyEvent::RunCompleted,
                ProjectNotifyEvent::RunFailed,
            ],
        }
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
pub enum ProjectNotifyEvent {
    #[serde(rename = "run.started")]
    #[strum(serialize = "run.started")]
    RunStarted,
    #[serde(rename = "run.completed")]
    #[strum(serialize = "run.completed")]
    RunCompleted,
    #[serde(rename = "run.failed")]
    #[strum(serialize = "run.failed")]
    RunFailed,
    #[serde(rename = "release.waiting")]
    #[strum(serialize = "release.waiting")]
    ReleaseWaiting,
    #[serde(rename = "release.published")]
    #[strum(serialize = "release.published")]
    ReleasePublished,
    #[serde(rename = "release.deployed")]
    #[strum(serialize = "release.deployed")]
    ReleaseDeployed,
    #[serde(rename = "release.failed")]
    #[strum(serialize = "release.failed")]
    ReleaseFailed,
    #[serde(rename = "release.rolled_back")]
    #[strum(serialize = "release.rolled_back")]
    ReleaseRolledBack,
}

impl ProjectNotifyEvent {
    /// Whether it is about a release and not about a run.
    #[must_use]
    pub fn is_of_release(self) -> bool {
        match self {
            Self::RunStarted | Self::RunCompleted | Self::RunFailed => false,
            Self::ReleaseWaiting
            | Self::ReleasePublished
            | Self::ReleaseDeployed
            | Self::ReleaseFailed
            | Self::ReleaseRolledBack => true,
        }
    }
}

/// The body of a project create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDraft {
    /// Defaults to a slug of the repository name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id:             Option<ProjectId>,
    /// Defaults to the repository name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name:           Option<String>,
    pub repository:     String,
    pub default_branch: String,
    pub environment_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings:       Option<ProjectSettings>,
}

/// The body of a project replace. The repository cannot change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectReplace {
    pub name:           String,
    pub default_branch: String,
    pub environment_id: String,
    pub settings:       ProjectSettings,
}

/// The editable fields hashed into the revision.
#[derive(Serialize)]
struct RevisionContent<'a> {
    name:           &'a str,
    repository:     &'a str,
    default_branch: &'a str,
    environment_id: &'a str,
    settings:       &'a ProjectSettings,
}

/// The validated fields of a project, before the store stamps it.
#[derive(Debug, Clone)]
pub(crate) struct ValidatedProject {
    pub(crate) id:             ProjectId,
    pub(crate) name:           String,
    pub(crate) repository:     String,
    pub(crate) default_branch: String,
    pub(crate) environment_id: String,
    pub(crate) settings:       ProjectSettings,
}

impl ValidatedProject {
    pub(crate) fn from_draft(draft: ProjectDraft) -> Result<Self, ProjectValidationError> {
        let repository = canonical_repository(&draft.repository)?;
        let id = match draft.id {
            Some(id) => id,
            None => default_project_id(&repository),
        };
        let name = draft
            .name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                // The repository's name as submitted, keeping its letter case.
                let submitted = draft.repository.trim();
                submitted
                    .split_once('/')
                    .map_or(submitted, |(_, name)| name)
                    .to_string()
            });
        Self::validate(
            id,
            &name,
            repository,
            draft.default_branch,
            &draft.environment_id,
            draft.settings.unwrap_or_default(),
        )
    }

    pub(crate) fn from_replace(
        id: ProjectId,
        repository: String,
        replace: ProjectReplace,
    ) -> Result<Self, ProjectValidationError> {
        Self::validate(
            id,
            &replace.name,
            repository,
            replace.default_branch,
            &replace.environment_id,
            replace.settings,
        )
    }

    fn validate(
        id: ProjectId,
        name: &str,
        repository: String,
        default_branch: String,
        environment_id: &str,
        settings: ProjectSettings,
    ) -> Result<Self, ProjectValidationError> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(ProjectValidationError::EmptyName);
        }
        if !is_valid_git_branch_name(&default_branch) {
            return Err(ProjectValidationError::InvalidDefaultBranch {
                value: default_branch,
            });
        }
        let environment_id = environment_id.trim().to_string();
        if environment_id.is_empty() {
            return Err(ProjectValidationError::MissingEnvironment);
        }
        Ok(Self {
            id,
            name,
            repository,
            default_branch,
            environment_id,
            settings: normalize_settings(settings)?,
        })
    }

    pub(crate) fn revision(&self) -> Result<ProjectRevision, ProjectStoreError> {
        let bytes = serde_json::to_vec(&RevisionContent {
            name:           &self.name,
            repository:     &self.repository,
            default_branch: &self.default_branch,
            environment_id: &self.environment_id,
            settings:       &self.settings,
        })
        .map_err(|source| ProjectStoreError::Serialize { source })?;
        Ok(ProjectRevision::from_bytes(&bytes))
    }
}

/// Validate a GitHub `owner/name` and return it lowercase, the form the store
/// keys projects by.
pub fn canonical_repository(value: &str) -> Result<String, ProjectValidationError> {
    let trimmed = value.trim();
    GitHubRepositorySlug::try_new(trimmed)
        .map(|slug| slug.to_string().to_ascii_lowercase())
        .ok_or_else(|| ProjectValidationError::InvalidRepository {
            value: value.to_string(),
        })
}

/// A project id made from the repository's name: lowercase, with every run
/// of other characters folded to one `-`.
#[must_use]
pub fn default_project_id(repository: &str) -> ProjectId {
    let name = repository
        .split_once('/')
        .map_or(repository, |(_, name)| name);
    let mut slug = String::with_capacity(name.len());
    for character in name.chars() {
        let character = character.to_ascii_lowercase();
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            slug.push(character);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(63).collect();
    let slug = slug.trim_end_matches('-');
    ProjectId::new(if slug.is_empty() { "project" } else { slug })
        .expect("a folded repository name is a valid project id")
}

/// Whether `value` names a workflow directory under `.fabro/workflows`.
#[must_use]
pub fn is_valid_workflow_slug(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && value.len() <= 100
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn normalize_settings(
    mut settings: ProjectSettings,
) -> Result<ProjectSettings, ProjectValidationError> {
    if settings.version != PROJECT_SETTINGS_VERSION {
        return Err(ProjectValidationError::UnsupportedSettingsVersion {
            version: settings.version,
        });
    }
    let mut seen = BTreeSet::new();
    let mut workflows = Vec::with_capacity(settings.trigger_workflows.len());
    for workflow in settings.trigger_workflows {
        let workflow = workflow.trim().to_string();
        if !is_valid_workflow_slug(&workflow) {
            return Err(ProjectValidationError::InvalidTriggerWorkflow { value: workflow });
        }
        if seen.insert(workflow.clone()) {
            workflows.push(workflow);
        }
    }
    settings.trigger_workflows = workflows;

    let cap = settings.github.max_active_triggered_runs;
    if cap == 0 || cap > MAX_ACTIVE_TRIGGERED_RUNS_LIMIT {
        return Err(ProjectValidationError::InvalidActiveRunCap {
            max: MAX_ACTIVE_TRIGGERED_RUNS_LIMIT,
        });
    }

    settings.slack.channel_id = settings
        .slack
        .channel_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    if let Some(channel_id) = &settings.slack.channel_id {
        if !is_slack_channel_id(channel_id) {
            return Err(ProjectValidationError::InvalidSlackChannel {
                value: channel_id.clone(),
            });
        }
    }
    settings.slack.channel_name = settings
        .slack
        .channel_name
        .map(|name| name.trim().trim_start_matches('#').to_string())
        .filter(|name| !name.is_empty());
    if settings.slack.channel_id.is_none() {
        settings.slack.channel_name = None;
    }
    settings.slack.notify.sort();
    settings.slack.notify.dedup();
    Ok(settings)
}

/// Whether `value` looks like a Slack channel id, such as `C0123ABCD`.
#[must_use]
pub fn is_slack_channel_id(value: &str) -> bool {
    (2..=24).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{
        ProjectDraft, ProjectSettings, ValidatedProject, canonical_repository, default_project_id,
    };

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

    #[test]
    fn repository_is_lowercased_and_validated() {
        assert_eq!(canonical_repository("Acme/App").unwrap(), "acme/app");
        assert!(canonical_repository("https://github.com/acme/app").is_err());
        assert!(canonical_repository("acme").is_err());
    }

    #[test]
    fn default_id_and_name_come_from_the_repository() {
        assert_eq!(default_project_id("acme/My_App.rs").as_str(), "my-app-rs");
        assert_eq!(default_project_id("acme/___").as_str(), "project");
        let project = ValidatedProject::from_draft(draft("Acme/Web-App")).unwrap();
        assert_eq!(project.id.as_str(), "web-app");
        assert_eq!(project.name, "Web-App");
        assert_eq!(project.repository, "acme/web-app");
    }

    #[test]
    fn partial_settings_fill_in_defaults() {
        let settings: ProjectSettings =
            serde_json::from_value(serde_json::json!({ "github": { "label_triggers": true } }))
                .unwrap();
        assert!(settings.github.label_triggers);
        assert!(settings.github.comment_commands);
        assert_eq!(settings.trigger_workflows, ["brief", "explore"]);
        assert!(
            serde_json::from_value::<ProjectSettings>(serde_json::json!({ "unknown": 1 })).is_err()
        );
    }

    #[test]
    fn settings_are_validated() {
        let mut bad = draft("acme/app");
        bad.settings = Some(ProjectSettings {
            trigger_workflows: vec!["../escape".to_string()],
            ..ProjectSettings::default()
        });
        assert!(ValidatedProject::from_draft(bad).is_err());

        let mut cap = draft("acme/app");
        let mut settings = ProjectSettings::default();
        settings.github.max_active_triggered_runs = 0;
        cap.settings = Some(settings);
        assert!(ValidatedProject::from_draft(cap).is_err());

        let mut channel = draft("acme/app");
        let mut settings = ProjectSettings::default();
        settings.slack.channel_id = Some("#general".to_string());
        channel.settings = Some(settings);
        assert!(ValidatedProject::from_draft(channel).is_err());
    }
}
