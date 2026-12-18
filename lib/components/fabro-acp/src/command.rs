//! Which ACP agent to start: its program, arguments and environment, from
//! the settings that name it.

use std::collections::BTreeMap;

use fabro_types::AgentBackend;
use fabro_types::settings::run::{AcpAgentSettings, RunAgentSettings};

use crate::error::AcpError;

/// How an ACP agent is started: its program, arguments and the environment
/// its config adds; and the model and reasoning effort its settings ask its
/// sessions to run on ([`crate::AcpSession::apply_defaults`]), when they
/// name any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AcpCommand {
    pub program:          String,
    pub args:             Vec<String>,
    pub env:              BTreeMap<String, String>,
    /// The model to select once a session is open.
    pub model:            Option<String>,
    /// The reasoning effort to select once a session is open.
    pub reasoning_effort: Option<String>,
}

impl AcpCommand {
    /// The run's own ACP agent: its `[run.agent.acp]`, when its settings say
    /// `backend = "acp"` and name one. `None` keeps the caller on the API: a
    /// run on ACP that names no agent here leaves each node to name its own.
    pub fn for_run(agent: &RunAgentSettings) -> Result<Option<Self>, AcpError> {
        if agent.backend != Some(AgentBackend::Acp) {
            return Ok(None);
        }
        agent
            .acp
            .as_ref()
            .filter(|acp| acp.names_agent())
            .map(Self::from_settings)
            .transpose()
    }

    /// The command an `[run.agent.acp]` table names: a shell-quoted
    /// `command` line, or a `config` with `command`, `args` and `env`.
    pub fn from_settings(settings: &AcpAgentSettings) -> Result<Self, AcpError> {
        let command = match (&settings.command, &settings.config) {
            (Some(line), None) => Self::from_line(line),
            (None, Some(config)) if !config.command.trim().is_empty() => Ok(Self {
                program: config.command.clone(),
                args: config.args.clone(),
                env: config.env.clone(),
                ..Self::default()
            }),
            (None, Some(_)) => Err(AcpError::InvalidAgent("`config.command` is empty".into())),
            (Some(_), Some(_)) => Err(AcpError::InvalidAgent(
                "set either `command` or `config`, not both".into(),
            )),
            (None, None) => Err(AcpError::InvalidAgent(
                "set `command` or a `config` table".into(),
            )),
        }?;
        Ok(Self {
            model: settings.model.clone(),
            reasoning_effort: settings.reasoning_effort.clone(),
            ..command
        })
    }

    /// The model a record of this agent's work names: the one its session
    /// is on, when the agent says, else the agent itself
    /// ([`Self::display_name`]).
    #[must_use]
    pub fn model_label(&self, model_in_effect: Option<&str>) -> String {
        model_in_effect.map_or_else(|| self.display_name(), str::to_string)
    }

    /// A shell-quoted command line, such as `claude-code-acp --flag`.
    pub fn from_line(line: &str) -> Result<Self, AcpError> {
        let words = shlex::split(line.trim())
            .ok_or_else(|| AcpError::InvalidAgent("`command` has unbalanced quotes".into()))?;
        let mut words = words.into_iter();
        let program = words
            .next()
            .ok_or_else(|| AcpError::InvalidAgent("`command` is empty".into()))?;
        Ok(Self {
            program,
            args: words.collect(),
            ..Self::default()
        })
    }

    /// A short human name for the agent, for records that name the model a
    /// turn ran on: the program and its arguments, shell-quoted.
    #[must_use]
    pub fn display_name(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(|word| shlex::try_quote(word).map_or_else(|_| word.to_string(), Into::into))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[cfg(test)]
mod tests {
    use fabro_types::settings::run::AcpStdioConfig;

    use super::*;

    #[test]
    fn a_command_line_and_a_config_name_the_same_agent() {
        let line = AcpCommand::from_settings(&AcpAgentSettings {
            command: Some("agent --acp 'two words'".into()),
            ..AcpAgentSettings::default()
        })
        .expect("a command line");
        assert_eq!(line.program, "agent");
        assert_eq!(line.args, ["--acp", "two words"]);
        assert_eq!(line.display_name(), "agent --acp 'two words'");
        let config = AcpCommand::from_settings(&AcpAgentSettings {
            config: Some(Box::new(AcpStdioConfig {
                command: "agent".into(),
                args:    vec!["--acp".into()],
                env:     BTreeMap::from([("MODE".into(), "ci".into())]),
            })),
            ..AcpAgentSettings::default()
        })
        .expect("a config");
        assert_eq!(config.args, ["--acp"]);
        assert_eq!(config.env["MODE"], "ci");
        assert_eq!((&config.model, &config.reasoning_effort), (&None, &None));
        let with_defaults = AcpCommand::from_settings(&AcpAgentSettings {
            command: Some("agent".into()),
            model: Some("opus".into()),
            reasoning_effort: Some("high".into()),
            ..AcpAgentSettings::default()
        })
        .expect("a command line with defaults");
        assert_eq!(with_defaults.model.as_deref(), Some("opus"));
        assert_eq!(with_defaults.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(with_defaults.model_label(None), "agent");
        assert_eq!(with_defaults.model_label(Some("opus-5")), "opus-5");
        for bad in [
            AcpAgentSettings::default(),
            AcpAgentSettings {
                command: Some("'unbalanced".into()),
                ..AcpAgentSettings::default()
            },
            AcpAgentSettings {
                command: Some("a".into()),
                config: Some(Box::default()),
                ..AcpAgentSettings::default()
            },
        ] {
            assert!(matches!(
                AcpCommand::from_settings(&bad),
                Err(AcpError::InvalidAgent(_))
            ));
        }
    }

    #[test]
    fn only_a_run_on_acp_with_an_agent_has_its_own_acp_command() {
        let agent = AcpAgentSettings {
            command: Some("agent --acp".into()),
            ..AcpAgentSettings::default()
        };
        let on_acp = RunAgentSettings {
            backend: Some(AgentBackend::Acp),
            acp: Some(agent.clone()),
            ..RunAgentSettings::default()
        };
        assert_eq!(
            AcpCommand::for_run(&on_acp).unwrap().unwrap().program,
            "agent"
        );

        let on_api = RunAgentSettings {
            backend: Some(AgentBackend::Api),
            acp: Some(agent),
            ..RunAgentSettings::default()
        };
        assert_eq!(AcpCommand::for_run(&on_api).unwrap(), None);
        let unset = RunAgentSettings::default();
        assert_eq!(AcpCommand::for_run(&unset).unwrap(), None);
        let nameless = RunAgentSettings {
            backend: Some(AgentBackend::Acp),
            ..RunAgentSettings::default()
        };
        assert_eq!(AcpCommand::for_run(&nameless).unwrap(), None);
    }
}
