//! Rendering a pack's templates into the files init writes.
//!
//! Workflow files carry `{{ inputs.x }}` for the engine to fill in when a run
//! is created, so pack templates use their own delimiters: `<@ value @>`,
//! `<% block %>` and `<# comment #>`.

use std::str::FromStr;

use minijinja::syntax::SyntaxConfig;
use minijinja::{Environment, UndefinedBehavior, context};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};

use crate::profile::{Ecosystem, EcosystemKind, Profile};
use crate::{ScaffoldError, preset};

#[derive(RustEmbed)]
#[folder = "packs/"]
struct Packs;

/// A set of workflows init can write.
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
    strum::IntoStaticStr,
    strum::VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Pack {
    /// One `hello` workflow.
    Minimal,
    /// Spec, architecture review, implementation, tests, review and release.
    Sdlc,
}

/// Whether a human gate is in a workflow.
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
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum GatePolicy {
    /// The gate is not in the workflow.
    Off,
    /// The gate asks unless the run turns it off with an input.
    Optional,
    /// The gate always asks.
    Required,
}

/// The policy of each human gate in the `sdlc` pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gates {
    pub spec:         GatePolicy,
    pub architecture: GatePolicy,
    pub pre_pr:       GatePolicy,
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            spec:         GatePolicy::Required,
            architecture: GatePolicy::Optional,
            pre_pr:       GatePolicy::Off,
        }
    }
}

impl Gates {
    /// Every gate set to one policy.
    #[must_use]
    pub fn uniform(policy: GatePolicy) -> Self {
        Self {
            spec:         policy,
            architecture: policy,
            pre_pr:       policy,
        }
    }
}

impl FromStr for Gates {
    type Err = ScaffoldError;

    /// Parses `spec=required,architecture=optional,pre-pr=off`. A gate left
    /// out keeps its default. `all` and `none` set every gate at once.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = |reason: String| ScaffoldError::Gates {
            value: value.to_string(),
            reason,
        };
        match value.trim() {
            "all" => return Ok(Self::uniform(GatePolicy::Required)),
            "none" => return Ok(Self::uniform(GatePolicy::Off)),
            _ => {}
        }
        let mut gates = Self::default();
        for part in value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let (name, policy) = part
                .split_once('=')
                .ok_or_else(|| invalid(format!("`{part}` is not `gate=policy`")))?;
            let policy = GatePolicy::from_str(policy.trim()).map_err(|_| {
                invalid(format!(
                    "`{policy}` is not a policy; use off, optional or required"
                ))
            })?;
            match name.trim() {
                "spec" => gates.spec = policy,
                "architecture" => gates.architecture = policy,
                "pre-pr" | "pre_pr" => gates.pre_pr = policy,
                other => {
                    return Err(invalid(format!(
                        "`{other}` is not a gate; use spec, architecture or pre-pr"
                    )));
                }
            }
        }
        Ok(gates)
    }
}

/// How each workflow leaves the pull request it opens.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
    strum::VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PullRequests {
    /// Ready for review, and merged once GitHub allows it.
    #[default]
    #[strum(to_string = "auto_merge", serialize = "auto-merge")]
    AutoMerge,
    /// Ready for review, for someone to merge.
    Ready,
    /// A draft, for someone to mark ready and merge.
    Draft,
}

impl PullRequests {
    /// `[run.pull_request] draft`.
    #[must_use]
    pub fn draft(self) -> bool {
        self == Self::Draft
    }

    /// `[run.pull_request] auto_merge`.
    #[must_use]
    pub fn auto_merge(self) -> bool {
        self == Self::AutoMerge
    }
}

/// Where the `sdlc` pack's release workflow keeps the changelog, beside the
/// GitHub Release: a file every release is added to, or, when the path holds
/// `{date}` or `{version}`, a file for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogPath(String);

impl ChangelogPath {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The workflow's `changelog_mode`.
    #[must_use]
    pub fn mode(&self) -> &'static str {
        if self.0.contains('{') {
            "file_per_release"
        } else {
            "prepend"
        }
    }
}

impl std::fmt::Display for ChangelogPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ChangelogPath {
    type Err = ScaffoldError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let path = value.trim();
        let invalid = |reason: &str| ScaffoldError::ChangelogPath {
            value:  value.to_string(),
            reason: reason.to_string(),
        };
        if path.is_empty()
            || path
                .split('/')
                .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
        {
            return Err(invalid(
                "give the path of a file in the repository, such as CHANGELOG.md",
            ));
        }
        // It is written into a TOML string and read back by a script.
        if path
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        {
            return Err(invalid(
                "quotes, backslashes and control characters are not supported",
            ));
        }
        if path
            .replace("{date}", "")
            .replace("{version}", "")
            .contains(['{', '}'])
        {
            return Err(invalid("the only placeholders are {date} and {version}"));
        }
        Ok(Self(path.to_string()))
    }
}

/// What to render.
#[derive(Debug, Clone)]
pub struct ScaffoldRequest {
    pub pack:          Pack,
    pub project_name:  String,
    pub gates:         Gates,
    pub pull_requests: PullRequests,
    /// `None` keeps the changelog in the GitHub Releases alone.
    pub changelog:     Option<ChangelogPath>,
    pub profile:       Profile,
}

/// One file to write, relative to the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedFile {
    /// Relative path with forward slashes.
    pub path:     String,
    pub contents: String,
}

impl RenderedFile {
    /// The workflow this file is the config of, when it is a `workflow.toml`.
    #[must_use]
    pub fn workflow_name(&self) -> Option<&str> {
        self.path
            .strip_prefix(".fabro/workflows/")?
            .strip_suffix("/workflow.toml")
            .filter(|name| !name.contains('/'))
    }
}

/// Render every file of the request's pack.
pub fn render(request: &ScaffoldRequest) -> Result<Vec<RenderedFile>, ScaffoldError> {
    let pack: &'static str = request.pack.into();
    let prefix = format!("{pack}/");
    let profile = &request.profile;
    let context = context! {
        project_name => request.project_name,
        default_branch => profile.repo.default_branch,
        pr_enabled => profile.repo.github_remote,
        private_registries => profile.repo.private_registries,
        gates => request.gates,
        pr_draft => request.pull_requests.draft(),
        pr_auto_merge => request.pull_requests.auto_merge(),
        changelog => context! {
            path => request.changelog.as_ref().map_or("", ChangelogPath::as_str),
            mode => request.changelog.as_ref().map_or("prepend", ChangelogPath::mode),
        },
        generic => profile.is_generic(),
        setup_script => setup_script(profile)?,
        verify_script => verify_script(profile)?,
        check_commands => check_commands(profile)?,
        exclude_globs => exclude_globs(profile),
        warnings => warnings(profile),
        bootstrap_toolchains => bootstrap_toolchains(profile)?,
    };

    let mut environment = Environment::new();
    environment.set_undefined_behavior(UndefinedBehavior::Strict);
    environment.set_keep_trailing_newline(true);
    environment.add_filter("dotstr", dotstr);
    environment.add_filter("oneline", oneline);
    let syntax = SyntaxConfig::builder()
        .block_delimiters("<%", "%>")
        .variable_delimiters("<@", "@>")
        .comment_delimiters("<#", "#>")
        .build()
        .map_err(|source| ScaffoldError::Render {
            template: "syntax".to_string(),
            source,
        })?;
    environment.set_syntax(syntax);

    let mut templates: Vec<_> = Packs::iter()
        .filter(|name| name.starts_with(&prefix))
        .collect();
    templates.sort();

    let mut files = Vec::new();
    for name in templates {
        let Some(file) = Packs::get(&name) else {
            continue;
        };
        let source =
            std::str::from_utf8(&file.data).map_err(|_| ScaffoldError::TemplateEncoding {
                template: name.to_string(),
            })?;
        let contents = environment
            .render_str(source, &context)
            .map_err(|source| ScaffoldError::Render {
                template: name.to_string(),
                source,
            })?
            // A CRLF inside a `script` breaks bash in a Linux sandbox.
            .replace("\r\n", "\n");
        if contents.trim().is_empty() {
            continue;
        }
        let relative = &name[prefix.len()..];
        let path = relative
            .strip_prefix("dot-fabro/")
            .map_or_else(|| relative.to_string(), |rest| format!(".fabro/{rest}"));
        files.push(RenderedFile { path, contents });
    }
    Ok(files)
}

/// Escapes a value for a double-quoted DOT attribute. Control characters,
/// newlines among them, become spaces first, so a value can neither end the
/// string nor start a new statement on its own line.
fn dotstr(value: &str) -> String {
    oneline(value).replace('\\', "\\\\").replace('"', "\\\"")
}

/// Replaces control characters, newlines among them, with spaces: for a value
/// placed in a one-line context such as a TOML comment or a heading.
fn oneline(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn quote(value: &str) -> Result<String, ScaffoldError> {
    shlex::try_quote(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(|source| ScaffoldError::Quote {
            value: value.to_string(),
            source,
        })
}

/// Joins an ecosystem's commands, run in its root.
fn in_root(ecosystem: &Ecosystem, commands: &[&str]) -> Result<Option<String>, ScaffoldError> {
    if commands.is_empty() {
        return Ok(None);
    }
    let joined = commands.join(" && ");
    Ok(Some(if ecosystem.root == "." {
        joined
    } else {
        format!("(cd {} && {joined})", quote(&ecosystem.root)?)
    }))
}

fn joined(parts: &[String]) -> String {
    format!("{{ {}; }} 2>&1", parts.join(" && "))
}

const GENERIC_SETUP: &str = "if [ -x .fabro/setup.sh ]; then ./.fabro/setup.sh 2>&1; fi";
const GENERIC_VERIFY: &str = "if [ -x .fabro/checks.sh ]; then ./.fabro/checks.sh 2>&1; else echo 'No checks are configured. Create an executable .fabro/checks.sh that formats, builds, lints and tests the project.' >&2; exit 1; fi";
const NO_TEST: &str = "{ echo 'No test command was detected. Add one to the verify script in .fabro/workflows/_shared/checks.fabro.' >&2; exit 1; }";

/// The toolchain part of `.fabro/sandbox/bootstrap.sh`: each ecosystem's
/// [`preset::bootstrap_toolchain`] lines under a comment naming it and its
/// root, with a line two ecosystems share written once.
fn bootstrap_toolchains(profile: &Profile) -> Result<String, ScaffoldError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut blocks = Vec::new();
    for ecosystem in &profile.ecosystems {
        let lines: Vec<String> = preset::bootstrap_toolchain(ecosystem)
            .into_iter()
            .filter(|line| seen.insert(line.clone()))
            .collect();
        if lines.is_empty() {
            continue;
        }
        let kind: &'static str = ecosystem.kind.into();
        let mut heading = format!("# {kind}");
        if let Some(version) = ecosystem.toolchain.as_deref() {
            heading.push(' ');
            heading.push_str(&oneline(version));
        }
        if ecosystem.root != "." {
            heading.push_str(", for ");
            heading.push_str(&quote(&oneline(&ecosystem.root))?);
        }
        blocks.push(format!("{heading}\n{}", lines.join("\n")));
    }
    if blocks.is_empty() {
        return Ok(
            "# No toolchain was detected. Install what the project builds with here.".to_string(),
        );
    }
    Ok(blocks.join("\n\n"))
}

fn setup_script(profile: &Profile) -> Result<String, ScaffoldError> {
    if profile.is_generic() {
        return Ok(GENERIC_SETUP.to_string());
    }
    let mut parts = Vec::new();
    for ecosystem in &profile.ecosystems {
        let commands: Vec<&str> = [&ecosystem.commands.toolchain, &ecosystem.commands.setup]
            .into_iter()
            .flatten()
            .map(|command| command.run.as_str())
            .collect();
        parts.extend(in_root(ecosystem, &commands)?);
    }
    if parts.is_empty() {
        return Ok("true".to_string());
    }
    Ok(joined(&parts))
}

fn has_test(profile: &Profile) -> bool {
    profile
        .ecosystems
        .iter()
        .any(|ecosystem| ecosystem.commands.test.is_some())
}

fn verify_script(profile: &Profile) -> Result<String, ScaffoldError> {
    if profile.is_generic() {
        return Ok(GENERIC_VERIFY.to_string());
    }
    let mut parts = Vec::new();
    for ecosystem in &profile.ecosystems {
        let commands: Vec<&str> = ecosystem
            .commands
            .checks()
            .into_iter()
            .map(|command| command.run.as_str())
            .collect();
        parts.extend(in_root(ecosystem, &commands)?);
    }
    // A check that cannot fail is worse than none: without a test command the
    // gate fails until someone supplies one.
    if !has_test(profile) {
        parts.push(NO_TEST.to_string());
    }
    Ok(joined(&parts))
}

fn check_commands(profile: &Profile) -> Result<Vec<String>, ScaffoldError> {
    let mut lines = Vec::new();
    for ecosystem in &profile.ecosystems {
        for command in ecosystem.commands.checks() {
            lines.extend(in_root(ecosystem, &[command.run.as_str()])?);
        }
    }
    Ok(lines)
}

/// Build output and dependency directories that checkpoints should not commit.
fn exclude_globs(profile: &Profile) -> Vec<String> {
    let mut globs = Vec::new();
    for ecosystem in &profile.ecosystems {
        let names: &[&str] = match ecosystem.kind {
            EcosystemKind::Rust => &["target"],
            EcosystemKind::Node => &["node_modules", "dist"],
            EcosystemKind::Python => &[".venv", "__pycache__"],
            EcosystemKind::Go | EcosystemKind::TaskRunner => &[],
        };
        for name in names {
            let glob = format!("**/{name}/**");
            if !globs.contains(&glob) {
                globs.push(glob);
            }
        }
    }
    globs
}

/// What the user should look at after init.
#[must_use]
pub fn warnings(profile: &Profile) -> Vec<String> {
    let mut warnings = Vec::new();
    if profile.is_generic() {
        return warnings;
    }
    if !has_test(profile) {
        warnings.push(
            "No test command was detected. The checks fail until you add one to \
             `workflows/_shared/checks.fabro`."
                .to_string(),
        );
    }
    for ecosystem in &profile.ecosystems {
        for (name, command) in ecosystem.commands.slots() {
            if command.confidence == crate::Confidence::Low {
                warnings.push(format!(
                    "The {} {name} command `{}` is a guess. Check it.",
                    ecosystem.kind, command.run
                ));
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::Stack;
    use crate::profile::{Command, CommandSource, Confidence};

    fn request(pack: Pack, gates: Gates, stack: Stack) -> ScaffoldRequest {
        ScaffoldRequest {
            pack,
            project_name: "demo".to_string(),
            gates,
            pull_requests: PullRequests::default(),
            changelog: None,
            profile: Profile {
                ecosystems: stack.ecosystem().into_iter().collect(),
                ..Profile::default()
            },
        }
    }

    fn extension(path: &str) -> Option<&str> {
        std::path::Path::new(path).extension()?.to_str()
    }

    fn file<'a>(files: &'a [RenderedFile], path: &str) -> &'a str {
        files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("{path} was not rendered"))
            .contents
            .as_str()
    }

    #[test]
    fn every_workflow_leaves_its_pull_request_as_the_request_says() {
        for (mode, draft, auto_merge) in [
            (
                PullRequests::AutoMerge,
                "draft = false",
                "auto_merge = true",
            ),
            (PullRequests::Ready, "draft = false", "auto_merge = false"),
            (PullRequests::Draft, "draft = true", "auto_merge = false"),
        ] {
            for pack in [Pack::Minimal, Pack::Sdlc] {
                let files = render(&ScaffoldRequest {
                    pull_requests: mode,
                    ..request(pack, Gates::default(), Stack::Rust)
                })
                .unwrap();
                let configs: Vec<_> = files
                    .iter()
                    .filter(|file| file.workflow_name().is_some())
                    .filter(|file| file.contents.contains("[run.pull_request]"))
                    .collect();
                assert!(!configs.is_empty(), "{pack} opens pull requests");
                for file in configs {
                    if file.contents.contains("enabled = false") {
                        continue;
                    }
                    assert!(file.contents.contains(draft), "{mode}: {}", file.path);
                    assert!(file.contents.contains(auto_merge), "{mode}: {}", file.path);
                }
            }
        }
        assert_eq!(PullRequests::default(), PullRequests::AutoMerge);
        assert_eq!(
            PullRequests::from_str("auto-merge").unwrap(),
            PullRequests::AutoMerge
        );
        assert_eq!(PullRequests::AutoMerge.to_string(), "auto_merge");
    }

    #[test]
    fn the_release_workflow_keeps_the_changelog_where_the_request_says() {
        for (changelog, path, mode, permission, title) in [
            (None, "", "prepend", "# pull_requests", None),
            (
                Some("CHANGELOG.md"),
                "CHANGELOG.md",
                "prepend",
                "pull_requests",
                Some("## <version> - <date>"),
            ),
            (
                Some(" docs/changelog/{date}.mdx "),
                "docs/changelog/{date}.mdx",
                "file_per_release",
                "pull_requests",
                None,
            ),
        ] {
            let files = render(&ScaffoldRequest {
                changelog: changelog.map(|path| path.parse().unwrap()),
                ..request(Pack::Sdlc, Gates::default(), Stack::Rust)
            })
            .unwrap();
            let config = file(&files, ".fabro/workflows/release/workflow.toml");
            let config: toml::Table = config.parse().unwrap();
            let inputs = &config["run"]["inputs"];
            assert_eq!(inputs["changelog_path"].as_str(), Some(path));
            assert_eq!(inputs["changelog_mode"].as_str(), Some(mode));
            assert_eq!(inputs["bump_command"].as_str(), Some(""));
            let permissions = &config["run"]["integrations"]["github"]["permissions"];
            assert_eq!(
                permissions.get("pull_requests").is_some(),
                permission == "pull_requests"
            );
            let template = file(&files, ".fabro/workflows/release/changelog-template.md");
            assert_eq!(
                template.lines().next().filter(|line| line.starts_with('#')),
                title
            );
            assert!(template.contains(if title.is_some() {
                "\n### New"
            } else {
                "\n## New"
            }));
        }
    }

    #[test]
    fn a_changelog_path_stays_in_the_repository() {
        for path in [
            "",
            "/etc/changelog",
            "../CHANGELOG.md",
            "docs//x.md",
            "docs/",
            ".git/config",
            "a\"b.md",
            "a\\b.md",
            "a\nb.md",
            "{name}.md",
            "{date.md",
        ] {
            assert!(ChangelogPath::from_str(path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn gates_parse_by_name_and_keep_defaults() {
        assert_eq!(Gates::from_str("").unwrap(), Gates::default());
        assert_eq!(
            Gates::from_str("spec=off, pre-pr=required").unwrap(),
            Gates {
                spec:         GatePolicy::Off,
                architecture: GatePolicy::Optional,
                pre_pr:       GatePolicy::Required,
            }
        );
        assert_eq!(
            Gates::from_str("none").unwrap(),
            Gates::uniform(GatePolicy::Off)
        );
        assert!(Gates::from_str("spec=maybe").is_err());
        assert!(Gates::from_str("design=off").is_err());
        assert!(Gates::from_str("spec").is_err());
    }

    #[test]
    fn the_minimal_pack_is_the_hello_workflow() {
        let files = render(&request(Pack::Minimal, Gates::default(), Stack::Generic)).unwrap();
        let paths: Vec<_> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec![
            ".fabro/project.toml",
            ".fabro/sandbox/bootstrap.sh",
            ".fabro/workflows/hello/workflow.fabro",
            ".fabro/workflows/hello/workflow.toml",
        ]);
        assert_eq!(files[3].workflow_name(), Some("hello"));
        assert_eq!(files[2].workflow_name(), None);
    }

    #[test]
    fn every_rendered_graph_parses_and_leaves_no_template_syntax() {
        let policies = [GatePolicy::Off, GatePolicy::Optional, GatePolicy::Required];
        let stacks = [
            Stack::Rust,
            Stack::Node,
            Stack::Python,
            Stack::Go,
            Stack::Generic,
        ];
        for policy in policies {
            for stack in stacks {
                let files = render(&request(Pack::Sdlc, Gates::uniform(policy), stack)).unwrap();
                for file in &files {
                    for marker in ["<@", "@>", "<%", "%>", "\r"] {
                        assert!(
                            !file.contents.contains(marker),
                            "{} keeps `{marker}` for {stack} with gates {policy}",
                            file.path
                        );
                    }
                    if extension(&file.path) == Some("fabro") {
                        fabro_dot::WorkflowGraph::parse(&file.path, &file.contents).unwrap_or_else(
                            |error| panic!("{} does not parse for {stack}: {error:?}", file.path),
                        );
                    }
                    if extension(&file.path) == Some("toml") {
                        file.contents
                            .parse::<toml::Table>()
                            .unwrap_or_else(|error| {
                                panic!("{} is not TOML for {stack}: {error}", file.path)
                            });
                    }
                }
            }
        }
    }

    #[test]
    fn a_gate_is_absent_optional_or_always_asked() {
        let spec = ".fabro/workflows/spec/workflow.fabro";
        let config = ".fabro/workflows/spec/workflow.toml";

        let off = render(&request(
            Pack::Sdlc,
            Gates::uniform(GatePolicy::Off),
            Stack::Rust,
        ))
        .unwrap();
        assert!(!file(&off, spec).contains("hexagon"));
        assert!(file(&off, spec).contains("spec_exists -> done"));
        assert!(!file(&off, config).contains("gate_spec"));

        let required = render(&request(
            Pack::Sdlc,
            Gates::uniform(GatePolicy::Required),
            Stack::Rust,
        ))
        .unwrap();
        assert!(file(&required, spec).contains("spec_exists -> gate\n"));
        assert!(!file(&required, spec).contains("gate_policy"));

        let optional = render(&request(
            Pack::Sdlc,
            Gates::uniform(GatePolicy::Optional),
            Stack::Rust,
        ))
        .unwrap();
        let graph = file(&optional, spec);
        assert!(graph.contains("gate_policy -> gate [condition=\"context.gate_spec=on\"]"));
        // The engine shell-quotes the token itself; quotes around it would
        // cancel that and let an input run as shell.
        assert!(graph.contains("case {{ inputs.gate_spec }} in on)"));
        assert!(!graph.contains("'{{ inputs."));
        assert!(!graph.contains("\\\"{{ inputs."));
        assert!(file(&optional, config).contains("gate_spec = \"on\""));
    }

    #[test]
    fn a_release_always_asks_and_publishes_without_a_pull_request() {
        let mut request = request(Pack::Sdlc, Gates::uniform(GatePolicy::Off), Stack::Rust);
        request.profile.repo.github_remote = true;
        let files = render(&request).unwrap();
        let graph = file(&files, ".fabro/workflows/release/workflow.fabro");
        assert!(graph.contains("changelog -> gate\n"));
        assert!(graph.contains("gate [shape=hexagon"));
        // An input arrives quoted by the engine; quotes around it would let it
        // run as code.
        assert!(!graph.contains("'{{ inputs."));
        assert!(!graph.contains("\\\"{{ inputs."));

        let config = file(&files, ".fabro/workflows/release/workflow.toml")
            .parse::<toml::Table>()
            .unwrap();
        let run = &config["run"];
        assert_eq!(run["pull_request"]["enabled"].as_bool(), Some(false));
        assert_eq!(
            run["integrations"]["github"]["permissions"]["contents"].as_str(),
            Some("write")
        );
        // Every run has to name its version.
        assert!(run["inputs"].get("version").is_none());

        // The entry's shape is the template file, so editing it is enough.
        assert!(
            file(&files, ".fabro/workflows/release/prompts/changelog.md")
                .contains("{% include \"../changelog-template.md\" %}")
        );
        assert!(file(&files, ".fabro/workflows/release/changelog-template.md").contains("## New"));
    }

    #[test]
    fn a_rollback_always_asks_and_has_no_command_until_the_project_gives_one() {
        let files = render(&request(
            Pack::Sdlc,
            Gates::uniform(GatePolicy::Off),
            Stack::Rust,
        ))
        .unwrap();
        let graph = file(&files, ".fabro/workflows/rollback/workflow.fabro");
        assert!(graph.contains("gate [shape=hexagon"));
        assert!(graph.contains("summary -> gate\n"));
        assert!(!graph.contains("'{{ inputs."));
        assert!(!graph.contains("\\\"{{ inputs."));

        let config = file(&files, ".fabro/workflows/rollback/workflow.toml")
            .parse::<toml::Table>()
            .unwrap();
        let run = &config["run"];
        assert_eq!(run["inputs"]["rollback_command"].as_str(), Some(""));
        assert!(run["inputs"].get("from_tag").is_none());
        assert_eq!(run["pull_request"]["enabled"].as_bool(), Some(false));
        // The App must not be able to write workflow files.
        assert!(
            run["integrations"]["github"]["permissions"]
                .get("workflows")
                .is_none()
        );
    }

    #[test]
    fn the_architecture_audit_always_asks_a_human_about_gaps() {
        let files = render(&request(
            Pack::Sdlc,
            Gates::uniform(GatePolicy::Off),
            Stack::Rust,
        ))
        .unwrap();
        let graph = file(&files, ".fabro/workflows/architecture/workflow.fabro");
        assert!(graph.contains("audit -> gaps_review [condition=\"context.spec_audit=gaps\"]"));
        assert!(graph.contains("gaps_review [shape=hexagon"));
        assert!(graph.contains("gaps_review -> apply_answers     [freeform=true]"));
    }

    #[test]
    fn project_commands_are_joined_per_root_and_escaped_for_dot() {
        let mut profile = Profile {
            ecosystems: vec![
                Stack::Rust.ecosystem().unwrap(),
                Stack::Go.ecosystem().unwrap(),
            ],
            ..Profile::default()
        };
        profile.ecosystems[1].root = "services/my api".to_string();
        profile.repo.github_remote = true;
        let files = render(&ScaffoldRequest {
            pack: Pack::Sdlc,
            project_name: "demo".to_string(),
            gates: Gates::default(),
            pull_requests: PullRequests::default(),
            profile,
            changelog: None,
        })
        .unwrap();
        let checks = file(&files, ".fabro/workflows/_shared/checks.fabro");
        assert!(checks.contains("cargo test --workspace && (cd 'services/my api' && "));
        // `test -z "$(gofmt -l .)"` carries double quotes into a DOT string.
        assert!(checks.contains("test -z \\\"$(gofmt -l .)\\\""));
        let graph = fabro_dot::WorkflowGraph::parse("checks.fabro", checks).unwrap();
        assert_eq!(graph.node_count(), 5);
        let config = file(&files, ".fabro/workflows/deliver/workflow.toml");
        assert!(config.contains("enabled = true"));
        assert!(config.contains("exclude_globs = [\"**/target/**\"]"));
    }

    #[test]
    fn a_profile_without_a_test_command_fails_its_checks_and_says_so() {
        let mut ecosystem = Stack::Rust.ecosystem().unwrap();
        ecosystem.commands.test = None;
        ecosystem.commands.setup = Some(Command::new(
            "pip install -e .",
            CommandSource::EcosystemDefault,
            Confidence::Low,
        ));
        let profile = Profile {
            ecosystems: vec![ecosystem],
            ..Profile::default()
        };
        assert_eq!(warnings(&profile).len(), 2);
        assert!(verify_script(&profile).unwrap().contains("exit 1"));
    }

    #[test]
    fn repository_facts_cannot_break_out_of_generated_toml_or_dot() {
        let mut profile = Profile {
            ecosystems: vec![Stack::Rust.ecosystem().unwrap()],
            ..Profile::default()
        };
        profile.repo.private_registries = vec![".npmrc\n[run.sandbox]\nevil = true".to_string()];
        profile.repo.default_branch = "main\" evil=\"1\n  injected [shape=box]".to_string();
        let files = render(&ScaffoldRequest {
            pack: Pack::Sdlc,
            project_name: "demo\n# injected".to_string(),
            gates: Gates::default(),
            pull_requests: PullRequests::default(),
            profile,
            changelog: None,
        })
        .unwrap();
        for file in &files {
            if extension(&file.path) == Some("toml") {
                let table = file.contents.parse::<toml::Table>().unwrap();
                let run = table.get("run").and_then(toml::Value::as_table);
                assert!(
                    run.is_none_or(|run| !run.contains_key("sandbox")),
                    "{} gained a table: {}",
                    file.path,
                    file.contents
                );
                assert!(!file.contents.contains("\nevil = true"), "{}", file.path);
            }
            if extension(&file.path) == Some("fabro") {
                fabro_dot::WorkflowGraph::parse(&file.path, &file.contents)
                    .unwrap_or_else(|error| panic!("{} does not parse: {error:?}", file.path));
                assert!(
                    !file.contents.contains("\n  injected"),
                    "{} gained a statement",
                    file.path
                );
            }
        }
        let review = file(&files, ".fabro/workflows/review/workflow.fabro");
        assert!(review.contains(r#"main\" evil=\"1   injected [shape=box]"#));
        assert!(file(&files, "AGENTS.md").starts_with("# demo # injected\n"));
    }

    #[test]
    fn dotstr_and_oneline_remove_control_characters() {
        assert_eq!(oneline("a\nb\r\tc\u{7}"), "a b  c ");
        assert_eq!(dotstr("say \"hi\"\n\\"), "say \\\"hi\\\" \\\\");
    }

    #[test]
    fn a_generic_project_runs_its_own_checks_script() {
        let files = render(&request(Pack::Sdlc, Gates::default(), Stack::Generic)).unwrap();
        let checks = file(&files, ".fabro/workflows/_shared/checks.fabro");
        assert!(checks.contains(".fabro/checks.sh"));
        assert!(
            file(&files, ".fabro/workflows/implement/workflow.fabro").contains(".fabro/checks.sh")
        );
        assert!(file(&files, ".fabro/workflows/deliver/workflow.toml").contains("enabled = false"));
        assert!(file(&files, "AGENTS.md").contains("./.fabro/checks.sh"));
    }

    mod bootstrap {
        use super::*;
        use crate::preset::{NodePackageManager, NodeScripts, PythonTool};
        use crate::profile::Commands;

        const PATH: &str = ".fabro/sandbox/bootstrap.sh";

        fn ecosystem(
            kind: EcosystemKind,
            root: &str,
            manager: &str,
            toolchain: Option<&str>,
            commands: Commands,
        ) -> Ecosystem {
            Ecosystem {
                kind,
                root: root.to_string(),
                package_manager: Some(manager.to_string()),
                toolchain: toolchain.map(str::to_string),
                commands,
            }
        }

        fn script(pack: Pack, ecosystems: Vec<Ecosystem>) -> String {
            let request = ScaffoldRequest {
                profile: Profile {
                    ecosystems,
                    ..Profile::default()
                },
                ..request(pack, Gates::default(), Stack::Generic)
            };
            file(&render(&request).unwrap(), PATH).to_string()
        }

        /// The toolchain part of the script, between its two headings.
        fn toolchains(script: &str) -> &str {
            let start = script.find("# Toolchains.\n").unwrap() + "# Toolchains.\n".len();
            let end = script.find("\n\n# ACP agent adapters").unwrap();
            &script[start..end]
        }

        fn rust(toolchain: Option<&str>, nextest: bool) -> Ecosystem {
            let commands =
                preset::rust_commands(nextest, toolchain, CommandSource::EcosystemDefault);
            ecosystem(EcosystemKind::Rust, ".", "cargo", toolchain, commands)
        }

        fn python(tool: PythonTool) -> Ecosystem {
            let commands =
                preset::python_commands(tool, true, true, CommandSource::EcosystemDefault);
            ecosystem(
                EcosystemKind::Python,
                ".",
                &tool.to_string(),
                None,
                commands,
            )
        }

        #[test]
        fn both_packs_write_the_script_with_strict_bash() {
            for pack in [Pack::Minimal, Pack::Sdlc] {
                let script = script(pack, vec![rust(None, false)]);
                assert!(script.starts_with("#!/usr/bin/env bash\n"), "{pack}");
                assert!(script.contains("\nset -euo pipefail\n"), "{pack}");
                assert!(script.contains("apt-get install -y -qq"), "{pack}");
                assert!(script.contains("# npm install -g <adapter>"), "{pack}");
            }
        }

        #[test]
        fn a_pinned_rust_is_installed_even_where_a_rust_is() {
            let script = script(Pack::Sdlc, vec![rust(Some("1.85.0"), true)]);
            let part = toolchains(&script);
            insta::assert_snapshot!(part, @r#"
            # rust 1.85.0
            command -v rustup >/dev/null || { curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none && $s ln -sf "$HOME"/.cargo/bin/* /usr/local/bin/; }
            rustup toolchain list | grep -q '^1.85.0-' || rustup toolchain install 1.85.0 --profile minimal --component rustfmt,clippy
            cargo nextest --version >/dev/null 2>&1 || cargo install cargo-nextest --locked
            "#);
            assert!(!part.contains("command -v cargo"));
        }

        #[test]
        fn an_unpinned_rust_is_installed_only_where_there_is_none() {
            let script = script(Pack::Sdlc, vec![rust(None, false)]);
            insta::assert_snapshot!(toolchains(&script), @r#"
            # rust
            command -v cargo >/dev/null || { curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && $s ln -sf "$HOME"/.cargo/bin/* /usr/local/bin/; }
            "#);
        }

        #[test]
        fn node_gets_its_package_manager() {
            let commands = preset::node_commands(
                NodePackageManager::Pnpm,
                true,
                &NodeScripts::default(),
                CommandSource::EcosystemDefault,
            );
            let node = ecosystem(EcosystemKind::Node, ".", "pnpm", None, commands);
            insta::assert_snapshot!(toolchains(&script(Pack::Sdlc, vec![node])), @r"
            # node
            command -v node >/dev/null || { curl -fsSL https://deb.nodesource.com/setup_22.x | $s bash - && $s apt-get install -y nodejs; }
            command -v pnpm >/dev/null || $s corepack enable
            ");
        }

        #[test]
        fn python_with_uv_gets_uv() {
            let script = script(Pack::Sdlc, vec![python(PythonTool::Uv)]);
            insta::assert_snapshot!(toolchains(&script), @r#"
            # python
            command -v uv >/dev/null || { curl -LsSf https://astral.sh/uv/install.sh | sh && $s ln -sf "$HOME"/.local/bin/uv /usr/local/bin/uv; }
            "#);
        }

        #[test]
        fn python_with_pip_writes_nothing_into_the_workspace() {
            let script = script(Pack::Sdlc, vec![python(PythonTool::Pip)]);
            let part = toolchains(&script);
            insta::assert_snapshot!(part, @r"
            # python
            command -v python3 >/dev/null || $s apt-get install -y python3 python3-venv python3-pip
            ");
            assert!(!script.contains(".venv"));
        }

        #[test]
        fn a_generic_project_gets_a_place_for_its_toolchain() {
            insta::assert_snapshot!(toolchains(&script(Pack::Sdlc, Vec::new())), @"# No toolchain was detected. Install what the project builds with here.");
        }

        #[test]
        fn a_root_with_shell_metacharacters_is_quoted_and_stays_in_its_comment() {
            let mut nested = rust(None, false);
            nested.root = "crates/$(touch pwned)\nrm -rf /".to_string();
            let script = script(Pack::Sdlc, vec![nested]);
            let heading = toolchains(&script).lines().next().unwrap();
            assert_eq!(heading, "# rust, for 'crates/$(touch pwned) rm -rf /'");
            assert!(!script.lines().any(|line| line.starts_with("rm -rf")));
        }

        #[test]
        fn a_line_two_ecosystems_share_is_written_once() {
            let mut second = rust(None, false);
            second.root = "tools".to_string();
            let script = script(Pack::Sdlc, vec![rust(None, false), second]);
            assert_eq!(script.matches("command -v cargo").count(), 1);
        }
    }
}
