//! The engine check of rendered setup files, shared by `fabro repo init` and
//! the web setup so both judge generated workflows the same way.

use std::path::PathBuf;

use anyhow::{Context, Result};
use fabro_api::types::{ProjectSetupDiagnostic, WorkflowDiagnosticSeverity};
use fabro_config::RunLayer;
use fabro_manifest::{ManifestBuildInput, build_run_manifest};
use fabro_scaffold::RenderedFile;

use crate::manifest_validation;

/// Check every rendered workflow with the engine in a staging directory
/// away from any repository, and return every diagnostic, tagged with its
/// workflow.
///
/// # Errors
///
/// Fails when the files cannot be staged, or a workflow cannot be bundled
/// or checked at all; an invalid workflow is a diagnostic, not an error.
#[expect(
    clippy::disallowed_methods,
    reason = "sync staging for the engine check; async callers run it in spawn_blocking"
)]
pub fn validate_rendered(files: &[RenderedFile]) -> Result<Vec<ProjectSetupDiagnostic>> {
    let staging = tempfile::tempdir().context("failed to create a staging directory")?;
    // The manifest builder reports paths relative to the directory it is
    // given, so resolve symlinks (macOS keeps temp under /private) first.
    let root =
        std::fs::canonicalize(staging.path()).context("failed to resolve the staging directory")?;
    fabro_scaffold::write_files(&root, files, true)?;
    let mut diagnostics = Vec::new();
    for name in files.iter().filter_map(RenderedFile::workflow_name) {
        let built = build_run_manifest(ManifestBuildInput {
            workflow: PathBuf::from(name),
            cwd: root.clone(),
            environment_defaults: fabro_environment::seeded_catalog_layer(),
            user_settings_path: None,
            ..Default::default()
        })
        .with_context(|| format!("generated workflow `{name}` could not be bundled"))?;
        let response =
            manifest_validation::validate_manifest(&RunLayer::default(), &built.manifest)
                .with_context(|| format!("generated workflow `{name}` could not be checked"))?;
        diagnostics.extend(response.workflow.diagnostics.into_iter().map(|diagnostic| {
            ProjectSetupDiagnostic {
                workflow: name.to_string(),
                diagnostic,
            }
        }));
    }
    Ok(diagnostics)
}

/// The error diagnostics, as `workflow: message` lines.
#[must_use]
pub fn error_lines(diagnostics: &[ProjectSetupDiagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .filter(|entry| entry.diagnostic.severity == WorkflowDiagnosticSeverity::Error)
        .map(|entry| format!("{}: {}", entry.workflow, entry.diagnostic.message))
        .collect()
}

#[cfg(test)]
mod tests {
    use fabro_scaffold::{Gates, Pack, Profile, ScaffoldRequest, Stack};

    use super::*;

    #[test]
    fn every_pack_validates_without_errors() {
        for (pack, stack) in [(Pack::Minimal, Stack::Generic), (Pack::Sdlc, Stack::Rust)] {
            let files = fabro_scaffold::render(&ScaffoldRequest {
                pack,
                project_name: "app".to_string(),
                gates: Gates::default(),
                pull_requests: fabro_scaffold::PullRequests::default(),
                changelog: None,
                profile: Profile {
                    ecosystems: stack.ecosystem().into_iter().collect(),
                    ..Profile::default()
                },
            })
            .unwrap();
            let diagnostics = validate_rendered(&files).unwrap();
            assert!(error_lines(&diagnostics).is_empty(), "{diagnostics:?}");
        }
    }

    #[test]
    fn a_broken_workflow_is_reported_against_its_name() {
        let files = vec![
            RenderedFile {
                path:     ".fabro/project.toml".to_string(),
                contents: "_version = 1\n".to_string(),
            },
            RenderedFile {
                path:     ".fabro/workflows/broken/workflow.toml".to_string(),
                contents: "_version = 1\n\n[workflow]\ngraph = \"workflow.fabro\"\n".to_string(),
            },
            RenderedFile {
                path:     ".fabro/workflows/broken/workflow.fabro".to_string(),
                contents: "digraph broken { start -> missing_end }\n".to_string(),
            },
        ];
        let lines = match validate_rendered(&files) {
            Ok(diagnostics) => error_lines(&diagnostics),
            Err(err) => vec![format!("{err:#}")],
        };
        assert!(
            lines.iter().any(|line| line.contains("broken")),
            "{lines:?}"
        );
    }
}
