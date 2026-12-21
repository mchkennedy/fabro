#![expect(
    clippy::disallowed_methods,
    reason = "project setup tests inspect temp directories synchronously"
)]

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use fabro_api::types::{
    ProjectSetupAnalysis, ProjectSetupAnalysisStatus, ProjectSetupFileStatus, ProjectSetupMode,
};
use fabro_scaffold::{CommandOverride, CommandSlot, EcosystemKind, Gates, Pack, Stack};

use super::test_support::{
    FakeRepoHost, empty_upstream, push_commit, test_project_setup, upstream_head,
};
use super::*;
use crate::repo_host::{CommitTarget, RepoHostError};

const CARGO_TOML: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

async fn finished(setup: &ProjectSetup, id: &str) -> ProjectSetupAnalysis {
    for _ in 0..400 {
        let analysis = setup.analysis(id).expect("analysis is kept");
        if matches!(
            analysis.status,
            ProjectSetupAnalysisStatus::Succeeded | ProjectSetupAnalysisStatus::Failed
        ) {
            return analysis;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("analysis {id} did not finish");
}

fn request(head_sha: Option<String>) -> SetupRequest {
    SetupRequest {
        repository: "acme/app".to_string(),
        branch: None,
        head_sha,
        pack: Pack::Sdlc,
        stack: None,
        gates: Gates::default(),
        pull_requests: fabro_scaffold::PullRequests::default(),
        changelog_path: String::new(),
        command_overrides: Vec::new(),
        overwrite: false,
    }
}

fn test_override(run: &str) -> CommandOverride {
    CommandOverride {
        root: ".".to_string(),
        kind: EcosystemKind::Rust,
        slot: CommandSlot::Test,
        run:  run.to_string(),
    }
}

#[tokio::test]
async fn analysis_detects_a_repository_at_its_head() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(
        &upstream,
        &[
            ("Cargo.toml", CARGO_TOML),
            (".fabro/project.toml", "_version = 1\n"),
        ],
        &[],
    );
    let setup = test_project_setup(dir.path());
    let host = Arc::new(FakeRepoHost::new(upstream));
    let started = start_analysis(&setup, host, "acme/app", None)
        .await
        .unwrap();
    let analysis = finished(&setup, &started.id).await;
    assert_eq!(
        analysis.status,
        ProjectSetupAnalysisStatus::Succeeded,
        "{analysis:?}"
    );
    assert_eq!(analysis.empty, Some(false));
    assert_eq!(analysis.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(analysis.default_branch.as_deref(), Some("main"));
    let profile = analysis.profile.unwrap();
    assert_eq!(profile.ecosystems[0].kind, EcosystemKind::Rust);
    assert!(profile.repo.github_remote);
    assert_eq!(analysis.existing_fabro_files, vec![".fabro/project.toml"]);
}

#[tokio::test]
async fn an_empty_repository_is_analyzed_without_a_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let setup = test_project_setup(dir.path());
    let host = Arc::new(FakeRepoHost::new(upstream));
    let started = start_analysis(&setup, host, "acme/app", None)
        .await
        .unwrap();
    let analysis = finished(&setup, &started.id).await;
    assert_eq!(analysis.status, ProjectSetupAnalysisStatus::Succeeded);
    assert_eq!(analysis.empty, Some(true));
    assert_eq!(analysis.head_sha, None);
    assert_eq!(analysis.profile, None);
    assert!(!dir.path().join("cache").exists());
}

#[tokio::test]
async fn an_oversized_repository_is_refused_before_any_clone() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    push_commit(&upstream, &[("README.md", "hi")], &[]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    *host.size_bytes.lock().unwrap() = 3 * 1024 * 1024 * 1024;
    let started = start_analysis(&setup, Arc::new(host), "acme/app", None)
        .await
        .unwrap();
    let analysis = finished(&setup, &started.id).await;
    assert_eq!(analysis.status, ProjectSetupAnalysisStatus::Failed);
    assert_eq!(analysis.error.unwrap().code, "repository_too_large");
    assert!(!dir.path().join("cache").exists());
}

#[tokio::test]
async fn an_unreachable_repository_fails_its_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let setup = test_project_setup(dir.path());
    let host = Arc::new(FakeRepoHost::new(empty_upstream(dir.path())));
    let started = start_analysis(&setup, host, "acme/missing", None)
        .await
        .unwrap();
    let analysis = finished(&setup, &started.id).await;
    assert_eq!(analysis.error.unwrap().code, "repository_not_found");
}

#[tokio::test]
async fn analysis_requests_are_validated_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Arc::new(ProjectSetup::with_options(
        dir.path().join("cache"),
        dir.path().join("scratch"),
        GitIsolation::allowing_local_transport(),
        ProjectSetupLimits {
            max_jobs: 1,
            ..ProjectSetupLimits::default()
        },
    ));
    let host: Arc<dyn RepoHost> = Arc::new(FakeRepoHost::new(empty_upstream(dir.path())));
    for (repository, branch) in [
        ("acme", None),
        ("acme/app/extra", None),
        ("acme/app", Some("main\nevil")),
        ("acme/app", Some("--upload-pack=x")),
        ("acme/app", Some("a..b")),
    ] {
        let err = start_analysis(&setup, Arc::clone(&host), repository, branch)
            .await
            .unwrap_err();
        assert_eq!(
            err.status,
            StatusCode::BAD_REQUEST,
            "{repository} {branch:?}"
        );
    }
    let first = start_analysis(&setup, Arc::clone(&host), "acme/app", None)
        .await
        .unwrap();
    // The same repository while the first is in flight shares its job; once
    // it has finished, a new job takes the finished one's place.
    let again = start_analysis(&setup, Arc::clone(&host), "ACME/app", None)
        .await
        .unwrap();
    finished(&setup, &again.id).await;
    if again.id != first.id {
        assert!(setup.analysis(&first.id).is_none());
    }
    // A full map gives up its oldest finished analysis instead of refusing.
    let other = start_analysis(&setup, Arc::clone(&host), "acme/other", None)
        .await
        .unwrap();
    assert!(setup.analysis(&again.id).is_none());
    assert!(setup.analysis(&other.id).is_some());
}

#[tokio::test]
async fn a_finished_analysis_past_its_lifetime_is_no_longer_served() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Arc::new(ProjectSetup::with_options(
        dir.path().join("cache"),
        dir.path().join("scratch"),
        GitIsolation::allowing_local_transport(),
        ProjectSetupLimits {
            job_ttl: Duration::from_millis(200),
            ..ProjectSetupLimits::default()
        },
    ));
    let host: Arc<dyn RepoHost> = Arc::new(FakeRepoHost::new(empty_upstream(dir.path())));
    let started = start_analysis(&setup, host, "acme/app", None)
        .await
        .unwrap();
    finished(&setup, &started.id).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(setup.analysis(&started.id).is_none());
}

#[tokio::test]
async fn files_left_by_an_earlier_server_are_cleared_once() {
    let dir = tempfile::tempdir().unwrap();
    let stale_clone = dir.path().join("cache/acme/old.git");
    let stale_checkout = dir.path().join("scratch/project-setup-old");
    std::fs::create_dir_all(&stale_clone).unwrap();
    std::fs::create_dir_all(&stale_checkout).unwrap();
    let setup = test_project_setup(dir.path());
    setup.sweep().await;
    assert!(!stale_clone.exists());
    assert!(!stale_checkout.exists());
    // Only leftovers go: what this process writes afterwards is kept.
    std::fs::create_dir_all(&stale_clone).unwrap();
    setup.sweep().await;
    assert!(stale_clone.exists());
}

#[test]
fn branch_names_git_would_refuse_are_not_accepted() {
    for branch in ["main", "release/1.2", "feature/a_b-c"] {
        assert!(is_safe_branch(branch), "{branch}");
    }
    for branch in [
        ".", "a/./b", "foo.", "a.lock/b", "a/b.LOCK", ".hidden", "a//b", "-x", "a..b",
    ] {
        assert!(!is_safe_branch(branch), "{branch}");
    }
}

#[tokio::test]
async fn the_changelog_is_kept_where_the_request_says() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(&upstream, &[("Cargo.toml", CARGO_TOML)], &[]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    for (path, expected) in [
        ("", Some("changelog_path = \"\"")),
        (
            "docs/{version}.md",
            Some("changelog_path = \"docs/{version}.md\""),
        ),
        ("../CHANGELOG.md", None),
    ] {
        let mut request = request(Some(head.clone()));
        request.changelog_path = path.to_string();
        let preview = preview(&setup, &host, &request).await;
        let Some(expected) = expected else {
            let err = preview.unwrap_err();
            assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(err.code, "invalid_changelog_path");
            continue;
        };
        let preview = preview.unwrap();
        let config = preview
            .files
            .iter()
            .find(|file| file.path == ".fabro/workflows/release/workflow.toml")
            .unwrap();
        assert!(config.contents.contains(expected), "{}", config.contents);
    }
}

#[tokio::test]
async fn preview_marks_existing_files_and_never_follows_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside-secret");
    std::fs::write(&outside, "host secret").unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(
        &upstream,
        &[("Cargo.toml", CARGO_TOML), (".fabro/project.toml", "old\n")],
        &[("AGENTS.md", outside.to_str().unwrap())],
    );
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    let preview = preview(&setup, &host, &request(Some(head.clone())))
        .await
        .unwrap();
    assert_eq!(preview.mode, ProjectSetupMode::PullRequest);
    assert_eq!(preview.head_sha.as_deref(), Some(head.as_str()));
    let project = preview
        .files
        .iter()
        .find(|file| file.path == ".fabro/project.toml")
        .unwrap();
    assert_eq!(project.status, ProjectSetupFileStatus::Skip);
    assert_eq!(project.existing_contents.as_deref(), Some("old\n"));
    // The symlink is checked out as a plain file holding its target path,
    // so the outside file is never read.
    for file in &preview.files {
        assert_ne!(file.existing_contents.as_deref(), Some("host secret"));
    }
    assert!(preview.diagnostics.iter().all(|entry| {
        entry.diagnostic.severity != fabro_api::types::WorkflowDiagnosticSeverity::Error
    }));

    let overwrite = SetupRequest {
        overwrite: true,
        ..request(Some(head))
    };
    let preview = super::preview(&setup, &host, &overwrite).await.unwrap();
    let project = preview
        .files
        .iter()
        .find(|file| file.path == ".fabro/project.toml")
        .unwrap();
    assert_eq!(project.status, ProjectSetupFileStatus::Overwrite);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_dot_fabro_directory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(&upstream, &[("Cargo.toml", CARGO_TOML)], &[(
        ".fabro", "/etc",
    )]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    let err = preview(&setup, &host, &request(Some(head)))
        .await
        .unwrap_err();
    assert_eq!(err.code, "unsafe_existing_path");
    assert!(host.commits().is_empty());
}

#[tokio::test]
async fn a_moved_or_filled_repository_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let first = push_commit(&upstream, &[("Cargo.toml", CARGO_TOML)], &[]);
    push_commit(&upstream, &[("README.md", "more")], &[]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    let err = preview(&setup, &host, &request(Some(first)))
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, "head_moved"));
    let err = preview(&setup, &host, &request(None)).await.unwrap_err();
    assert_eq!(err.code, "repository_no_longer_empty");
}

#[tokio::test]
async fn override_text_cannot_break_out_of_generated_files() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(&upstream, &[("Cargo.toml", CARGO_TOML)], &[]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    for run in [
        "cargo test\n[evil]",
        "cargo test {{ inputs.x }}",
        "cargo\u{7}test",
    ] {
        let err = preview(&setup, &host, &SetupRequest {
            command_overrides: vec![test_override(run)],
            ..request(Some(head.clone()))
        })
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_command_override", "{run:?}");
    }
    let unknown = CommandOverride {
        root: "elsewhere".to_string(),
        ..test_override("make test")
    };
    let err = preview(&setup, &host, &SetupRequest {
        command_overrides: vec![unknown],
        ..request(Some(head.clone()))
    })
    .await
    .unwrap_err();
    assert_eq!(err.code, "invalid_command_override");

    // Quotes and backslashes stay inside their strings: the workflows still
    // validate, and the text appears escaped.
    let tricky = r#"cargo test -- --skip "a\"b" \ "] }"#;
    let preview = preview(&setup, &host, &SetupRequest {
        command_overrides: vec![test_override(tricky)],
        ..request(Some(head))
    })
    .await
    .unwrap();
    assert!(
        validate::error_lines(&preview.diagnostics).is_empty(),
        "{:?}",
        preview.diagnostics
    );
    assert_eq!(
        preview.profile.ecosystems[0]
            .commands
            .test
            .as_ref()
            .unwrap()
            .run,
        tricky
    );
}

#[tokio::test]
async fn apply_opens_a_pull_request_from_a_new_branch_off_the_analyzed_commit() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(
        &upstream,
        &[("Cargo.toml", CARGO_TOML), (".fabro/project.toml", "old\n")],
        &[],
    );
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream.clone());
    let result = apply(
        &setup,
        &host,
        &request(Some(head.clone())),
        ProjectSetupMode::PullRequest,
        "dev",
    )
    .await
    .unwrap();
    assert_eq!(result.branch, SETUP_BRANCH_PREFIX);
    assert_eq!(result.pull_request.unwrap().number, 7);
    let commits = host.commits();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].target, CommitTarget::NewBranch {
        base_sha:      head.clone(),
        branch_prefix: SETUP_BRANCH_PREFIX.to_string(),
    });
    // The existing file is kept, so it is not in the commit.
    assert!(
        !commits[0]
            .paths
            .contains(&".fabro/project.toml".to_string())
    );
    assert_eq!(*host.pull_requests.lock().unwrap(), vec![(
        "main".to_string(),
        SETUP_BRANCH_PREFIX.to_string()
    )]);
    // Nothing was pushed to the repository itself.
    assert_eq!(upstream_head(&upstream).as_deref(), Some(head.as_str()));
}

#[tokio::test]
async fn apply_refuses_a_mode_that_does_not_fit_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let head = push_commit(&upstream, &[("Cargo.toml", CARGO_TOML)], &[]);
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream);
    let err = apply(
        &setup,
        &host,
        &request(Some(head)),
        ProjectSetupMode::InitialCommit,
        "dev",
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, StatusCode::CONFLICT);
    assert!(host.commits().is_empty());
}

#[tokio::test]
async fn an_initial_commit_lands_only_on_an_empty_repository() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let setup = test_project_setup(dir.path());
    let host = FakeRepoHost::new(upstream.clone());
    let greenfield = SetupRequest {
        stack: Some(Stack::Rust),
        ..request(None)
    };
    let preview = preview(&setup, &host, &greenfield).await.unwrap();
    assert_eq!(preview.mode, ProjectSetupMode::InitialCommit);
    assert!(
        preview
            .files
            .iter()
            .all(|file| file.status == ProjectSetupFileStatus::Create)
    );
    let result = apply(
        &setup,
        &host,
        &greenfield,
        ProjectSetupMode::InitialCommit,
        "dev",
    )
    .await
    .unwrap();
    assert_eq!(result.branch, "main");
    assert_eq!(
        upstream_head(&upstream).as_deref(),
        Some(result.commit_sha.as_str())
    );

    // Now the repository has a commit: a second initial commit is refused
    // before anything is pushed, and the branch is untouched.
    let err = apply(
        &setup,
        &host,
        &greenfield,
        ProjectSetupMode::InitialCommit,
        "dev",
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "repository_no_longer_empty");
    assert_eq!(host.commits().len(), 1);
    assert_eq!(
        upstream_head(&upstream).as_deref(),
        Some(result.commit_sha.as_str())
    );
}

#[tokio::test]
async fn a_push_racing_a_new_commit_is_rejected_not_forced() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    let theirs = push_commit(&upstream, &[("README.md", "theirs")], &[]);
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("a.txt"), "ours").unwrap();
    let err = crate::repo_host::push_initial(
        work.path(),
        &upstream.display().to_string(),
        "main",
        "Set up Fabro",
        None,
        GitIsolation::allowing_local_transport(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, RepoHostError::NoLongerEmpty), "{err:?}");
    assert_eq!(upstream_head(&upstream).as_deref(), Some(theirs.as_str()));
}

#[tokio::test]
async fn nothing_to_write_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let setup = test_project_setup(dir.path());
    let upstream = empty_upstream(dir.path());
    let minimal = fabro_scaffold::render(&fabro_scaffold::ScaffoldRequest {
        pack:          Pack::Minimal,
        project_name:  String::new(),
        gates:         Gates::default(),
        pull_requests: fabro_scaffold::PullRequests::default(),
        changelog:     None,
        profile:       fabro_scaffold::Profile::default(),
    })
    .unwrap();
    let files = minimal
        .iter()
        .map(|file| (file.path.as_str(), file.contents.as_str()))
        .collect::<Vec<_>>();
    let head = push_commit(&upstream, &files, &[]);
    let host = FakeRepoHost::new(upstream);
    let err = apply(
        &setup,
        &host,
        &SetupRequest {
            pack: Pack::Minimal,
            ..request(Some(head))
        },
        ProjectSetupMode::PullRequest,
        "dev",
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "nothing_to_write");
    assert!(host.commits().is_empty());
}

#[test]
fn host_failures_never_carry_their_details_to_the_client() {
    let err = SetupError::host(RepoHostError::Upstream(anyhow::anyhow!(
        "GET https://x-access-token:ghs_secret@github.com failed: Bearer ghs_secret"
    )));
    assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    assert!(!err.message.contains("ghs_secret"));
    assert!(!err.message.contains("https://"));
}

#[tokio::test]
async fn repository_lists_are_cached_filtered_and_paged() {
    let dir = tempfile::tempdir().unwrap();
    let setup = test_project_setup(dir.path());
    let mut host = FakeRepoHost::new(empty_upstream(dir.path()));
    host.repositories = ["acme/app", "acme/api", "other/tool"]
        .into_iter()
        .map(|slug| {
            let (owner, name) = slug.split_once('/').unwrap();
            fabro_api::types::RepoSummary {
                slug:           slug.to_string(),
                owner:          owner.to_string(),
                name:           name.to_string(),
                private:        true,
                default_branch: "main".to_string(),
                pushed_at:      None,
                empty_hint:     false,
                archived:       false,
            }
        })
        .collect();
    let (page, has_more, total) = setup
        .list_repositories(&host, "k", Some("ACME"), 1, 0)
        .await
        .unwrap();
    assert_eq!((page.len(), has_more, total), (1, true, 2));
    assert_eq!(page[0].slug, "acme/app");
    let (page, has_more, _) = setup
        .list_repositories(&host, "k", Some("acme"), 1, 1)
        .await
        .unwrap();
    assert_eq!((page[0].slug.as_str(), has_more), ("acme/api", false));
    assert_eq!(*host.list_calls.lock().unwrap(), 1);
}
