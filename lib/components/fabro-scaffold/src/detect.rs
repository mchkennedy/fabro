//! Read-only detection of a repository's build tooling.
//!
//! Detection reads manifests and never runs anything. The commands it emits
//! come from [`crate::preset`]; the only text taken from the repository is a
//! script, target or version name that passes [`preset::is_safe_name`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::guard;
use crate::preset::{self, NodePackageManager, NodeScripts, PythonTool};
use crate::profile::{
    Command, CommandSource, Commands, Confidence, Ecosystem, EcosystemKind, Profile, RepoFacts,
};

/// How far below the root manifests are looked for.
const MAX_DEPTH: usize = 2;

/// True for a directory name that can sit in a generated script as written:
/// no control characters and nothing a run-time template would expand. A
/// directory named otherwise is not searched, so a repository cannot place
/// `{{ ... }}` or a line break in the generated files through a folder name.
fn is_plain_name(name: &str) -> bool {
    !name.chars().any(char::is_control)
        && !["{{", "{%", "{#"].iter().any(|open| name.contains(open))
}

/// Directories that hold dependencies or build output, never a project root.
const SKIPPED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    "out",
    "venv",
    "__pycache__",
    "third_party",
    "testdata",
    "fixtures",
    "examples",
];

/// Detect the build tooling under `root`.
///
/// `repo.github_remote` and `repo.default_branch` are left at their defaults:
/// they come from git, which the caller asks.
///
/// No symlink below `root` is followed, on any component of any path, and a
/// manifest over [`guard::MAX_MANIFEST_BYTES`] is treated as absent, so a
/// hostile checkout can neither point detection outside itself nor make it
/// read without bound.
#[must_use]
pub fn detect(root: &Path) -> Profile {
    let top = Dir {
        root,
        relative: ".".to_string(),
    };
    let mut ecosystems = Vec::new();
    visit(&top, 0, &mut ecosystems);
    if let Some(runner) = task_runner(&top) {
        supersede(&mut ecosystems, &runner);
        ecosystems.insert(0, runner);
    }
    Profile {
        ecosystems,
        repo: RepoFacts {
            agent_docs: ["AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md"]
                .into_iter()
                .filter(|name| top.file(name))
                .map(str::to_string)
                .collect(),
            private_registries: private_registries(&top),
            ..RepoFacts::default()
        },
    }
}

/// A directory below the repository root, read through [`guard`].
struct Dir<'a> {
    root:     &'a Path,
    /// Relative to the root with forward slashes; `.` for the root.
    relative: String,
}

impl Dir<'_> {
    fn path(&self, name: &str) -> PathBuf {
        if self.relative == "." {
            PathBuf::from(name)
        } else {
            Path::new(&self.relative).join(name)
        }
    }

    fn file(&self, name: &str) -> bool {
        guard::is_file(self.root, &self.path(name))
    }

    fn is_dir(&self, name: &str) -> bool {
        guard::is_dir(self.root, &self.path(name))
    }

    fn read(&self, name: &str) -> Option<String> {
        guard::read_text(self.root, &self.path(name))
    }
}

fn visit(dir: &Dir<'_>, depth: usize, found: &mut Vec<Ecosystem>) {
    let relative = dir.relative.as_str();
    for ecosystem in [rust(dir), node(dir), python(dir), go(dir)]
        .into_iter()
        .flatten()
    {
        let outer = found
            .iter()
            .find(|outer| outer.kind == ecosystem.kind && is_below(relative, &outer.root));
        match outer {
            None => found.push(ecosystem),
            // A manifest below one of the same kind is a workspace member,
            // which the outer manifest's commands already cover. The
            // exception is a JavaScript workspace whose root declares no
            // checks: its members' scripts are then the only ones there are,
            // and the root still installs for them.
            Some(outer)
                if ecosystem.kind == EcosystemKind::Node
                    && outer.commands.checks().is_empty()
                    && !ecosystem.commands.checks().is_empty() =>
            {
                // The lockfile, and so the package manager, is the root's.
                let manager = outer.package_manager.clone();
                let mut member = ecosystem;
                member.commands.toolchain = None;
                member.commands.setup = None;
                if let (Some(from), Some(to)) =
                    (member.package_manager.as_deref(), manager.as_deref())
                {
                    let (from, to) = (format!("{from} run "), format!("{to} run "));
                    for (_, slot) in member.commands.slots_mut() {
                        if let Some(command) = slot.as_mut() {
                            if let Some(script) = command.run.strip_prefix(&from) {
                                command.run = format!("{to}{script}");
                            }
                        }
                    }
                }
                member.package_manager = manager;
                found.push(member);
            }
            Some(_) => {}
        }
    }
    if depth == MAX_DEPTH || !guard::is_dir(dir.root, Path::new(relative)) {
        return;
    }
    let Ok(entries) = read_dir(&dir.root.join(relative)) else {
        return;
    };
    // `DirEntry::file_type` does not follow symlinks, so a symlinked
    // directory is never descended into.
    let children: BTreeSet<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) && is_plain_name(name)
        })
        .collect();
    for name in children {
        let child = if relative == "." {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        visit(
            &Dir {
                root:     dir.root,
                relative: child,
            },
            depth + 1,
            found,
        );
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "sync directory listing for scaffold detection; callers run it off the async runtime"
)]
fn read_dir(path: &Path) -> std::io::Result<std::fs::ReadDir> {
    std::fs::read_dir(path)
}

fn is_below(path: &str, ancestor: &str) -> bool {
    path != ancestor && (ancestor == "." || path.starts_with(&format!("{ancestor}/")))
}

fn evidence(relative: &str, file: &str) -> String {
    if relative == "." {
        file.to_string()
    } else {
        format!("{relative}/{file}")
    }
}

fn with_evidence(mut commands: Commands, path: &str) -> Commands {
    for (_, slot) in commands.slots_mut() {
        if let Some(command) = slot.take() {
            *slot = Some(command.evidence(path));
        }
    }
    commands
}

fn rust(dir: &Dir<'_>) -> Option<Ecosystem> {
    let relative = dir.relative.as_str();
    if !dir.file("Cargo.toml") {
        return None;
    }
    let toolchain = dir
        .read("rust-toolchain.toml")
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| {
            table
                .get("toolchain")?
                .get("channel")?
                .as_str()
                .map(str::to_string)
        })
        .or_else(|| {
            dir.read("rust-toolchain")
                .map(|text| text.trim().to_string())
        })
        .filter(|version| preset::is_safe_name(version));
    let nextest = dir.file(".config/nextest.toml");
    let commands = preset::rust_commands(
        nextest,
        toolchain.as_deref(),
        CommandSource::EcosystemDefault,
    );
    Some(Ecosystem {
        kind: EcosystemKind::Rust,
        root: relative.to_string(),
        package_manager: Some("cargo".to_string()),
        toolchain,
        commands: with_evidence(commands, &evidence(relative, "Cargo.toml")),
    })
}

fn node(dir: &Dir<'_>) -> Option<Ecosystem> {
    let relative = dir.relative.as_str();
    let manifest: serde_json::Value =
        serde_json::from_str(&dir.read("package.json")?).unwrap_or(serde_json::Value::Null);
    let declared = manifest
        .get("packageManager")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.split('@').next());
    let has = |file: &str| dir.file(file);
    let (manager, lockfile) = if has("bun.lock") || has("bun.lockb") {
        (NodePackageManager::Bun, true)
    } else if has("pnpm-lock.yaml") {
        (NodePackageManager::Pnpm, true)
    } else if has("yarn.lock") {
        (NodePackageManager::Yarn, true)
    } else if has("package-lock.json") {
        (NodePackageManager::Npm, true)
    } else {
        let manager = match declared {
            Some("bun") => NodePackageManager::Bun,
            Some("pnpm") => NodePackageManager::Pnpm,
            Some("yarn") => NodePackageManager::Yarn,
            _ => NodePackageManager::Npm,
        };
        (manager, false)
    };

    let scripts = manifest
        .get("scripts")
        .and_then(serde_json::Value::as_object);
    let pick = |names: &[&str]| {
        names
            .iter()
            .find(|name| {
                scripts
                    .and_then(|scripts| scripts.get(**name))
                    .and_then(serde_json::Value::as_str)
                    // `npm init` writes a `test` script that only fails.
                    .is_some_and(|body| !body.contains("no test specified"))
            })
            .map(|name| (*name).to_string())
    };
    let scripts = NodeScripts {
        format_check: pick(&[
            "format:check",
            "fmt:check",
            "format-check",
            "prettier:check",
        ]),
        build:        pick(&["build"]),
        lint:         pick(&["lint"]),
        typecheck:    pick(&["typecheck", "type-check", "check-types", "tsc"]),
        test:         pick(&["test"]),
    };
    let commands =
        preset::node_commands(manager, lockfile, &scripts, CommandSource::EcosystemDefault);
    Some(Ecosystem {
        kind:            EcosystemKind::Node,
        root:            relative.to_string(),
        package_manager: Some(manager.to_string()),
        toolchain:       None,
        commands:        with_evidence(commands, &evidence(relative, "package.json")),
    })
}

fn python(dir: &Dir<'_>) -> Option<Ecosystem> {
    let relative = dir.relative.as_str();
    let pyproject = dir.read("pyproject.toml");
    let manifest = if pyproject.is_some() {
        "pyproject.toml"
    } else if dir.file("setup.py") {
        "setup.py"
    } else {
        return None;
    };
    let table = pyproject
        .as_deref()
        .and_then(|text| text.parse::<toml::Table>().ok());
    let tool = |name: &str| {
        table
            .as_ref()
            .and_then(|table| table.get("tool"))
            .and_then(|tool| tool.get(name))
            .is_some()
    };
    let python_tool = if dir.file("uv.lock") || tool("uv") {
        PythonTool::Uv
    } else if dir.file("poetry.lock") || tool("poetry") {
        PythonTool::Poetry
    } else {
        PythonTool::Pip
    };
    let ruff = tool("ruff") || dir.file("ruff.toml") || dir.file(".ruff.toml");
    let pytest =
        tool("pytest") || dir.file("pytest.ini") || dir.is_dir("tests") || dir.is_dir("test");
    let commands =
        preset::python_commands(python_tool, ruff, pytest, CommandSource::EcosystemDefault);
    Some(Ecosystem {
        kind:            EcosystemKind::Python,
        root:            relative.to_string(),
        package_manager: Some(python_tool.to_string()),
        toolchain:       None,
        commands:        with_evidence(commands, &evidence(relative, manifest)),
    })
}

fn go(dir: &Dir<'_>) -> Option<Ecosystem> {
    let relative = dir.relative.as_str();
    let manifest = dir.read("go.mod")?;
    let directive = |name: &str| {
        manifest
            .lines()
            .filter_map(|line| line.trim().strip_prefix(name))
            .map(|rest| rest.trim().trim_start_matches("go").to_string())
            .next()
    };
    let version = directive("toolchain ")
        .or_else(|| directive("go "))
        // The download needs a full version; `go 1.22` means 1.22.0.
        .map(|version| {
            if version.matches('.').count() == 1 {
                format!("{version}.0")
            } else {
                version
            }
        })
        .filter(|version| {
            preset::is_safe_name(version) && version.starts_with(|c: char| c.is_ascii_digit())
        });
    let commands = preset::go_commands(version.as_deref(), CommandSource::EcosystemDefault);
    Some(Ecosystem {
        kind:            EcosystemKind::Go,
        root:            relative.to_string(),
        package_manager: Some("go".to_string()),
        toolchain:       version,
        commands:        with_evidence(commands, &evidence(relative, "go.mod")),
    })
}

/// A root `Makefile` or `justfile` whose targets name the project's checks.
fn task_runner(root: &Dir<'_>) -> Option<Ecosystem> {
    let (file, program) = ["Makefile", "makefile", "GNUmakefile"]
        .into_iter()
        .map(|file| (file, "make"))
        .chain([("justfile", "just"), ("Justfile", "just")])
        .find(|(file, _)| root.file(file))?;
    let text = root.read(file)?;
    let targets: BTreeSet<&str> = text
        .lines()
        .filter(|line| !line.starts_with([' ', '\t', '#', '.']))
        .filter_map(|line| line.split_once(':'))
        // `NAME := value` and `NAME ::= value` are assignments, not targets.
        .filter(|(_, rest)| !rest.starts_with(['=', ':']))
        .filter_map(|(head, _)| head.split_whitespace().next())
        .filter(|name| preset::is_safe_name(name))
        .collect();
    let pick = |names: &[&str]| {
        names
            .iter()
            .find(|name| targets.contains(**name))
            .map(|name| {
                Command::new(
                    format!("{program} {name}"),
                    CommandSource::TaskRunner,
                    Confidence::Medium,
                )
                .evidence(file)
            })
    };
    let commands = Commands {
        toolchain:    None,
        setup:        None,
        format_check: pick(&["fmt-check", "format-check", "check-format", "check-fmt"]),
        build:        pick(&["build"]),
        lint:         pick(&["lint"]),
        typecheck:    pick(&["typecheck", "type-check"]),
        test:         pick(&["test"]),
    };
    if commands.checks().is_empty() {
        return None;
    }
    Some(Ecosystem {
        kind: EcosystemKind::TaskRunner,
        root: ".".to_string(),
        package_manager: Some(program.to_string()),
        toolchain: None,
        commands,
    })
}

/// A root task runner's target replaces the same check in every ecosystem:
/// `make test` is what the project itself runs.
fn supersede(ecosystems: &mut [Ecosystem], runner: &Ecosystem) {
    for ecosystem in ecosystems {
        let commands = &mut ecosystem.commands;
        if runner.commands.format_check.is_some() {
            commands.format_check = None;
        }
        if runner.commands.build.is_some() {
            commands.build = None;
        }
        if runner.commands.lint.is_some() {
            commands.lint = None;
        }
        if runner.commands.typecheck.is_some() {
            commands.typecheck = None;
        }
        if runner.commands.test.is_some() {
            commands.test = None;
        }
    }
}

fn private_registries(root: &Dir<'_>) -> Vec<String> {
    let contains = |file: &str, needles: &[&str]| {
        root.read(file)
            .is_some_and(|text| needles.iter().any(|needle| text.contains(needle)))
    };
    [
        (".npmrc", &["registry=", "_authToken"][..]),
        (".cargo/config.toml", &["[registries"][..]),
        (
            "pyproject.toml",
            &["[[tool.uv.index]]", "[[tool.poetry.source]]"][..],
        ),
        ("pip.conf", &["index-url"][..]),
    ]
    .into_iter()
    .filter(|(file, needles)| contains(file, needles))
    .map(|(file, _)| file.to_string())
    .collect()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "detection tests build fixture trees synchronously"
    )]

    use std::fs;

    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, contents) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        dir
    }

    fn run(command: Option<&Command>) -> Option<&str> {
        command.map(|command| command.run.as_str())
    }

    #[test]
    fn an_empty_repository_is_generic() {
        let dir = tree(&[("README.md", "hi")]);
        let profile = detect(dir.path());
        assert!(profile.is_generic());
        assert_eq!(profile.repo.default_branch, "main");
    }

    #[test]
    fn a_cargo_workspace_uses_nextest_and_its_pinned_toolchain() {
        let dir = tree(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            (".config/nextest.toml", ""),
            ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.83.0\"\n"),
        ]);
        let profile = detect(dir.path());
        assert_eq!(
            profile.ecosystems.len(),
            1,
            "members are not separate roots"
        );
        let rust = &profile.ecosystems[0];
        assert_eq!(rust.kind, EcosystemKind::Rust);
        assert_eq!(rust.toolchain.as_deref(), Some("1.83.0"));
        assert_eq!(
            run(rust.commands.test.as_ref()),
            Some("cargo nextest run --workspace")
        );
        assert!(
            run(rust.commands.toolchain.as_ref())
                .unwrap()
                .contains("--default-toolchain 1.83.0")
        );
        assert_eq!(
            rust.commands.test.as_ref().unwrap().evidence.as_deref(),
            Some("Cargo.toml")
        );
    }

    #[test]
    fn node_reads_the_lockfile_and_only_scripts_that_exist() {
        let dir = tree(&[
            (
                "package.json",
                r#"{"scripts": {"test": "vitest", "typecheck": "tsc --noEmit", "format:check": "prettier -c ."}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ]);
        let node = &detect(dir.path()).ecosystems[0];
        assert_eq!(node.package_manager.as_deref(), Some("pnpm"));
        assert_eq!(
            run(node.commands.setup.as_ref()),
            Some("pnpm install --frozen-lockfile")
        );
        assert_eq!(run(node.commands.test.as_ref()), Some("pnpm run test"));
        assert_eq!(
            run(node.commands.typecheck.as_ref()),
            Some("pnpm run typecheck")
        );
        assert_eq!(
            run(node.commands.format_check.as_ref()),
            Some("pnpm run format:check")
        );
        assert_eq!(node.commands.lint, None);
        assert_eq!(node.commands.build, None);
        assert_eq!(
            node.commands.test.as_ref().unwrap().source,
            CommandSource::ManifestScript
        );
    }

    #[test]
    fn the_npm_init_placeholder_is_not_a_test_command() {
        let dir = tree(&[(
            "package.json",
            r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#,
        )]);
        let node = &detect(dir.path()).ecosystems[0];
        assert_eq!(node.commands.test, None);
        assert_eq!(run(node.commands.setup.as_ref()), Some("npm install"));
    }

    #[test]
    fn a_script_name_with_shell_syntax_is_dropped() {
        let dir = tree(&[(
            "package.json",
            r#"{"scripts": {"test": "vitest", "lint": "eslint ."}, "packageManager": "bun; rm -rf /"}"#,
        )]);
        let node = &detect(dir.path()).ecosystems[0];
        // An unknown package manager falls back to npm, never to the text.
        assert_eq!(node.package_manager.as_deref(), Some("npm"));
        for (_, command) in node.commands.slots() {
            assert!(!command.run.contains("rm -rf"), "{}", command.run);
        }
    }

    #[test]
    fn python_prefers_uv_and_finds_ruff_and_pytest() {
        let dir = tree(&[
            ("pyproject.toml", "[project]\nname = \"x\"\n[tool.ruff]\n"),
            ("uv.lock", ""),
            ("tests/test_x.py", ""),
        ]);
        let python = &detect(dir.path()).ecosystems[0];
        assert_eq!(run(python.commands.setup.as_ref()), Some("uv sync"));
        assert_eq!(
            run(python.commands.lint.as_ref()),
            Some("uv run ruff check .")
        );
        assert_eq!(run(python.commands.test.as_ref()), Some("uv run pytest"));
    }

    #[test]
    fn go_takes_a_full_version_from_go_mod() {
        let dir = tree(&[("go.mod", "module example.com/x\n\ngo 1.22\n")]);
        let go = &detect(dir.path()).ecosystems[0];
        assert_eq!(go.toolchain.as_deref(), Some("1.22.0"));
        assert!(
            run(go.commands.toolchain.as_ref())
                .unwrap()
                .contains("go1.22.0.linux")
        );
    }

    #[test]
    fn mixed_roots_are_each_found_once() {
        let dir = tree(&[
            ("Cargo.toml", "[workspace]\n"),
            ("package.json", r#"{"workspaces": ["apps/*"]}"#),
            ("bun.lock", ""),
            (
                "apps/web/package.json",
                r#"{"scripts": {"test": "bun test"}}"#,
            ),
            ("services/api/go.mod", "module api\n\ngo 1.23.1\n"),
            ("node_modules/dep/package.json", "{}"),
        ]);
        let found: Vec<_> = detect(dir.path())
            .ecosystems
            .iter()
            .map(|ecosystem| (ecosystem.kind, ecosystem.root.clone()))
            .collect();
        assert_eq!(found, vec![
            (EcosystemKind::Rust, ".".to_string()),
            (EcosystemKind::Node, ".".to_string()),
            (EcosystemKind::Node, "apps/web".to_string()),
            (EcosystemKind::Go, "services/api".to_string()),
        ]);
    }

    #[test]
    fn workspace_members_supply_checks_when_the_root_has_none() {
        let dir = tree(&[
            ("package.json", r#"{"workspaces": ["apps/*"]}"#),
            ("bun.lock", ""),
            (
                "apps/web/package.json",
                r#"{"scripts": {"test": "bun test"}}"#,
            ),
            (
                "apps/docs/package.json",
                r#"{"scripts": {"dev": "astro dev"}}"#,
            ),
        ]);
        let profile = detect(dir.path());
        let roots: Vec<_> = profile
            .ecosystems
            .iter()
            .map(|ecosystem| ecosystem.root.as_str())
            .collect();
        assert_eq!(roots, vec![".", "apps/web"]);
        let member = &profile.ecosystems[1];
        assert_eq!(run(member.commands.test.as_ref()), Some("bun run test"));
        assert_eq!(
            member.commands.setup, None,
            "the root installs for its members"
        );
    }

    #[test]
    fn a_makefile_target_replaces_the_ecosystem_default() {
        let dir = tree(&[
            ("Cargo.toml", "[package]\nname = \"x\"\n"),
            (
                "Makefile",
                "CARGO := cargo\n.PHONY: test lint\ntest: build\n\t$(CARGO) test\nlint:\n\t$(CARGO) clippy\nbad;name:\n\ttrue\n",
            ),
        ]);
        let profile = detect(dir.path());
        let runner = &profile.ecosystems[0];
        assert_eq!(runner.kind, EcosystemKind::TaskRunner);
        assert_eq!(run(runner.commands.test.as_ref()), Some("make test"));
        assert_eq!(run(runner.commands.lint.as_ref()), Some("make lint"));
        assert_eq!(
            runner.commands.build, None,
            "`CARGO := cargo` is not a target"
        );
        let rust = &profile.ecosystems[1];
        assert_eq!(rust.commands.test, None);
        assert_eq!(rust.commands.lint, None);
        assert_eq!(
            run(rust.commands.build.as_ref()),
            Some("cargo check --workspace --all-targets")
        );
        assert!(rust.commands.toolchain.is_some());
    }

    #[test]
    fn directories_named_like_template_syntax_are_not_searched() {
        let dir = tree(&[
            (
                "{{ secrets.TOKEN }}/package.json",
                r#"{"scripts": {"test": "vitest"}}"#,
            ),
            ("{% x %}/Cargo.toml", "[package]\nname = \"x\"\n"),
        ]);
        let profile = detect(dir.path());
        assert!(profile.is_generic(), "{profile:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_manifests_and_directories_are_not_followed() {
        let outside = tree(&[
            ("Cargo.toml", "[package]\nname = \"outside\"\n"),
            ("AGENTS.md", ""),
            ("app/package.json", r#"{"scripts": {"test": "vitest"}}"#),
        ]);
        let dir = tree(&[("README.md", "hi")]);
        let link = |target: &str, name: &str| {
            std::os::unix::fs::symlink(outside.path().join(target), dir.path().join(name)).unwrap();
        };
        link("Cargo.toml", "Cargo.toml");
        link("AGENTS.md", "AGENTS.md");
        link("app", "app");
        fs::create_dir_all(dir.path().join("services")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("services/api")).unwrap();
        let profile = detect(dir.path());
        assert!(profile.is_generic(), "{profile:?}");
        assert!(profile.repo.agent_docs.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_dot_fabro_or_registry_config_is_ignored() {
        let outside = tree(&[(".npmrc", "registry=https://npm.example.com\n")]);
        let dir = tree(&[("go.mod", "module x\n\ngo 1.22\n")]);
        std::os::unix::fs::symlink(outside.path().join(".npmrc"), dir.path().join(".npmrc"))
            .unwrap();
        let profile = detect(dir.path());
        assert_eq!(profile.ecosystems.len(), 1);
        assert!(profile.repo.private_registries.is_empty());
    }

    #[test]
    fn an_oversized_manifest_is_treated_as_absent() {
        let mut huge = String::from(r#"{"scripts": {"test": "vitest"}, "pad": ""#);
        huge.push_str(&"x".repeat(1024 * 1024));
        huge.push_str("\"}");
        let dir = tree(&[("package.json", huge.as_str())]);
        assert!(detect(dir.path()).is_generic());
    }

    #[test]
    fn guidance_files_and_private_registries_are_reported() {
        let dir = tree(&[
            ("AGENTS.md", ""),
            (".npmrc", "//registry.npmjs.org/:_authToken=${NPM_TOKEN}\n"),
        ]);
        let repo = detect(dir.path()).repo;
        assert_eq!(repo.agent_docs, vec!["AGENTS.md"]);
        assert_eq!(repo.private_registries, vec![".npmrc"]);
    }
}
