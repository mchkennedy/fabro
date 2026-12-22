//! A project's workflow catalog: the workflows under `.fabro/workflows` at
//! the head of its default branch, with each one's description and inputs.
//!
//! The catalog is read from a checkout the caller prepares. Required inputs
//! come from the same check that raises the unbound-input diagnostic at
//! create: an input the workflow reads that no default binds. Inputs are
//! listed required first, then optional, each group by name.
//!
//! A workflow's pull request settings are resolved through the same layers a
//! run started from the project is: the server's run and environment
//! defaults, the project's environment, and the workflow's own
//! `[run.pull_request]`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fabro_api::types::{
    ProjectWorkflow, ProjectWorkflowCatalog, ProjectWorkflowInput, ProjectWorkflowSetup,
};
use fabro_config::{EnvironmentLayer, MergeMap, RunLayer, SettingsLayer, WorkflowSettingsBuilder};
use fabro_manifest::RunOverrideInput;
use fabro_project::ProjectId;
use fabro_types::settings::run::{AcpAgentCatalogEntry, McpServerSettings, PullRequestSettings};

use crate::{manifest_validation, run_intent};

/// Petri's code for an input a template reads that nothing binds.
const UNBOUND_INPUT_RULE: &str = "unsupported.template.unbound_input";

/// How long a cached catalog is served without looking at the branch again.
const FRESH_FOR: Duration = Duration::from_mins(1);

/// The layers beneath a project workflow's own settings when a run starts
/// from it: what run creation builds a project run's settings from.
#[derive(Clone)]
pub(crate) struct CatalogRunDefaults {
    /// The server's `[run]` defaults.
    pub(crate) run:               RunLayer,
    /// The server's environment catalog.
    pub(crate) environments:      MergeMap<EnvironmentLayer>,
    pub(crate) mcp_catalog:       HashMap<String, McpServerSettings>,
    pub(crate) acp_agent_catalog: HashMap<String, AcpAgentCatalogEntry>,
    /// The environment the project's runs use.
    pub(crate) environment_id:    String,
}

/// The workflows at the root of a checkout, sorted by slug, and whether the
/// checkout has a `.fabro/workflows` directory at all. Blocking: callers run
/// it on a blocking thread.
#[expect(
    clippy::disallowed_methods,
    reason = "the catalog is read on a blocking thread, as the workflow collector is"
)]
pub(crate) fn read_catalog(
    checkout: &Path,
    defaults: &CatalogRunDefaults,
) -> (ProjectWorkflowSetup, Vec<ProjectWorkflow>) {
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
        .map(|slug| describe(checkout, slug, defaults))
        .collect();
    (ProjectWorkflowSetup::Ready, workflows)
}

/// One workflow's entry. A workflow that cannot be packaged is still listed,
/// with no description or inputs, so the catalog shows it; starting it then
/// fails with the packaging error.
fn describe(checkout: &Path, slug: String, run_defaults: &CatalogRunDefaults) -> ProjectWorkflow {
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

    let pull_request = resolve_pull_request(&slug, layer.clone(), run_defaults);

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
    // Required inputs first, then optional; each group stays sorted by name.
    let (mut inputs, optional): (Vec<_>, Vec<_>) =
        inputs.into_values().partition(|input| input.required);
    inputs.extend(optional);
    ProjectWorkflow {
        slug,
        description,
        inputs,
        pull_request,
    }
}

/// The `[run.pull_request]` a run started from the workflow would resolve:
/// the server defaults beneath the workflow's layer, with the project's
/// environment pinned as run creation pins it. `None` when the run opens no
/// pull request or its settings do not resolve.
fn resolve_pull_request(
    slug: &str,
    workflow_layer: Option<SettingsLayer>,
    defaults: &CatalogRunDefaults,
) -> Option<PullRequestSettings> {
    let overrides = fabro_manifest::build_run_overrides(RunOverrideInput {
        goal:             None,
        model:            None,
        provider:         None,
        environment:      Some(defaults.environment_id.as_str()),
        preserve_sandbox: None,
        dry_run:          None,
        auto_approve:     None,
        labels:           HashMap::new(),
    });
    let mut builder = WorkflowSettingsBuilder::new()
        .server_manifest_defaults(defaults.run.clone(), defaults.environments.clone())
        .server_mcp_catalog(defaults.mcp_catalog.clone())
        .server_acp_agent_catalog(defaults.acp_agent_catalog.clone())
        .run_overrides(overrides);
    if let Some(mut layer) = workflow_layer {
        run_intent::pin_workflow_environment_authority(&mut layer, &defaults.environment_id);
        builder = builder.workflow_layer(layer);
    }
    match builder.build() {
        Ok(settings) => settings.run.pull_request,
        Err(err) => {
            tracing::warn!(
                workflow = %slug,
                error = %err,
                "Resolving a project workflow's settings failed"
            );
            None
        }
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

    fn test_defaults() -> CatalogRunDefaults {
        CatalogRunDefaults {
            run:               RunLayer::default(),
            environments:      toml::from_str(
                "[default]\nprovider = \"docker\"\n[default.image]\ndocker = \"buildpack-deps:noble\"\n",
            )
            .expect("environment catalog parses"),
            mcp_catalog:       HashMap::new(),
            acp_agent_catalog: HashMap::new(),
            environment_id:    "default".to_string(),
        }
    }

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
        let (setup, workflows) = read_catalog(temp.path(), &test_defaults());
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

        let (setup, workflows) = read_catalog(temp.path(), &test_defaults());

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
                {"name": "request", "default": null, "required": true},
                {"name": "issue_number", "default": "", "required": false},
            ])
        );
        let plain = &workflows[1];
        assert_eq!(plain.description.as_deref(), Some("Tidy the README"));
        assert!(plain.inputs.is_empty());
    }

    #[test]
    fn the_sdlc_pack_offers_its_workflows_with_their_required_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let files = fabro_scaffold::render(&fabro_scaffold::ScaffoldRequest {
            pack:          fabro_scaffold::Pack::Sdlc,
            project_name:  "demo".to_string(),
            gates:         fabro_scaffold::Gates::default(),
            pull_requests: fabro_scaffold::PullRequests::default(),
            changelog:     None,
            profile:       fabro_scaffold::Profile::default(),
        })
        .unwrap();
        for file in files {
            write(temp.path(), &file.path, &file.contents);
        }

        let (_, workflows) = read_catalog(temp.path(), &test_defaults());

        for slug in ["brief", "explore"] {
            let workflow = workflows
                .iter()
                .find(|workflow| workflow.slug == slug)
                .unwrap_or_else(|| panic!("{slug} is missing from the sdlc catalog"));
            assert!(workflow.description.is_some(), "{slug}");
            assert_eq!(
                serde_json::to_value(&workflow.inputs).unwrap(),
                serde_json::json!([
                    {"name": "request", "default": null, "required": true},
                    {"name": "issue_number", "default": "", "required": false},
                ]),
                "{slug}"
            );
        }
        let release = workflows
            .iter()
            .find(|workflow| workflow.slug == "release")
            .expect("release is in the sdlc catalog");
        let required = release
            .inputs
            .iter()
            .filter(|input| input.required)
            .map(|input| input.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(required, ["version"]);
    }

    #[test]
    fn required_inputs_come_before_optional_ones_each_sorted_by_name() {
        let temp = tempfile::tempdir().unwrap();
        write(
            temp.path(),
            ".fabro/workflows/deliver/workflow.toml",
            r#"_version = 1
[workflow]
graph = "workflow.fabro"
[run.inputs]
gate_architecture = "on"
base = "main"
"#,
        );
        write(
            temp.path(),
            ".fabro/workflows/deliver/workflow.fabro",
            r#"digraph Deliver {
                start [shape=Mdiamond]
                name [prompt="Name it {{ inputs.slug }}"]
                work [prompt="{{ inputs.request }} on {{ inputs.base }}, gate {{ inputs.gate_architecture }}"]
                exit [shape=Msquare]
                start -> name -> work -> exit
            }"#,
        );

        let (_, workflows) = read_catalog(temp.path(), &test_defaults());

        let order = workflows[0]
            .inputs
            .iter()
            .map(|input| (input.name.as_str(), input.required))
            .collect::<Vec<_>>();
        assert_eq!(order, [
            ("request", true),
            ("slug", true),
            ("base", false),
            ("gate_architecture", false),
        ]);
    }

    fn write_pr_workflow(root: &Path, slug: &str, pull_request: &str) {
        write(
            root,
            &format!(".fabro/workflows/{slug}/workflow.toml"),
            &format!("_version = 1\n[workflow]\ngraph = \"workflow.fabro\"\n{pull_request}"),
        );
        write(
            root,
            &format!(".fabro/workflows/{slug}/workflow.fabro"),
            r#"digraph Ship {
                graph [goal="Ship it"]
                start [shape=Mdiamond]
                work [prompt="Ship"]
                exit [shape=Msquare]
                start -> work -> exit
            }"#,
        );
    }

    #[test]
    fn the_workflow_pull_request_settings_are_resolved() {
        let temp = tempfile::tempdir().unwrap();
        write_pr_workflow(
            temp.path(),
            "merge",
            "[run.pull_request]\nenabled = true\nauto_merge = true\n",
        );
        write_pr_workflow(temp.path(), "draft", "[run.pull_request]\nenabled = true\n");
        write_pr_workflow(temp.path(), "plain", "");

        let (_, workflows) = read_catalog(temp.path(), &test_defaults());
        let find = |slug: &str| {
            workflows
                .iter()
                .find(|workflow| workflow.slug == slug)
                .unwrap()
                .pull_request
                .clone()
        };

        let merge = find("merge").expect("auto-merge workflow opens a pull request");
        assert!(merge.enabled);
        assert!(merge.auto_merge);
        assert!(!merge.draft, "auto-merge pull requests are never drafts");
        let draft = find("draft").expect("draft workflow opens a pull request");
        assert!(draft.enabled);
        assert!(draft.draft);
        assert!(!draft.auto_merge);
        assert_eq!(find("plain"), None);
    }

    #[test]
    fn server_pull_request_defaults_apply_beneath_the_workflow() {
        let temp = tempfile::tempdir().unwrap();
        write_pr_workflow(temp.path(), "inherit", "");
        write_pr_workflow(
            temp.path(),
            "optout",
            "[run.pull_request]\nenabled = false\n",
        );
        let mut defaults = test_defaults();
        defaults.run =
            toml::from_str::<toml::Table>("[pull_request]\nenabled = true\nauto_merge = true\n")
                .unwrap()
                .try_into()
                .unwrap();

        let (_, workflows) = read_catalog(temp.path(), &defaults);
        let find = |slug: &str| {
            workflows
                .iter()
                .find(|workflow| workflow.slug == slug)
                .unwrap()
                .pull_request
                .clone()
        };

        let inherited = find("inherit").expect("server default opens a pull request");
        assert!(inherited.auto_merge);
        assert_eq!(find("optout"), None);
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
