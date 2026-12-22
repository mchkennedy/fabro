//! The usual commands of each ecosystem.
//!
//! Every command here is fixed text. Detection chooses among these and fills
//! in only names it has checked against [`is_safe_name`], so no free text
//! from a repository file reaches a generated script.

use serde::{Deserialize, Serialize};

use crate::profile::{Command, CommandSource, Commands, Confidence, Ecosystem, EcosystemKind};

/// The commands `.fabro/sandbox/bootstrap.sh` runs to give a Boat machine an
/// ecosystem's toolchain, one per line.
///
/// Unlike [`Commands::toolchain`], which a setup node runs in every sandbox,
/// these prepare the machine and nothing else: a pinned Rust channel is
/// installed even where a Rust already is (Boat machines have one), and
/// nothing is written into the workspace (no `.venv`; dependencies stay with
/// the setup node). Each line is safe to run twice. The script defines `$s`
/// as `sudo` when there is one.
#[must_use]
pub fn bootstrap_toolchain(ecosystem: &Ecosystem) -> Vec<String> {
    let pinned = ecosystem
        .toolchain
        .as_deref()
        .filter(|version| is_safe_name(version));
    let manager = ecosystem.package_manager.as_deref().unwrap_or_default();
    match ecosystem.kind {
        EcosystemKind::Rust => {
            let mut lines = match pinned {
                Some(version) => vec![
                    "command -v rustup >/dev/null || { curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none && $s ln -sf \"$HOME\"/.cargo/bin/* /usr/local/bin/; }".to_string(),
                    format!(
                        "rustup toolchain list | grep -q '^{version}-' || rustup toolchain install {version} --profile minimal --component rustfmt,clippy"
                    ),
                ],
                None => vec![
                    "command -v cargo >/dev/null || { curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && $s ln -sf \"$HOME\"/.cargo/bin/* /usr/local/bin/; }".to_string(),
                ],
            };
            let nextest = ecosystem
                .commands
                .test
                .as_ref()
                .is_some_and(|test| test.run.contains("nextest"));
            if nextest {
                lines.push(
                    "cargo nextest --version >/dev/null 2>&1 || cargo install cargo-nextest --locked"
                        .to_string(),
                );
            }
            lines
        }
        EcosystemKind::Node => {
            let mut lines = vec![
                "command -v node >/dev/null || { curl -fsSL https://deb.nodesource.com/setup_22.x | $s bash - && $s apt-get install -y nodejs; }".to_string(),
            ];
            match manager {
                "pnpm" | "yarn" => {
                    lines.push(format!("command -v {manager} >/dev/null || $s corepack enable"));
                }
                "bun" => lines.push(
                    "command -v bun >/dev/null || { curl -fsSL https://bun.sh/install | bash && $s ln -sf \"$HOME\"/.bun/bin/bun /usr/local/bin/bun; }".to_string(),
                ),
                _ => {}
            }
            lines
        }
        EcosystemKind::Python => match manager {
            "uv" => vec![
                "command -v uv >/dev/null || { curl -LsSf https://astral.sh/uv/install.sh | sh && $s ln -sf \"$HOME\"/.local/bin/uv /usr/local/bin/uv; }".to_string(),
            ],
            "poetry" => vec![
                "command -v poetry >/dev/null || { curl -sSL https://install.python-poetry.org | python3 - && $s ln -sf \"$HOME\"/.local/bin/poetry /usr/local/bin/poetry; }".to_string(),
            ],
            _ => vec![
                "command -v python3 >/dev/null || $s apt-get install -y python3 python3-venv python3-pip".to_string(),
            ],
        },
        EcosystemKind::Go => {
            let install = |version: &str| {
                format!(
                    "{{ $s rm -rf /usr/local/go && curl -fsSL https://go.dev/dl/go{version}.linux-$(dpkg --print-architecture).tar.gz | $s tar -C /usr/local -xz && $s ln -sf /usr/local/go/bin/* /usr/local/bin/; }}"
                )
            };
            match pinned {
                Some(version) => vec![format!(
                    "{{ command -v go >/dev/null && go version | grep -q 'go{version} '; }} || {}",
                    install(version)
                )],
                None => vec![format!("command -v go >/dev/null || {}", install("1.23.0"))],
            }
        }
        EcosystemKind::TaskRunner => match manager {
            "just" => vec!["command -v just >/dev/null || $s apt-get install -y just".to_string()],
            _ => Vec::new(),
        },
    }
}

/// Links freshly installed tools into `/usr/local/bin`. Sandbox commands run
/// in a non-login shell, so an installer's edits to a shell profile never
/// reach `PATH`.
const LINK: &str = "s=$(command -v sudo || true)";

/// A stack chosen with `--stack`, for a project with nothing to inspect yet.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Stack {
    Rust,
    Node,
    Python,
    Go,
    /// No fixed commands: the checks run the repository's `.fabro/checks.sh`.
    Generic,
}

impl Stack {
    /// The ecosystem this stack stands for, with its usual commands.
    #[must_use]
    pub fn ecosystem(self) -> Option<Ecosystem> {
        let source = CommandSource::Preset;
        let commands = match self {
            Self::Rust => rust_commands(false, None, source),
            Self::Node => {
                node_commands(NodePackageManager::Npm, false, &NodeScripts::all(), source)
            }
            Self::Python => python_commands(PythonTool::Uv, true, true, source),
            Self::Go => go_commands(None, source),
            Self::Generic => return None,
        };
        let (kind, package_manager, manifest) = match self {
            Self::Rust => (EcosystemKind::Rust, "cargo", "Cargo.toml"),
            Self::Node => (EcosystemKind::Node, "npm", "package.json"),
            Self::Python => (EcosystemKind::Python, "uv", "pyproject.toml"),
            Self::Go => (EcosystemKind::Go, "go", "go.mod"),
            Self::Generic => return None,
        };
        // A preset is chosen before the project has any code, so its first
        // run has no manifest to install from yet.
        let mut commands = commands;
        if let Some(setup) = commands.setup.as_mut() {
            setup.run = format!("if [ -f {manifest} ]; then {}; fi", setup.run);
        }
        Some(Ecosystem {
            kind,
            root: ".".to_string(),
            package_manager: Some(package_manager.to_string()),
            toolchain: None,
            commands,
        })
    }
}

/// True when `name` is safe to place in a command unquoted: a script, target
/// or version name made of letters, digits and `_ - . :`.
#[must_use]
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn command(run: impl Into<String>, source: CommandSource, confidence: Confidence) -> Command {
    Command::new(run, source, confidence)
}

pub(crate) fn rust_commands(
    nextest: bool,
    toolchain: Option<&str>,
    source: CommandSource,
) -> Commands {
    let install = match toolchain {
        Some(version) => format!(
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain {version}"
        ),
        None => {
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y".to_string()
        }
    };
    let mut toolchain_script = format!(
        "command -v cargo >/dev/null || {{ {LINK}; {install} && $s ln -sf \"$HOME\"/.cargo/bin/* /usr/local/bin/; }}"
    );
    if nextest {
        toolchain_script.push_str(
            " && { cargo nextest --version >/dev/null 2>&1 || cargo install cargo-nextest --locked; }",
        );
    }
    let test = if nextest {
        "cargo nextest run --workspace"
    } else {
        "cargo test --workspace"
    };
    Commands {
        toolchain:    Some(command(toolchain_script, source, Confidence::Medium)),
        setup:        Some(command("cargo fetch", source, Confidence::High)),
        format_check: Some(command("cargo fmt --all --check", source, Confidence::High)),
        build:        Some(command(
            "cargo check --workspace --all-targets",
            source,
            Confidence::High,
        )),
        lint:         Some(command(
            "cargo clippy --workspace --all-targets -- -D warnings",
            source,
            Confidence::High,
        )),
        typecheck:    None,
        test:         Some(command(test, source, Confidence::High)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum NodePackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

/// The `package.json` script names to use for each check, when present.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NodeScripts {
    pub(crate) format_check: Option<String>,
    pub(crate) build:        Option<String>,
    pub(crate) lint:         Option<String>,
    pub(crate) typecheck:    Option<String>,
    pub(crate) test:         Option<String>,
}

impl NodeScripts {
    fn all() -> Self {
        Self {
            format_check: None,
            build:        Some("build".to_string()),
            lint:         Some("lint".to_string()),
            typecheck:    None,
            test:         Some("test".to_string()),
        }
    }
}

pub(crate) fn node_commands(
    manager: NodePackageManager,
    lockfile: bool,
    scripts: &NodeScripts,
    source: CommandSource,
) -> Commands {
    let node = format!(
        "command -v node >/dev/null || {{ {LINK}; curl -fsSL https://deb.nodesource.com/setup_22.x | $s bash - && $s apt-get install -y nodejs; }}"
    );
    let toolchain_script = match manager {
        NodePackageManager::Npm => node,
        NodePackageManager::Pnpm | NodePackageManager::Yarn => {
            format!(
                "{node} && {{ command -v {manager} >/dev/null || {{ {LINK}; $s corepack enable; }}; }}"
            )
        }
        NodePackageManager::Bun => format!(
            "command -v bun >/dev/null || {{ {LINK}; curl -fsSL https://bun.sh/install | bash && $s ln -sf \"$HOME\"/.bun/bin/bun /usr/local/bin/bun; }}"
        ),
    };
    let setup = match (manager, lockfile) {
        (NodePackageManager::Npm, true) => "npm ci",
        (NodePackageManager::Npm, false) => "npm install",
        (NodePackageManager::Pnpm, true) => "pnpm install --frozen-lockfile",
        (NodePackageManager::Pnpm, false) => "pnpm install",
        (NodePackageManager::Yarn, true) => "yarn install --immutable",
        (NodePackageManager::Yarn, false) => "yarn install",
        (NodePackageManager::Bun, true) => "bun install --frozen-lockfile",
        (NodePackageManager::Bun, false) => "bun install",
    };
    let script_source = if source == CommandSource::Preset {
        source
    } else {
        CommandSource::ManifestScript
    };
    let run = |script: &Option<String>| {
        script
            .as_deref()
            .filter(|name| is_safe_name(name))
            .map(|name| {
                command(
                    format!("{manager} run {name}"),
                    script_source,
                    Confidence::High,
                )
            })
    };
    Commands {
        toolchain:    Some(command(toolchain_script, source, Confidence::Medium)),
        setup:        Some(command(setup, source, Confidence::High)),
        format_check: run(&scripts.format_check),
        build:        run(&scripts.build),
        lint:         run(&scripts.lint),
        typecheck:    run(&scripts.typecheck),
        test:         run(&scripts.test),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum PythonTool {
    Uv,
    Poetry,
    Pip,
}

pub(crate) fn python_commands(
    tool: PythonTool,
    ruff: bool,
    pytest: bool,
    source: CommandSource,
) -> Commands {
    let (toolchain_script, setup, prefix) = match tool {
        PythonTool::Uv => (
            format!(
                "command -v uv >/dev/null || {{ {LINK}; curl -LsSf https://astral.sh/uv/install.sh | sh && $s ln -sf \"$HOME\"/.local/bin/uv /usr/local/bin/uv; }}"
            ),
            "uv sync",
            "uv run ",
        ),
        PythonTool::Poetry => (
            format!(
                "command -v poetry >/dev/null || {{ {LINK}; curl -sSL https://install.python-poetry.org | python3 - && $s ln -sf \"$HOME\"/.local/bin/poetry /usr/local/bin/poetry; }}"
            ),
            "poetry install",
            "poetry run ",
        ),
        PythonTool::Pip => (
            "python3 -m venv .venv".to_string(),
            ".venv/bin/pip install -e .",
            ".venv/bin/",
        ),
    };
    // Without a lockfile-backed tool the install line is a guess.
    let setup_confidence = if tool == PythonTool::Pip {
        Confidence::Low
    } else {
        Confidence::High
    };
    Commands {
        toolchain:    Some(command(toolchain_script, source, Confidence::Medium)),
        setup:        Some(command(setup, source, setup_confidence)),
        format_check: ruff.then(|| {
            command(
                format!("{prefix}ruff format --check ."),
                source,
                Confidence::High,
            )
        }),
        build:        None,
        lint:         ruff
            .then(|| command(format!("{prefix}ruff check ."), source, Confidence::High)),
        typecheck:    None,
        test:         pytest
            .then(|| command(format!("{prefix}pytest"), source, Confidence::Medium)),
    }
}

pub(crate) fn go_commands(version: Option<&str>, source: CommandSource) -> Commands {
    let version = version.unwrap_or("1.23.0");
    let toolchain_script = format!(
        "command -v go >/dev/null || {{ {LINK}; curl -fsSL https://go.dev/dl/go{version}.linux-$(dpkg --print-architecture).tar.gz | $s tar -C /usr/local -xz && $s ln -sf /usr/local/go/bin/* /usr/local/bin/; }}"
    );
    Commands {
        toolchain:    Some(command(toolchain_script, source, Confidence::Medium)),
        setup:        Some(command("go mod download", source, Confidence::High)),
        format_check: Some(command(
            "test -z \"$(gofmt -l .)\"",
            source,
            Confidence::High,
        )),
        build:        Some(command("go build ./...", source, Confidence::High)),
        lint:         Some(command("go vet ./...", source, Confidence::High)),
        typecheck:    None,
        test:         Some(command("go test ./...", source, Confidence::High)),
    }
}
