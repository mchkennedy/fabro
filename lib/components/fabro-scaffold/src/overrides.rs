//! Edits to detected commands, sent by a caller that may not be trusted.
//!
//! The web wizard never sends a [`Profile`]: the server detects one itself and
//! applies the user's edits as overrides. A command string is then the only
//! text from the caller that reaches a generated file, so each one is checked
//! before it is applied.

use serde::{Deserialize, Serialize};

use crate::profile::{Command, CommandSource, Confidence, EcosystemKind, Profile};

/// The longest command an override may set.
pub const MAX_OVERRIDE_LEN: usize = 2_000;

/// A command slot a caller may edit. The toolchain installer is not one: the
/// CLI does not offer it for editing either.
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
pub enum CommandSlot {
    Setup,
    FormatCheck,
    Build,
    Lint,
    Typecheck,
    Test,
}

/// Replace one detected command. An empty `run` removes the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOverride {
    /// The root of the ecosystem, as detection reported it.
    pub root: String,
    pub kind: EcosystemKind,
    pub slot: CommandSlot,
    pub run:  String,
}

/// Why an override was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OverrideError {
    #[error("no {kind} project was detected at `{root}`")]
    UnknownEcosystem { root: String, kind: EcosystemKind },
    #[error("the {slot} command for {kind} at `{root}` is set more than once")]
    Duplicate {
        root: String,
        kind: EcosystemKind,
        slot: CommandSlot,
    },
    #[error("the {slot} command is longer than {MAX_OVERRIDE_LEN} characters")]
    TooLong { slot: CommandSlot },
    #[error("the {slot} command must be a single line without control characters")]
    ControlCharacter { slot: CommandSlot },
    #[error("the {slot} command may not contain template syntax (`{{{{`, `{{%` or `{{#`)")]
    TemplateSyntax { slot: CommandSlot },
}

impl CommandOverride {
    /// Check the command text on its own, without a profile.
    pub fn validate_text(&self) -> Result<(), OverrideError> {
        let slot = self.slot;
        if self.run.chars().count() > MAX_OVERRIDE_LEN {
            return Err(OverrideError::TooLong { slot });
        }
        if self.run.chars().any(char::is_control) {
            return Err(OverrideError::ControlCharacter { slot });
        }
        // The engine renders `{{ ... }}` in a script when a run is created,
        // so an edit could otherwise read `{{ secrets.* }}` into a command.
        if ["{{", "{%", "{#"]
            .iter()
            .any(|marker| self.run.contains(marker))
        {
            return Err(OverrideError::TemplateSyntax { slot });
        }
        Ok(())
    }
}

/// Apply `overrides` to `profile`. Every override is checked before any is
/// applied, so a refused list leaves the profile unchanged.
pub fn apply_overrides(
    profile: &mut Profile,
    overrides: &[CommandOverride],
) -> Result<(), OverrideError> {
    let mut targets = Vec::with_capacity(overrides.len());
    for (position, edit) in overrides.iter().enumerate() {
        edit.validate_text()?;
        let index = profile
            .ecosystems
            .iter()
            .position(|ecosystem| ecosystem.kind == edit.kind && ecosystem.root == edit.root)
            .ok_or_else(|| OverrideError::UnknownEcosystem {
                root: edit.root.clone(),
                kind: edit.kind,
            })?;
        if overrides[..position].iter().any(|other| {
            other.kind == edit.kind && other.root == edit.root && other.slot == edit.slot
        }) {
            return Err(OverrideError::Duplicate {
                root: edit.root.clone(),
                kind: edit.kind,
                slot: edit.slot,
            });
        }
        targets.push(index);
    }
    for (edit, index) in overrides.iter().zip(targets) {
        let commands = &mut profile.ecosystems[index].commands;
        let slot = match edit.slot {
            CommandSlot::Setup => &mut commands.setup,
            CommandSlot::FormatCheck => &mut commands.format_check,
            CommandSlot::Build => &mut commands.build,
            CommandSlot::Lint => &mut commands.lint,
            CommandSlot::Typecheck => &mut commands.typecheck,
            CommandSlot::Test => &mut commands.test,
        };
        let run = edit.run.trim();
        *slot = (!run.is_empty()).then(|| Command::new(run, CommandSource::User, Confidence::High));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::Stack;
    use crate::render::{Gates, Pack, ScaffoldRequest, render};

    fn profile() -> Profile {
        Profile {
            ecosystems: vec![Stack::Rust.ecosystem().unwrap()],
            ..Profile::default()
        }
    }

    fn edit(slot: CommandSlot, run: &str) -> CommandOverride {
        CommandOverride {
            root: ".".to_string(),
            kind: EcosystemKind::Rust,
            slot,
            run: run.to_string(),
        }
    }

    #[test]
    fn an_override_replaces_or_removes_a_command() {
        let mut profile = profile();
        apply_overrides(&mut profile, &[
            edit(CommandSlot::Test, "  make test  "),
            edit(CommandSlot::Lint, ""),
        ])
        .unwrap();
        let commands = &profile.ecosystems[0].commands;
        let test = commands.test.as_ref().unwrap();
        assert_eq!(test.run, "make test");
        assert_eq!(test.source, CommandSource::User);
        assert_eq!(test.evidence, None);
        assert_eq!(commands.lint, None);
    }

    #[test]
    fn an_override_must_name_a_detected_ecosystem() {
        let mut profile = profile();
        let mut wrong_root = edit(CommandSlot::Test, "x");
        wrong_root.root = "services/api".to_string();
        assert!(matches!(
            apply_overrides(&mut profile, &[wrong_root]),
            Err(OverrideError::UnknownEcosystem { .. })
        ));
        let mut wrong_kind = edit(CommandSlot::Test, "x");
        wrong_kind.kind = EcosystemKind::Node;
        assert!(matches!(
            apply_overrides(&mut profile, &[wrong_kind]),
            Err(OverrideError::UnknownEcosystem { .. })
        ));
    }

    #[test]
    fn multi_line_control_and_template_text_is_refused_and_nothing_applies() {
        let original = profile();
        for run in [
            "cargo test\nrm -rf /",
            "cargo test\r",
            "cargo\ttest",
            "echo \u{1b}[31m",
            "echo {{ secrets.GITHUB_TOKEN }}",
            "echo {% raw %}",
            "echo {# comment #}",
        ] {
            let mut profile = original.clone();
            let error = apply_overrides(&mut profile, &[
                edit(CommandSlot::Build, "make build"),
                edit(CommandSlot::Test, run),
            ])
            .unwrap_err();
            assert!(
                matches!(
                    error,
                    OverrideError::ControlCharacter { .. } | OverrideError::TemplateSyntax { .. }
                ),
                "{run:?}: {error:?}"
            );
            assert_eq!(profile, original, "{run:?} applied part of the list");
        }
    }

    #[test]
    fn an_overlong_or_repeated_override_is_refused() {
        let mut profile = profile();
        let long = "x".repeat(MAX_OVERRIDE_LEN + 1);
        assert!(matches!(
            apply_overrides(&mut profile, &[edit(CommandSlot::Test, &long)]),
            Err(OverrideError::TooLong { .. })
        ));
        assert!(matches!(
            apply_overrides(&mut profile, &[
                edit(CommandSlot::Test, "a"),
                edit(CommandSlot::Test, "b"),
            ]),
            Err(OverrideError::Duplicate { .. })
        ));
    }

    #[test]
    fn override_text_with_quotes_stays_inside_the_generated_script() {
        let mut profile = profile();
        apply_overrides(&mut profile, &[edit(
            CommandSlot::Test,
            r#"cargo test" ] evil [shape="box"#,
        )])
        .unwrap();
        let files = render(&ScaffoldRequest {
            pack: Pack::Sdlc,
            project_name: "demo".to_string(),
            gates: Gates::default(),
            pull_requests: crate::PullRequests::default(),
            changelog: None,
            profile,
        })
        .unwrap();
        let checks = files
            .iter()
            .find(|file| file.path == ".fabro/workflows/_shared/checks.fabro")
            .unwrap();
        let graph = fabro_dot::WorkflowGraph::parse("checks.fabro", &checks.contents).unwrap();
        assert_eq!(graph.node_count(), 5, "the override added a node");
        assert!(
            checks
                .contents
                .contains(r#"cargo test\" ] evil [shape=\"box"#)
        );
    }
}
