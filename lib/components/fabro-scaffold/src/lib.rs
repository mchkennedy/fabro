//! Project scaffolding: the workflow packs `fabro repo init` writes, and the
//! read-only detection that tailors them to an existing repository.
//!
//! The crate renders and writes files. It does not validate workflows: the
//! caller stages the rendered files and checks them with the engine before
//! [`write::write_files`] touches the repository.

pub mod detect;
mod guard;
pub mod overrides;
pub mod preset;
pub mod profile;
pub mod render;
pub mod write;

pub use overrides::{CommandOverride, CommandSlot, OverrideError, apply_overrides};
pub use preset::Stack;
pub use profile::{
    Command, CommandSource, Commands, Confidence, Ecosystem, EcosystemKind, Profile, RepoFacts,
};
pub use render::{
    ChangelogPath, GatePolicy, Gates, Pack, PullRequests, RenderedFile, ScaffoldRequest, render,
};
pub use write::{ExistingFile, WriteReport, existing_file, write_files};

/// A failure to scaffold a project.
#[derive(Debug, thiserror::Error)]
pub enum ScaffoldError {
    #[error("template `{template}` failed to render")]
    Render {
        template: String,
        #[source]
        source:   minijinja::Error,
    },
    #[error("template `{template}` is not valid UTF-8")]
    TemplateEncoding { template: String },
    #[error("cannot quote `{value}` for a shell")]
    Quote {
        value:  String,
        #[source]
        source: shlex::QuoteError,
    },
    #[error("invalid gate setting `{value}`: {reason}")]
    Gates { value: String, reason: String },
    #[error("invalid changelog path `{value}`: {reason}")]
    ChangelogPath { value: String, reason: String },
    #[error("refusing to write {path}: `{component}` is a symlink")]
    Symlink {
        path:      String,
        component: String,
    },
    #[error("failed to write {path}")]
    Write {
        path:   String,
        #[source]
        source: std::io::Error,
    },
}
