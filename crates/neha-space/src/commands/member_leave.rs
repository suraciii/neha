//! Trusted disposal of the local resources a delegated Member leaves behind.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, PageAccess, PageTransferred, UserRemoved};
use serde_json::json;

use crate::identity::Account;
use crate::server::{ApiError, SpaceServer, identity_error};
use crate::state::RunStatus;

use super::{
    CommandContext, Outcome, append, append_confirming,
    bots::bot_delete,
    computers::{computer_delete_for_member_leave, computer_revoke},
    mcp::mcp_remove,
    page::page_delete,
    standing::remove as standing_remove,
    stop_end_events,
    vault::vault_remove,
};

/// Disposes of one delegated Member's resources without pretending the hosting
/// layer is a Space caller. Each command is authored by the Member whose
/// resource it removes; the final `UserRemoved` event transfers Pages and
/// Groups according to the Space contract.
pub(crate) async fn remove(server: &SpaceServer, subject: &str) -> Result<(), ApiError> {
    let Some(account) = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, subject)
        .await
        .map_err(identity_error)?
    else {
        return Ok(());
    };
    let context = server.command_context();
    let exists = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .contains_key(&account.id);
    if !exists {
        return Ok(());
    }
    let owner = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .values()
        .find(|user| user.role.owns())
        .map(|user| user.id)
        .ok_or_else(|| ApiError::internal("the Space has no Owner"))?;

    let standing = owned_work(&context, account.id);
    for work in standing {
        let outcome = standing_remove(
            &context,
            &account,
            command("standing", account.id, work),
            fingerprint("standing", account.id, work),
            work,
        )
        .await?;
        broadcast(&context, &outcome);
    }

    // Pages move before their author Bot is deleted: Bot deletion removes its
    // editable Pages, while a transferred read-only archive survives.
    for page in private_pages(&context, account.id) {
        let outcome = page_delete(
            &context,
            &account,
            command("page", account.id, page),
            fingerprint("page", account.id, page),
            page,
        )
        .await?;
        broadcast(&context, &outcome);
    }
    for page in shared_pages(&context, account.id) {
        let draft = EventDraft::new(
            EventKind::PageTransferred,
            Author::User(account.id),
            serde_json::to_value(PageTransferred {
                page,
                from: account.id,
                to: owner,
            })
            .map_err(super::json_error)?,
        );
        let appended = append(
            context.store,
            context.state,
            command("page-transfer", account.id, page),
            fingerprint("page-transfer", account.id, page),
            vec![draft],
            Some(json!({"page": page, "from": account.id, "to": owner})),
            None,
        )
        .await?;
        if !appended.existing {
            broadcast(
                &context,
                &Outcome {
                    committed: appended.events.last().map(|event| event.seq),
                    result: json!({"page": page, "from": account.id, "to": owner}),
                    queued: Vec::new(),
                    events: appended.events,
                },
            );
        }
    }

    let bots = owned_bots(&context, account.id);
    for bot in bots {
        let outcome = bot_delete(
            &context,
            &account,
            command("bot", account.id, bot),
            fingerprint("bot", account.id, bot),
            bot,
        )
        .await?;
        broadcast(&context, &outcome);
    }

    stop_member_runs(&context, &account).await?;

    for computer in owned_computers(&context, account.id) {
        let kind = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .computers
            .get(&computer)
            .map(|view| view.kind.clone())
            .ok_or_else(|| ApiError::internal("a Computer vanished during leave"))?;
        let outcome = if kind == "local" {
            computer_revoke(&context, &account, computer).await?
        } else {
            computer_delete_for_member_leave(
                &context,
                &account,
                command("computer", account.id, computer),
                fingerprint("computer", account.id, computer),
                computer,
            )
            .await?
        };
        broadcast(&context, &outcome);
    }

    for entry in owned_vault_entries(&context, account.id) {
        let outcome = vault_remove(
            &context,
            &account,
            command("vault", account.id, entry),
            fingerprint("vault", account.id, entry),
            entry,
        )
        .await?;
        broadcast(&context, &outcome);
    }

    for server_id in personal_mcp_servers(&context, account.id) {
        // Remove the secret before the record event. If the append then fails,
        // the server remains listed without its credential and the retry can
        // safely finish; a secret is never stranded behind a removed server.
        context.secrets.discard_mcp_server(server_id).map_err(|_| {
            ApiError::internal("a personal MCP server's credentials could not be removed")
        })?;
        let outcome = mcp_remove(
            &context,
            &account,
            command("mcp", account.id, server_id),
            fingerprint("mcp", account.id, server_id),
            server_id,
        )
        .await?;
        context.secrets.discard_mcp_server(server_id).map_err(|_| {
            ApiError::internal("a personal MCP server's credentials could not be removed")
        })?;
        broadcast(&context, &outcome);
    }

    // A Space MCP server survives, but the departing Member's personal
    // credential slot does not. Missing slots are already clean.
    for server_id in context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .mcps
        .iter()
        .map(|server| server.server)
        .collect::<Vec<_>>()
    {
        context
            .secrets
            .remove_mcp_credential(server_id, Some(account.id))
            .map_err(|_| ApiError::internal("an MCP credential slot could not be removed"))?;
    }

    let draft = EventDraft::new(
        EventKind::UserRemoved,
        Author::User(account.id),
        serde_json::to_value(UserRemoved {
            user: account.id,
            owner,
        })
        .map_err(super::json_error)?,
    );
    let appended = append(
        context.store,
        context.state,
        command("membership", account.id, account.id),
        fingerprint("membership", account.id, account.id),
        vec![draft],
        Some(json!({"user": account.id, "left": true})),
        None,
    )
    .await?;
    if !appended.existing {
        broadcast(
            &context,
            &Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result: json!({"user": account.id, "left": true}),
                queued: Vec::new(),
                events: appended.events,
            },
        );
    }
    Ok(())
}

fn command(kind: &str, account: Id, resource: Id) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"member-leave",
            kind.as_bytes(),
            account.as_uuid().as_bytes(),
            resource.as_uuid().as_bytes(),
        ],
    )
}

fn fingerprint(kind: &str, account: Id, resource: Id) -> String {
    format!("member-leave:{kind}:{account}:{resource}")
}

fn broadcast(context: &CommandContext<'_>, outcome: &Outcome) {
    for event in &outcome.events {
        let _ = context.events.send(event.clone());
    }
}

fn owned_work(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    let mut work = context
        .state
        .lock()
        .expect("leave state lock")
        .standing_work
        .values()
        .filter(|work| work.creator == account)
        .map(|work| work.work)
        .collect::<Vec<_>>();
    work.sort_unstable();
    work
}

fn owned_bots(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    let mut bots = context
        .state
        .lock()
        .expect("leave state lock")
        .bots
        .values()
        .filter(|bot| bot.owner == account)
        .map(|bot| bot.id)
        .collect::<Vec<_>>();
    bots.sort_unstable();
    bots
}

fn owned_computers(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    let mut computers = context
        .state
        .lock()
        .expect("leave state lock")
        .computers
        .values()
        .filter(|computer| computer.owner == account)
        .map(|computer| computer.id)
        .collect::<Vec<_>>();
    computers.sort_unstable();
    computers
}

fn owned_vault_entries(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    context
        .state
        .lock()
        .expect("leave state lock")
        .vault
        .iter()
        .filter(|entry| entry.owner == account)
        .map(|entry| entry.entry)
        .collect()
}

fn personal_mcp_servers(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    context
        .state
        .lock()
        .expect("leave state lock")
        .mcps
        .iter()
        .filter(|server| {
            server.scope == neha::record::McpScope::User && server.user == Some(account)
        })
        .map(|server| server.server)
        .collect()
}

fn private_pages(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    context
        .state
        .lock()
        .expect("leave state lock")
        .pages
        .iter()
        .filter_map(|(id, page)| {
            (page.view.owner == account && page.view.access == PageAccess::OwnerOnly).then_some(*id)
        })
        .collect()
}

fn shared_pages(context: &CommandContext<'_>, account: Id) -> Vec<Id> {
    context
        .state
        .lock()
        .expect("leave state lock")
        .pages
        .iter()
        .filter_map(|(id, page)| {
            (page.view.owner == account
                && page.view.access != PageAccess::OwnerOnly
                && !page.view.read_only)
                .then_some(*id)
        })
        .collect()
}

async fn stop_member_runs(context: &CommandContext<'_>, account: &Account) -> Result<(), ApiError> {
    let bots = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut bots = state
            .runs
            .values()
            .filter(|run| {
                run.acting == account.id
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .map(|run| run.bot)
            .collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    if bots.is_empty() {
        return Ok(());
    }
    let mut admits = Vec::with_capacity(bots.len());
    for bot in &bots {
        admits.push(context.runs.admit(*bot).await);
    }
    let mut gates = Vec::with_capacity(bots.len());
    for bot in &bots {
        gates.push(context.runs.gate(*bot).await);
    }
    let runs = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .runs
            .values()
            .filter(|run| {
                run.acting == account.id
                    && bots.contains(&run.bot)
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    if runs.is_empty() {
        return Ok(());
    }
    let mut drafts = Vec::new();
    let mut confirmations = Vec::new();
    for run in &runs {
        let (mut ended, confirmation) = stop_end_events(context, run)?;
        confirmations.extend(super::maybe_settle_legacy_command(
            run.settles_command,
            run.command,
            confirmation,
        ));
        drafts.append(&mut ended);
    }
    let mut identity = Vec::new();
    for run in &runs {
        identity.extend_from_slice(run.id.as_uuid().as_bytes());
    }
    let command = Id::from_deterministic(
        0,
        &[
            b"member-leave-runs",
            account.id.as_uuid().as_bytes(),
            &identity,
        ],
    );
    let appended = append_confirming(
        context.store,
        context.state,
        command,
        format!("member-leave-runs:{}", account.id),
        drafts,
        Some(json!({"user": account.id, "stopped": true})),
        confirmations,
    )
    .await?;
    if !appended.existing {
        broadcast(
            context,
            &Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result: json!({"user": account.id, "stopped": true}),
                queued: bots,
                events: appended.events,
            },
        );
    }
    Ok(())
}
