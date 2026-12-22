//! `fabro acp credentials`: your own credentials for ACP agents.
//!
//! A value is read from stdin, or from a hidden prompt when stdin is a
//! terminal, and never from an argument, so it stays out of shell history.

#![expect(
    clippy::disallowed_types,
    reason = "sync CLI `acp credentials set`: reads the value from stdin via blocking std::io::Read"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "sync CLI `acp credentials set`: reads the value from std::io::stdin"
)]

use std::collections::HashMap;
use std::io::{IsTerminal, Read as _};

use anyhow::{Context as _, Result};
use cli_table::format::{Border, Separator};
use cli_table::{Cell, CellStruct, Style, Table};
use fabro_api::types::{AcpCredentialStatus, UserAcpCredentialAgent};
use fabro_util::terminal::Styles;
use tokio::task::spawn_blocking;

use crate::args::{AcpCommand, AcpCredentialsCommand, AcpCredentialsSetArgs, AcpNamespace};
use crate::command_context::CommandContext;
use crate::shared::print_json_pretty;
use crate::shared::provider_auth::prompt_password;

pub(crate) async fn dispatch(ns: AcpNamespace, base_ctx: &CommandContext) -> Result<()> {
    let ctx = base_ctx.with_target(&ns.target)?;
    match ns.command {
        AcpCommand::Credentials(credentials) => match credentials.command {
            AcpCredentialsCommand::List(_) => list_command(&ctx).await,
            AcpCredentialsCommand::Set(args) => set_command(&ctx, &args).await,
            AcpCredentialsCommand::Remove(args) => remove_command(&ctx, &args.agent).await,
        },
    }
}

/// What a user reads for an agent's status.
fn status_text(agent: &UserAcpCredentialAgent) -> &'static str {
    match agent.status {
        AcpCredentialStatus::Available if agent.slots.is_empty() => "available",
        AcpCredentialStatus::Available => "connected",
        AcpCredentialStatus::NoCredentials => "missing (runs use the API agent)",
        AcpCredentialStatus::AgentHasNoSlots => "no slot (an admin must name one)",
        AcpCredentialStatus::NoActingUser | AcpCredentialStatus::InlineAgent => "unavailable",
    }
}

async fn list_command(ctx: &CommandContext) -> Result<()> {
    let client = ctx.server().await?;
    let agents = client.list_user_acp_credentials().await?;
    if ctx.json_output() {
        print_json_pretty(&agents)?;
        return Ok(());
    }
    if agents.is_empty() {
        fabro_util::printerr!(ctx.printer(), "This server has no ACP agents.");
        return Ok(());
    }
    let use_color = Styles::detect_stdout().use_color;
    let title: Vec<CellStruct> = vec![
        "AGENT".cell().bold(use_color),
        "STATUS".cell().bold(use_color),
        "SLOTS".cell().bold(use_color),
    ];
    let rows: Vec<Vec<CellStruct>> = agents
        .iter()
        .map(|agent| {
            let slots = agent
                .slots
                .iter()
                .map(|slot| {
                    format!(
                        "{} ({})",
                        slot.name,
                        if slot.set { "set" } else { "not set" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            vec![
                agent.agent_id.clone().cell().bold(use_color),
                status_text(agent).cell(),
                slots.cell(),
            ]
        })
        .collect();
    let table = rows
        .table()
        .title(title)
        .color_choice(if use_color {
            cli_table::ColorChoice::Auto
        } else {
            cli_table::ColorChoice::Never
        })
        .border(Border::builder().build())
        .separator(Separator::builder().build());
    fabro_util::printout!(ctx.printer(), "{}", table.display()?);
    Ok(())
}

async fn read_value(name: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        let prompt = format!("Value for {name}");
        let value = spawn_blocking(move || prompt_password(&prompt)).await??;
        anyhow::ensure!(!value.is_empty(), "the value is empty");
        return Ok(value);
    }
    spawn_blocking(|| {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .context("failed to read the value from stdin")?;
        let trimmed = raw.trim_end_matches(['\r', '\n']).to_string();
        anyhow::ensure!(!trimmed.is_empty(), "the value from stdin is empty");
        Ok(trimmed)
    })
    .await?
}

async fn set_command(ctx: &CommandContext, args: &AcpCredentialsSetArgs) -> Result<()> {
    let value = read_value(&args.name).await?;
    let client = ctx.server().await?;
    let agent = client
        .set_user_acp_credentials(&args.agent, HashMap::from([(args.name.clone(), value)]))
        .await?;
    if ctx.json_output() {
        print_json_pretty(&agent)?;
    } else {
        fabro_util::printerr!(
            ctx.printer(),
            "Stored {} for {}: {}",
            args.name,
            agent.agent_id,
            status_text(&agent)
        );
    }
    Ok(())
}

async fn remove_command(ctx: &CommandContext, agent: &str) -> Result<()> {
    let client = ctx.server().await?;
    client.delete_user_acp_credentials(agent).await?;
    if ctx.json_output() {
        print_json_pretty(&serde_json::json!({ "agent_id": agent, "removed": true }))?;
    } else {
        fabro_util::printerr!(ctx.printer(), "Removed your credentials for {agent}");
    }
    Ok(())
}
