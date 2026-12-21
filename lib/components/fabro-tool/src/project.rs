//! The project tools, for people's coding agents only: list projects, read
//! one with its workflows and what needs a response, and start a workflow on
//! one. A project is named by its id or by its repository (`owner/name`, as
//! read from a checkout's Git remote).

use std::sync::Arc;

use fabro_api::types;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::common;
use super::common::{FabroToolBackend, RunSummaryResult, ToolError, ToolResult};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FabroProjectListParams {
    /// Only the project registered for this repository, as `owner/name`.
    pub repository: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FabroProjectGetParams {
    /// A project id, or the project's repository as `owner/name`.
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FabroProjectRunCreateParams {
    /// A project id, or the project's repository as `owner/name`.
    pub project:  String,
    /// A workflow slug from the project's catalog, such as `brief`.
    pub workflow: String,
    /// The request for the run: the workflow's `request` input.
    pub request:  Option<String>,
    /// Other values for the workflow's inputs, by name.
    pub inputs:   Option<Map<String, Value>>,
    /// A title for the run.
    pub title:    Option<String>,
    /// The branch the run works on; defaults to the project's default branch.
    pub branch:   Option<String>,
}

/// A project named by id or by repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectRef {
    Id(String),
    Repository(String),
}

impl ProjectRef {
    fn parse(value: &str) -> ToolResult<Self> {
        let value = value.trim();
        if value.is_empty() {
            return Err(ToolError::message("project is required"));
        }
        if value.contains('/') {
            let parts: Vec<&str> = value.split('/').collect();
            if parts.len() != 2 || parts.iter().any(|part| part.is_empty()) {
                return Err(ToolError::message(format!(
                    "`{value}` is neither a project id nor an owner/name repository"
                )));
            }
            Ok(Self::Repository(value.to_string()))
        } else {
            Ok(Self::Id(value.to_string()))
        }
    }
}

#[derive(Debug)]
pub struct ValidatedProjectList {
    pub repository: Option<String>,
}

impl TryFrom<FabroProjectListParams> for ValidatedProjectList {
    type Error = ToolError;

    fn try_from(params: FabroProjectListParams) -> Result<Self, Self::Error> {
        let repository = params
            .repository
            .map(|repository| repository.trim().to_string())
            .filter(|repository| !repository.is_empty());
        if let Some(repository) = &repository {
            if !matches!(ProjectRef::parse(repository)?, ProjectRef::Repository(_)) {
                return Err(ToolError::message("repository must be owner/name"));
            }
        }
        Ok(Self { repository })
    }
}

#[derive(Debug)]
pub struct ValidatedProjectGet {
    pub project: ProjectRef,
}

impl TryFrom<FabroProjectGetParams> for ValidatedProjectGet {
    type Error = ToolError;

    fn try_from(params: FabroProjectGetParams) -> Result<Self, Self::Error> {
        Ok(Self {
            project: ProjectRef::parse(&params.project)?,
        })
    }
}

#[derive(Debug)]
pub struct ValidatedProjectRunCreate {
    pub project: ProjectRef,
    pub request: types::CreateProjectRunRequest,
}

impl TryFrom<FabroProjectRunCreateParams> for ValidatedProjectRunCreate {
    type Error = ToolError;

    fn try_from(params: FabroProjectRunCreateParams) -> Result<Self, Self::Error> {
        let project = ProjectRef::parse(&params.project)?;
        let workflow = params.workflow.trim().to_string();
        if workflow.is_empty() {
            return Err(ToolError::message("workflow is required"));
        }
        let mut inputs = params.inputs.unwrap_or_default();
        if let Some(request) = params
            .request
            .map(|request| request.trim().to_string())
            .filter(|request| !request.is_empty())
        {
            inputs.insert("request".to_string(), Value::String(request));
        }
        let non_blank = |value: Option<String>| {
            value
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Ok(Self {
            project,
            request: types::CreateProjectRunRequest {
                workflow,
                inputs,
                goal: None,
                title: non_blank(params.title),
                branch: non_blank(params.branch),
                trigger: Some(types::ProjectRunTrigger::Mcp),
                planned_item: None,
            },
        })
    }
}

#[derive(Debug, Serialize)]
pub struct ProjectListResult {
    pub projects: Vec<types::Project>,
}

#[derive(Debug, Serialize)]
pub struct ProjectGetResult {
    pub project:         types::Project,
    /// The workflows on the default branch; `null` when they could not be
    /// read, with the reason in `workflows_error`.
    pub workflows:       Option<types::ProjectWorkflowCatalog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflows_error: Option<String>,
    /// Questions, approvals and recent failures that need a response.
    pub attention:       Vec<types::AttentionItem>,
}

#[derive(Debug, Serialize)]
pub struct ProjectRunCreateResult {
    pub project_id: String,
    pub run:        RunSummaryResult,
}

fn tool_error(err: &anyhow::Error) -> ToolError {
    ToolError::from_anyhow(err)
}

async fn resolve(
    backend: &dyn FabroToolBackend,
    project: &ProjectRef,
) -> ToolResult<types::Project> {
    match project {
        ProjectRef::Id(id) => backend
            .retrieve_project(id)
            .await
            .map_err(|err| tool_error(&err)),
        ProjectRef::Repository(repository) => backend
            .list_projects(Some(repository))
            .await
            .map_err(|err| tool_error(&err))?
            .into_iter()
            .next()
            .ok_or_else(|| {
                ToolError::message(format!(
                    "no Fabro project is registered for {repository}; list them with fabro_project_list"
                ))
            }),
    }
}

pub async fn list_projects(
    backend: Arc<dyn FabroToolBackend>,
    params: ValidatedProjectList,
) -> ToolResult<ProjectListResult> {
    let projects = backend
        .list_projects(params.repository.as_deref())
        .await
        .map_err(|err| tool_error(&err))?;
    Ok(ProjectListResult { projects })
}

pub fn list_projects_text(result: &ProjectListResult) -> String {
    match result.projects.len() {
        1 => "returned 1 Fabro project".to_string(),
        count => format!("returned {count} Fabro projects"),
    }
}

pub async fn get_project(
    backend: Arc<dyn FabroToolBackend>,
    params: ValidatedProjectGet,
) -> ToolResult<ProjectGetResult> {
    let project = resolve(backend.as_ref(), &params.project).await?;
    let id = project.id.to_string();
    let (workflows, workflows_error) = match backend.project_workflows(&id).await {
        Ok(catalog) => (Some(catalog), None),
        Err(err) => (None, Some(common::format_tool_error(&err))),
    };
    let attention = backend
        .project_attention(&id)
        .await
        .map_err(|err| tool_error(&err))?;
    Ok(ProjectGetResult {
        project,
        workflows,
        workflows_error,
        attention,
    })
}

pub fn get_project_text(result: &ProjectGetResult) -> String {
    format!(
        "returned Fabro project {} ({} item(s) need a response)",
        result.project.id,
        result.attention.len()
    )
}

pub async fn create_project_run(
    backend: Arc<dyn FabroToolBackend>,
    params: ValidatedProjectRunCreate,
) -> ToolResult<ProjectRunCreateResult> {
    let project = resolve(backend.as_ref(), &params.project).await?;
    let id = project.id.to_string();
    let run = backend
        .create_project_run(&id, params.request)
        .await
        .map_err(|err| tool_error(&err))?;
    Ok(ProjectRunCreateResult {
        project_id: id,
        run:        common::run_summary_result(&run),
    })
}

pub fn create_project_run_text(result: &ProjectRunCreateResult) -> String {
    format!(
        "started Fabro run {} on project {}",
        result.run.run_id, result.project_id
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use fabro_types::{Run, RunId, RunProjection};

    use super::*;

    fn project_json() -> types::Project {
        serde_json::from_value(serde_json::json!({
            "id": "web-app",
            "revision": "a".repeat(64),
            "name": "Web app",
            "repository": "acme/web-app",
            "default_branch": "main",
            "environment_id": "default",
            "settings": {},
            "created_by": { "kind": "system", "system_kind": "engine" },
            "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:00:00Z"
        }))
        .unwrap()
    }

    #[derive(Default)]
    struct FakeProjects {
        listed_for: Mutex<Vec<Option<String>>>,
    }

    #[async_trait]
    impl FabroToolBackend for FakeProjects {
        async fn list_projects(
            &self,
            repository: Option<&str>,
        ) -> anyhow::Result<Vec<types::Project>> {
            self.listed_for
                .lock()
                .unwrap()
                .push(repository.map(str::to_string));
            Ok(match repository {
                Some("acme/web-app") | None => vec![project_json()],
                Some(_) => Vec::new(),
            })
        }

        async fn project_workflows(
            &self,
            _id: &str,
        ) -> anyhow::Result<types::ProjectWorkflowCatalog> {
            anyhow::bail!("GitHub could not be reached")
        }

        async fn project_attention(&self, id: &str) -> anyhow::Result<Vec<types::AttentionItem>> {
            assert_eq!(id, "web-app");
            Ok(Vec::new())
        }

        async fn create_run_from_intent(
            &self,
            _intent: fabro_types::RunIntent,
        ) -> anyhow::Result<RunId> {
            unreachable!()
        }

        async fn resolve_run(&self, _selector: &str) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn retrieve_run(&self, _run_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn start_run(&self, _run_id: &RunId, _resume: bool) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn approve_run(&self, _run_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn deny_run(&self, _run_id: &RunId, _reason: Option<String>) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn cancel_run(&self, _run_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn interrupt_run(&self, _run_id: &RunId) -> anyhow::Result<()> {
            unreachable!()
        }

        async fn steer_run(
            &self,
            _run_id: &RunId,
            _text: String,
            _interrupt: bool,
        ) -> anyhow::Result<()> {
            unreachable!()
        }

        async fn archive_run(&self, _run_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn unarchive_run(&self, _run_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn list_store_runs(&self) -> anyhow::Result<Vec<Run>> {
            unreachable!()
        }

        async fn list_store_runs_by_parent(&self, _parent_id: RunId) -> anyhow::Result<Vec<Run>> {
            unreachable!()
        }

        async fn link_run_parent(
            &self,
            _child_id: &RunId,
            _parent_id: &RunId,
        ) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn unlink_run_parent(&self, _child_id: &RunId) -> anyhow::Result<Run> {
            unreachable!()
        }

        async fn get_run_state(&self, _run_id: &RunId) -> anyhow::Result<RunProjection> {
            unreachable!()
        }

        async fn list_run_stream(
            &self,
            _run_id: &RunId,
            _after: u64,
            _limit: Option<usize>,
        ) -> anyhow::Result<Vec<fabro_types::RunStreamItem>> {
            unreachable!()
        }

        async fn list_run_questions(
            &self,
            _run_id: &RunId,
        ) -> anyhow::Result<Vec<types::ApiQuestion>> {
            unreachable!()
        }

        async fn submit_run_answer(
            &self,
            _run_id: &RunId,
            _question_id: &str,
            _body: types::SubmitAnswerRequest,
        ) -> anyhow::Result<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn a_project_is_found_by_repository_even_when_its_workflows_cannot_be_read() {
        let backend = Arc::new(FakeProjects::default());
        let result = get_project(
            Arc::clone(&backend) as Arc<dyn FabroToolBackend>,
            ValidatedProjectGet::try_from(FabroProjectGetParams {
                project: "acme/web-app".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(result.project.id.to_string(), "web-app");
        assert!(result.workflows.is_none());
        assert!(
            result
                .workflows_error
                .as_deref()
                .is_some_and(|error| error.contains("GitHub could not be reached"))
        );
        assert_eq!(backend.listed_for.lock().unwrap().as_slice(), &[Some(
            "acme/web-app".to_string()
        )]);
        assert!(get_project_text(&result).contains("web-app"));
    }

    #[tokio::test]
    async fn an_unregistered_repository_says_how_to_find_projects() {
        let error = get_project(
            Arc::new(FakeProjects::default()),
            ValidatedProjectGet::try_from(FabroProjectGetParams {
                project: "acme/other".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .as_str()
                .contains("no Fabro project is registered for acme/other")
        );
        assert!(error.as_str().contains("fabro_project_list"));
    }

    #[test]
    fn a_project_is_an_id_or_an_owner_name_repository() {
        assert_eq!(
            ProjectRef::parse(" web-app ").unwrap(),
            ProjectRef::Id("web-app".to_string())
        );
        assert_eq!(
            ProjectRef::parse("acme/web-app").unwrap(),
            ProjectRef::Repository("acme/web-app".to_string())
        );
        assert!(ProjectRef::parse("acme/").is_err());
        assert!(ProjectRef::parse("a/b/c").is_err());
        assert!(ProjectRef::parse("  ").is_err());
    }

    #[test]
    fn a_run_request_becomes_the_request_input_and_is_marked_mcp() {
        let validated = ValidatedProjectRunCreate::try_from(FabroProjectRunCreateParams {
            project:  "acme/web-app".to_string(),
            workflow: " brief ".to_string(),
            request:  Some(" why is login slow? ".to_string()),
            inputs:   None,
            title:    Some("  ".to_string()),
            branch:   None,
        })
        .unwrap();
        assert_eq!(validated.request.workflow, "brief");
        assert_eq!(
            validated.request.inputs.get("request"),
            Some(&Value::String("why is login slow?".to_string()))
        );
        assert_eq!(validated.request.title, None);
        assert_eq!(
            validated.request.trigger,
            Some(types::ProjectRunTrigger::Mcp)
        );
        assert!(
            ValidatedProjectRunCreate::try_from(FabroProjectRunCreateParams {
                project:  "web-app".to_string(),
                workflow: " ".to_string(),
                request:  None,
                inputs:   None,
                title:    None,
                branch:   None,
            })
            .is_err()
        );
    }

    #[test]
    fn listing_by_repository_needs_owner_and_name() {
        assert!(
            ValidatedProjectList::try_from(FabroProjectListParams {
                repository: Some("web-app".to_string()),
            })
            .is_err()
        );
        let all = ValidatedProjectList::try_from(FabroProjectListParams {
            repository: Some(" ".to_string()),
        })
        .unwrap();
        assert_eq!(all.repository, None);
    }
}
