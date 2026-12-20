//! A project's workflow catalog: the workflows under `.fabro/workflows` at
//! the head of its default branch, with each one's description and inputs.
//!
//! The catalog is read from a checkout the caller prepares. Required inputs
//! come from the same check that raises the unbound-input diagnostic at
//! create: an input the workflow reads that no default binds.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fabro_api::types::{
    ProjectWorkflow, ProjectWorkflowCatalog, ProjectWorkflowInput, ProjectWorkflowSetup,
};
use fabro_project::ProjectId;

use crate::{manifest_validation, run_intent};

/// Petri's code for an input a template reads that nothing binds.
const UNBOUND_INPUT_RULE: &str = "unsupported.template.unbound_input";

/// How long a cached catalog is served without looking at the branch again.
const FRESH_FOR: Duration = Duration::from_mins(1);

/// The workflows at the root of a checkout, sorted by slug, and whether the
/// checkout has a `.fabro/workflows` directory at all. Blocking: callers run
/// it on a blocking thread.
#[expect(
    clippy::disallowed_methods,
    reason = "the catalog is read on a blocking thread, as the workflow collector is"
)]
pub(crate) fn read_catalog(checkout: &Path) -> (ProjectWorkflowSetup, Vec<ProjectWorkflow>) {
    let root = checkout.join(".fabro").join("workflows");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return (ProjectWorkflowSetup::NotSetUp, Vec::new());
    };
    let mut slugs = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('_') && fabro_project::is_valid_workflow_slug(name))
        .filter(|name| root.join(name).join("workflow.toml").is_file())
        .collect::<Vec<_>>();
    slugs.sort();
    let workflows = slugs
        .into_iter()
        .map(|slug| describe(checkout, slug))
        .collect();
    (ProjectWorkflowSetup::Ready, workflows)
}

/// One workflow's entry. A workflow that cannot be packaged is still listed,
/// with no description or inputs, so the catalog shows it; starting it then
/// fails with the packaging error.
fn describe(checkout: &Path, slug: String) -> ProjectWorkflow {
    let closure = match fabro_manifest::collect_workflow_versions(Path::new(&slug), checkout) {
        Ok(closure) => closure,
        Err(err) => {
            tracing::warn!(workflow = %slug, error = %err, "Reading a project workflow failed");
            return ProjectWorkflow {
                slug,
                description: None,
                inputs: Vec::new(),
                pull_request: None,
            };
        }
    };
    let layer = run_intent::lower_collected_workflow_closure(&closure)
        .ok()
        .and_then(|lowered| lowered.workflow_layer);
    let declared_description = layer
        .as_ref()
        .and_then(|layer| layer.workflow.as_ref())
        .and_then(|workflow| workflow.description.clone())
        .filter(|text| !text.trim().is_empty());
    let defaults = layer
        .as_ref()
        .and_then(|layer| layer.run.as_ref())
        .and_then(|run| run.inputs.clone())
        .unwrap_or_default();

    let checked = manifest_validation::validate_collected_workflow(&closure, None, &HashMap::new());
    let (goal, unbound) = match checked {
        Ok(response) => {
            let unbound = response
                .workflow
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.rule == UNBOUND_INPUT_RULE)
                .flat_map(|diagnostic| input_names(&diagnostic.message))
                .collect::<Vec<_>>();
            (Some(response.workflow.goal), unbound)
        }
        Err(err) => {
            tracing::warn!(workflow = %slug, error = %err, "Checking a project workflow failed");
            (None, Vec::new())
        }
    };
    let description = declared_description.or_else(|| {
        goal.filter(|goal| !goal.trim().is_empty() && !goal.contains("{{") && !goal.contains("{%"))
    });

    let mut inputs: BTreeMap<String, ProjectWorkflowInput> = BTreeMap::new();
    for (name, value) in defaults {
        let default = serde_json::to_value(&value).unwrap_or(serde_json::Value::Null);
        inputs.insert(name.clone(), ProjectWorkflowInput {
            name,
            default,
            required: false,
        });
    }
    for name in unbound {
        inputs
            .entry(name.clone())
            .or_insert_with(|| ProjectWorkflowInput {
                name,
                default: serde_json::Value::Null,
                required: true,
            });
    }
    ProjectWorkflow {
        slug,
        description,
        inputs: inputs.into_values().collect(),
        // The resolved `[run.pull_request]` needs the server and project
        // layers a run's settings are built from; until the catalog resolves
        // them, it names none.
        pull_request: None,
    }
}

/// The input names a diagnostic message quotes as `{{ inputs.<name> }}`.
fn input_names(message: &str) -> Vec<String> {
    const OPEN: &str = "{{ inputs.";
    let mut names = Vec::new();
    let mut rest = message;
    while let Some(start) = rest.find(OPEN) {
        rest = &rest[start + OPEN.len()..];
        let name: String = rest
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
            .collect();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The input names in `catalog`'s `workflow` that are required and absent or
/// null in `inputs`.
pub(crate) fn missing_inputs(
    workflow: &ProjectWorkflow,
    inputs: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    workflow
        .inputs
        .iter()
        .filter(|input| input.required)
        .filter(|input| {
            inputs
                .get(&input.name)
                .is_none_or(serde_json::Value::is_null)
        })
        .map(|input| input.name.clone())
        .collect()
}

struct CachedCatalog {
    catalog: ProjectWorkflowCatalog,
    read_at: Instant,
}

/// The last catalog read for each project.
#[derive(Default)]
pub(crate) struct ProjectCatalogCache {
    entries: Mutex<HashMap<ProjectId, CachedCatalog>>,
}

impl ProjectCatalogCache {
    /// The cached catalog of `project` on `branch`, if it was read within the
    /// last minute.
    pub(crate) fn fresh(
        &self,
        project: &ProjectId,
        branch: &str,
    ) -> Option<ProjectWorkflowCatalog> {
        let entries = self.entries.lock().expect("catalog cache lock");
        entries
            .get(project)
            .filter(|entry| entry.catalog.branch == branch && entry.read_at.elapsed() < FRESH_FOR)
            .map(|entry| entry.catalog.clone())
    }

    /// The cached catalog of `project` read at exactly `branch`@`commit`,
    /// marked fresh again.
    pub(crate) fn at_commit(
        &self,
        project: &ProjectId,
        branch: &str,
        commit: &str,
    ) -> Option<ProjectWorkflowCatalog> {
        let mut entries = self.entries.lock().expect("catalog cache lock");
        let entry = entries
            .get_mut(project)
            .filter(|entry| entry.catalog.branch == branch && entry.catalog.commit == commit)?;
        entry.read_at = Instant::now();
        Some(entry.catalog.clone())
    }

    pub(crate) fn store(&self, project: ProjectId, catalog: ProjectWorkflowCatalog) {
        self.entries
            .lock()
            .expect("catalog cache lock")
            .insert(project, CachedCatalog {
                catalog,
                read_at: Instant::now(),
            });
    }

    /// Forget `project`'s catalog, as when the project is deleted or its
    /// default branch moves.
    pub(crate) fn forget(&self, project: &ProjectId) {
        self.entries
            .lock()
            .expect("catalog cache lock")
            .remove(project);
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "catalog tests write workflow fixtures synchronously"
    )]

    use std::fs;

    use super::*;

    fn write(root: &Path, path: &str, content: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn input_names_are_read_from_unbound_input_messages() {
        assert_eq!(
            input_names("node `work` `prompt` reads `{{ inputs.app_dir }}`, which no input binds"),
            vec!["app_dir".to_string()]
        );
        assert!(input_names("nothing here").is_empty());
    }

    #[test]
    fn a_checkout_without_workflows_is_not_set_up() {
        let temp = tempfile::tempdir().unwrap();
        let (setup, workflows) = read_catalog(temp.path());
        assert_eq!(setup, ProjectWorkflowSetup::NotSetUp);
        assert!(workflows.is_empty());
    }

    #[test]
    fn the_catalog_lists_inputs_with_and_without_defaults_and_skips_shared() {
        let temp = tempfile::tempdir().unwrap();
        write(
            temp.path(),
            ".fabro/workflows/brief/workflow.toml",
            r#"_version = 1
[workflow]
graph = "workflow.fabro"
description = "Investigate a question"
[run.inputs]
issue_number = ""
"#,
        );
        write(
            temp.path(),
            ".fabro/workflows/brief/workflow.fabro",
            r#"digraph Brief {
                graph [goal="Answer {{ inputs.request }}"]
                start [shape=Mdiamond]
                work [prompt="Look at {{ inputs.request }} for issue {{ inputs.issue_number }}"]
                exit [shape=Msquare]
                start -> work -> exit
            }"#,
        );
        write(
            temp.path(),
            ".fabro/workflows/plain/workflow.toml",
            "_version = 1\n[workflow]\ngraph = \"workflow.fabro\"\n",
        );
        write(
            temp.path(),
            ".fabro/workflows/plain/workflow.fabro",
            r#"digraph Plain {
                graph [goal="Tidy the README"]
                start [shape=Mdiamond]
                work [prompt="Tidy"]
                exit [shape=Msquare]
                start -> work -> exit
            }"#,
        );
        write(
            temp.path(),
            ".fabro/workflows/_shared/workflow.toml",
            "_version = 1\n",
        );

        let (setup, workflows) = read_catalog(temp.path());

        assert_eq!(setup, ProjectWorkflowSetup::Ready);
        let slugs = workflows
            .iter()
            .map(|w| w.slug.as_str())
            .collect::<Vec<_>>();
        assert_eq!(slugs, ["brief", "plain"]);
        let brief = &workflows[0];
        assert_eq!(brief.description.as_deref(), Some("Investigate a question"));
        assert_eq!(
            serde_json::to_value(&brief.inputs).unwrap(),
            serde_json::json!([
                {"name": "issue_number", "default": "", "required": false},
                {"name": "request", "default": null, "required": true},
            ])
        );
        let plain = &workflows[1];
        assert_eq!(plain.description.as_deref(), Some("Tidy the README"));
        assert!(plain.inputs.is_empty());
    }

    #[test]
    fn the_sdlc_pack_offers_brief_and_explore_with_a_required_request() {
        let temp = tempfile::tempdir().unwrap();
        let files = fabro_scaffold::render(&fabro_scaffold::ScaffoldRequest {
            pack:          fabro_scaffold::Pack::Sdlc,
            project_name:  "demo".to_string(),
            gates:         fabro_scaffold::Gates::default(),
            pull_requests: fabro_scaffold::PullRequests::default(),
            profile:       fabro_scaffold::Profile::default(),
        })
        .unwrap();
        for file in files {
            write(temp.path(), &file.path, &file.contents);
        }

        let (_, workflows) = read_catalog(temp.path());

        for slug in ["brief", "explore"] {
            let workflow = workflows
                .iter()
                .find(|workflow| workflow.slug == slug)
                .unwrap_or_else(|| panic!("{slug} is missing from the sdlc catalog"));
            assert!(workflow.description.is_some(), "{slug}");
            assert_eq!(
                serde_json::to_value(&workflow.inputs).unwrap(),
                serde_json::json!([
                    {"name": "issue_number", "default": "", "required": false},
                    {"name": "request", "default": null, "required": true},
                ]),
                "{slug}"
            );
        }
    }

    #[test]
    fn missing_inputs_names_required_inputs_absent_or_null() {
        let workflow = ProjectWorkflow {
            slug:         "brief".to_string(),
            description:  None,
            inputs:       vec![
                ProjectWorkflowInput {
                    name:     "request".to_string(),
                    default:  serde_json::Value::Null,
                    required: true,
                },
                ProjectWorkflowInput {
                    name:     "issue_number".to_string(),
                    default:  serde_json::json!(""),
                    required: false,
                },
            ],
            pull_request: None,
        };
        let mut inputs = serde_json::Map::new();
        assert_eq!(missing_inputs(&workflow, &inputs), ["request"]);
        inputs.insert("request".to_string(), serde_json::Value::Null);
        assert_eq!(missing_inputs(&workflow, &inputs), ["request"]);
        inputs.insert("request".to_string(), serde_json::json!("why?"));
        assert!(missing_inputs(&workflow, &inputs).is_empty());
    }
}
