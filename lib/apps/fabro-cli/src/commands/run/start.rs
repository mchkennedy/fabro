use anyhow::Result;
use fabro_api::types::{AcpCredentialStatus, RunAgentDefault, UserAcpCredentialAgent};
use fabro_types::{AgentBackend, RunId};
use fabro_util::printer::Printer;

use crate::server_client;

pub(crate) async fn start_run_with_client(
    client: &server_client::Client,
    run_id: &RunId,
    resume: bool,
) -> Result<()> {
    client.start_run(run_id, resume).await.map(|_| ())
}

/// Before a run starts for the caller, say when its stages default to an ACP
/// agent the caller cannot use: those stages will run on the API agent. Best
/// effort: a server that cannot answer gets no line.
pub(crate) async fn warn_if_default_agent_unavailable(
    client: &server_client::Client,
    printer: Printer,
) {
    let Ok(run_default) = client.retrieve_run_agent_default().await else {
        return;
    };
    if run_default.backend != AgentBackend::Acp {
        return;
    }
    let Ok(agents) = client.list_user_acp_credentials().await else {
        return;
    };
    if let Some(line) = default_agent_warning(&run_default, &agents) {
        fabro_util::printerr!(printer, "Warning: {line}");
    }
}

/// The line for a default ACP agent the caller cannot use, if it is one.
fn default_agent_warning(
    run_default: &RunAgentDefault,
    agents: &[UserAcpCredentialAgent],
) -> Option<String> {
    if run_default.backend != AgentBackend::Acp {
        return None;
    }
    let agent_id = run_default.acp_agent_id.as_deref()?;
    let agent = agents.iter().find(|agent| agent.agent_id == agent_id)?;
    let name = if agent.display_name.is_empty() {
        agent.agent_id.as_str()
    } else {
        agent.display_name.as_str()
    };
    let cause = match agent.status {
        AcpCredentialStatus::Available => return None,
        AcpCredentialStatus::NoCredentials => format!("you have no credentials for {name}"),
        AcpCredentialStatus::AgentHasNoSlots => format!("{name} has no credential slot yet"),
        AcpCredentialStatus::NoActingUser | AcpCredentialStatus::InlineAgent => {
            format!("{name} is not available to you")
        }
    };
    Some(format!(
        "{cause}: its stages will run on the API agent (`fabro acp credentials set`)"
    ))
}

#[cfg(test)]
mod tests {
    use fabro_api::types::{AcpCredentialMode, RunAgentDefaultSource};

    use super::*;

    fn acp_default() -> RunAgentDefault {
        RunAgentDefault {
            acp_agent_id: Some("claude".to_string()),
            acp_command:  None,
            backend:      AgentBackend::Acp,
            source:       RunAgentDefaultSource::Web,
        }
    }

    fn agent(status: AcpCredentialStatus) -> UserAcpCredentialAgent {
        UserAcpCredentialAgent {
            agent_id: "claude".to_string(),
            credentials: AcpCredentialMode::PerUser,
            display_name: "Claude Code".to_string(),
            shared_value_discarded: false,
            slots: Vec::new(),
            status,
        }
    }

    #[test]
    fn warns_a_caller_with_no_credentials_for_the_default_agent() {
        assert_eq!(
            default_agent_warning(&acp_default(), &[agent(AcpCredentialStatus::NoCredentials)])
                .as_deref(),
            Some(
                "you have no credentials for Claude Code: its stages will run on the API agent \
                 (`fabro acp credentials set`)"
            ),
        );
    }

    #[test]
    fn says_nothing_when_the_caller_can_use_the_agent_or_the_default_is_the_api() {
        assert_eq!(
            default_agent_warning(&acp_default(), &[agent(AcpCredentialStatus::Available)]),
            None
        );
        let api = RunAgentDefault {
            backend: AgentBackend::Api,
            ..acp_default()
        };
        assert_eq!(
            default_agent_warning(&api, &[agent(AcpCredentialStatus::NoCredentials)]),
            None
        );
    }
}
