//! `fabro user`: the server's users and who is an admin.

use anyhow::{Result, bail};
use cli_table::format::{Border, Separator};
use cli_table::{Cell, CellStruct, Style, Table};
use fabro_api::types::{ServerUser, SetUserAdminRequest};
use fabro_util::terminal::Styles;

use crate::args::{UserAdminCommand, UserCommand, UserNamespace};
use crate::command_context::CommandContext;
use crate::shared::print_json_pretty;

pub(crate) async fn dispatch(ns: UserNamespace, base_ctx: &CommandContext) -> Result<()> {
    let ctx = base_ctx.with_target(&ns.target)?;
    match ns.command {
        UserCommand::List(_) => list_command(&ctx).await,
        UserCommand::Admin(admin) => match admin.command {
            UserAdminCommand::Grant(args) => set_admin(&ctx, &args.login, true).await,
            UserAdminCommand::Revoke(args) => set_admin(&ctx, &args.login, false).await,
        },
    }
}

async fn list_command(ctx: &CommandContext) -> Result<()> {
    let client = ctx.server().await?;
    let users = client.list_users().await?;
    if ctx.json_output() {
        print_json_pretty(&users)?;
        return Ok(());
    }
    if users.is_empty() {
        fabro_util::printerr!(ctx.printer(), "No users have signed in.");
        return Ok(());
    }
    let use_color = Styles::detect_stdout().use_color;
    let title: Vec<CellStruct> = vec![
        "LOGIN".cell().bold(use_color),
        "ADMIN".cell().bold(use_color),
        "ISSUER".cell().bold(use_color),
    ];
    let rows: Vec<Vec<CellStruct>> = users
        .iter()
        .map(|user| {
            vec![
                user.login.clone().cell().bold(use_color),
                user.admin_source.to_string().cell(),
                user.issuer.clone().cell(),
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

/// The one user whose login is `login`.
fn find_user<'a>(users: &'a [ServerUser], login: &str) -> Result<&'a ServerUser> {
    let mut matches = users.iter().filter(|user| user.login == login);
    let Some(user) = matches.next() else {
        bail!("no user with login `{login}` has signed in to this server");
    };
    if matches.next().is_some() {
        bail!("more than one user has the login `{login}`");
    }
    Ok(user)
}

async fn set_admin(ctx: &CommandContext, login: &str, admin: bool) -> Result<()> {
    let client = ctx.server().await?;
    let users = client.list_users().await?;
    let user = find_user(&users, login)?;
    let updated = client
        .set_user_admin(SetUserAdminRequest {
            issuer: user.issuer.clone(),
            subject: user.subject.clone(),
            admin,
        })
        .await?;
    if ctx.json_output() {
        print_json_pretty(&updated)?;
    } else if admin {
        fabro_util::printerr!(ctx.printer(), "{login} is an admin");
    } else if updated.is_admin {
        fabro_util::printerr!(
            ctx.printer(),
            "{login} is no longer an admin by row, but is still named in [server.auth] admins"
        );
    } else {
        fabro_util::printerr!(ctx.printer(), "{login} is no longer an admin");
    }
    Ok(())
}
