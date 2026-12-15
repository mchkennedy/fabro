//! What detection learns about a repository.

use serde::{Deserialize, Serialize};

/// The build tooling of a repository and the facts init needs about it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub ecosystems: Vec<Ecosystem>,
    pub repo:       RepoFacts,
}

impl Profile {
    /// True when no build tooling is known, so the checks fall back to the
    /// repository's own `.fabro/checks.sh`.
    #[must_use]
    pub fn is_generic(&self) -> bool {
        self.ecosystems.is_empty()
    }
}

/// One toolchain rooted at one directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ecosystem {
    pub kind:            EcosystemKind,
    /// Directory of the manifest, relative to the repository root, with
    /// forward slashes; `.` for the root.
    pub root:            String,
    pub package_manager: Option<String>,
    /// A pinned toolchain version, when the repository names one.
    pub toolchain:       Option<String>,
    pub commands:        Commands,
}

#[derive(
    Debug,
    Clone,
    Copy,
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
pub enum EcosystemKind {
    Rust,
    Node,
    Python,
    Go,
    /// A root `Makefile` or `justfile` whose targets wrap the project's checks.
    TaskRunner,
}

/// The commands that prepare and check one ecosystem.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commands {
    /// Installs the toolchain when the sandbox lacks it.
    pub toolchain:    Option<Command>,
    /// Installs dependencies.
    pub setup:        Option<Command>,
    pub format_check: Option<Command>,
    pub build:        Option<Command>,
    pub lint:         Option<Command>,
    pub typecheck:    Option<Command>,
    pub test:         Option<Command>,
}

impl Commands {
    /// The check commands in the order they run.
    #[must_use]
    pub fn checks(&self) -> Vec<&Command> {
        [
            &self.format_check,
            &self.build,
            &self.lint,
            &self.typecheck,
            &self.test,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Every slot with its name, for display and editing.
    pub fn slots_mut(&mut self) -> [(&'static str, &mut Option<Command>); 7] {
        [
            ("toolchain", &mut self.toolchain),
            ("setup", &mut self.setup),
            ("format check", &mut self.format_check),
            ("build", &mut self.build),
            ("lint", &mut self.lint),
            ("typecheck", &mut self.typecheck),
            ("test", &mut self.test),
        ]
    }

    /// Every filled slot with its name.
    #[must_use]
    pub fn slots(&self) -> Vec<(&'static str, &Command)> {
        [
            ("toolchain", &self.toolchain),
            ("setup", &self.setup),
            ("format check", &self.format_check),
            ("build", &self.build),
            ("lint", &self.lint),
            ("typecheck", &self.typecheck),
            ("test", &self.test),
        ]
        .into_iter()
        .filter_map(|(name, command)| command.as_ref().map(|command| (name, command)))
        .collect()
    }
}

/// One shell command and where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub run:        String,
    pub source:     CommandSource,
    /// The file that led to this command, relative to the repository root.
    pub evidence:   Option<String>,
    pub confidence: Confidence,
}

impl Command {
    #[must_use]
    pub fn new(run: impl Into<String>, source: CommandSource, confidence: Confidence) -> Self {
        Self {
            run: run.into(),
            source,
            evidence: None,
            confidence,
        }
    }

    #[must_use]
    pub fn evidence(mut self, path: impl Into<String>) -> Self {
        self.evidence = Some(path.into());
        self
    }
}

/// Where a command came from, most specific first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display, strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum CommandSource {
    /// Typed by the user at init.
    User,
    /// A `Makefile` target or `justfile` recipe.
    TaskRunner,
    /// A script the manifest declares, such as `package.json` `scripts.test`.
    ManifestScript,
    /// The ecosystem's usual command.
    EcosystemDefault,
    /// A `--stack` preset, with no repository to inspect.
    Preset,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, strum::Display,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// Facts about the repository that are not build commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoFacts {
    /// True when `origin` is a GitHub repository, which automatic pull
    /// requests need.
    pub github_remote:      bool,
    pub default_branch:     String,
    /// Guidance files found at the root, such as `AGENTS.md`.
    pub agent_docs:         Vec<String>,
    /// Config files that point at a private package registry.
    pub private_registries: Vec<String>,
}

impl Default for RepoFacts {
    fn default() -> Self {
        Self {
            github_remote:      false,
            default_branch:     "main".to_string(),
            agent_docs:         Vec::new(),
            private_registries: Vec::new(),
        }
    }
}
