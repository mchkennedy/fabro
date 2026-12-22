#![expect(
    clippy::disallowed_methods,
    reason = "runs git and python3 with sync std::process; test infrastructure, not Tokio-hot path"
)]

//! Runs the command stages of a workflow that `repo init --pack sdlc`
//! generates, one by one, against a throwaway repository.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use fabro_test::{TestContext, test_context};
use serde_json::Value;

use super::FakeGitHub;

const ORIGIN: &str = "https://github.com/acme/app";

/// A project with one of the pack's workflows, and a repository that stands in
/// for the one on GitHub.
pub(crate) struct PackProject {
    context: TestContext,
    graph:   String,
    /// The inputs that have a default.
    inputs:  toml::Table,
}

/// What a stage's script came to.
pub(crate) struct Ran {
    pub(crate) ok:     bool,
    pub(crate) output: String,
}

impl Ran {
    /// The context updates a routing stage prints as its last line.
    pub(crate) fn updates(&self) -> Value {
        assert!(self.ok, "{}", self.output);
        let last = self.output.lines().last().expect("some output");
        serde_json::from_str::<Value>(last).expect("the last line is JSON")["context_updates"]
            .clone()
    }

    #[track_caller]
    pub(crate) fn assert_refused(&self, reason: &str) {
        assert!(!self.ok, "the stage passed: {}", self.output);
        assert!(self.output.contains(reason), "{}", self.output);
        assert!(!self.output.contains("Traceback"), "{}", self.output);
    }

    #[track_caller]
    pub(crate) fn assert_ok(&self, says: &str) {
        assert!(self.ok, "{}", self.output);
        assert!(self.output.contains(says), "{}", self.output);
    }
}

impl PackProject {
    /// The generated `workflow`, and a repository `upstream`.
    pub(crate) fn new(workflow: &str) -> Self {
        let context = test_context!();
        context
            .command()
            .args(["init", "project", "--pack", "sdlc", "--stack", "generic"])
            .assert()
            .success();
        let read = |file: &str| {
            let folder = format!("project/.fabro/workflows/{workflow}");
            std::fs::read_to_string(context.temp_dir.join(folder).join(file))
                .expect("the generated workflow should exist")
        };
        let graph = read("workflow.fabro");
        let mut config: toml::Table = read("workflow.toml").parse().expect("the config is TOML");
        let inputs = config["run"]["inputs"]
            .as_table_mut()
            .map(std::mem::take)
            .expect("the workflow has inputs");
        std::fs::create_dir(context.temp_dir.join("upstream")).expect("upstream creates");
        let project = Self {
            context,
            graph,
            inputs,
        };
        project.git("upstream", &["init", "--quiet", "--initial-branch=main"]);
        project
    }

    pub(crate) fn dir(&self, name: &str) -> PathBuf {
        self.context.temp_dir.join(name)
    }

    pub(crate) fn git(&self, dir: &str, args: &[&str]) -> String {
        let output = isolated(Command::new("git").args(args), &self.dir(dir))
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Commit `files` with `message` in `dir`, and return the commit.
    pub(crate) fn commit(&self, dir: &str, message: &str, files: &[&str]) -> String {
        for file in files {
            let path = self.dir(dir).join(file);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders create");
            std::fs::write(&path, format!("{message}\n")).expect("the file writes");
        }
        self.git(dir, &["add", "--all"]);
        self.git(dir, &["commit", "--quiet", "--allow-empty", "-m", message]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// Clone upstream as a run's sandbox has it: no tags, `depth` commits, and
    /// a github.com origin that Git redirects to the local repository.
    pub(crate) fn check_out(&self, depth: usize) {
        let upstream = format!("file://{}", self.dir("upstream").display());
        let depth = format!("--depth={depth}");
        self.git(".", &[
            "clone",
            "--quiet",
            "--no-tags",
            &depth,
            &upstream,
            "work",
        ]);
        self.git("work", &["remote", "set-url", "origin", ORIGIN]);
        self.git("work", &[
            "config",
            &format!("url.{upstream}.insteadOf"),
            ORIGIN,
        ]);
    }

    /// Run the script of command stage `id` in the checkout, as the engine
    /// would: every input reference is a Python string literal.
    pub(crate) fn run(
        &self,
        id: &str,
        inputs: &[(&str, &str)],
        stdin: &str,
        github: Option<&FakeGitHub>,
    ) -> Ran {
        let statement = &self.graph[self
            .graph
            .find(&format!("\n    {id} ["))
            .unwrap_or_else(|| panic!("the workflow has no `{id}`"))..];
        let script = statement
            .split_once("script=\"\n")
            .and_then(|(_, rest)| rest.split_once("\n\"]"))
            .unwrap_or_else(|| panic!("`{id}` has no script"))
            .0;
        assert!(
            !script.contains(['"', '\\']),
            "`{id}` needs unescaping to be read as DOT reads it"
        );
        let mut script = script.to_string();
        while let Some((_, rest)) = script.split_once("{{ inputs.") {
            let name = rest
                .split_once(" }}")
                .expect("an input reference ends")
                .0
                .to_string();
            let default = self.inputs.get(&name).and_then(toml::Value::as_str);
            let given = inputs.iter().find(|(input, _)| *input == name);
            let value = given.map_or(default.unwrap_or_default(), |(_, value)| *value);
            script = script.replace(
                &format!("{{{{ inputs.{name} }}}}"),
                &Value::from(value).to_string(),
            );
        }
        assert!(!script.contains("{{"), "`{id}` has an unknown template");
        let input = self.dir("stdin");
        std::fs::write(&input, stdin).expect("stdin writes");
        let mut command = Command::new("python3");
        isolated(command.args(["-c", &script]), &self.dir("work"))
            .env_remove("GITHUB_TOKEN")
            .stdin(Stdio::from(
                std::fs::File::open(&input).expect("stdin opens"),
            ));
        if let Some(github) = github {
            command.envs(github.env());
        }
        let output = command.output().expect("python3 runs");
        Ran {
            ok:     output.status.success(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            ),
        }
    }
}

pub(crate) fn isolated<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .env("no_proxy", "*")
}
