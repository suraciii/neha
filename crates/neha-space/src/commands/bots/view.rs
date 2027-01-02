//! Reading Bots: the usage and folder fields a viewer may see, the list,
//! and one Bot with its Computer and the caller's Chat.

use super::*;

/// Reads one Bot's retained token usage together with caller-scoped ledger costs.
pub(super) async fn bot_usage_for_caller(
    context: &BotsEnv<'_>,
    acting_user: Id,
    bot: Id,
) -> Result<BotUsage, ApiError> {
    let now = context.core.expiry.clock().now();
    let usage = context
        .core
        .store
        .reader()
        .bot_usage(bot, now)
        .await
        .map_err(store_error)?;
    let mut map = std::collections::HashMap::from([(bot, usage)]);
    neha_record::billing::fill_bot_usage_costs(
        context.core.store.backend(),
        acting_user,
        Some(bot),
        now,
        &mut map,
    )
    .await;
    Ok(map.remove(&bot).unwrap_or_default())
}

/// Returns a Bot as one User reads it.
///
/// The owner reads every field. Another User reads the Bot they may use, and
/// learns which Chat is theirs; the owner's local file access stays the
/// owner's.
pub(super) fn viewed_bot(
    state: &State,
    bot: &BotView,
    viewer: Id,
    primary: Option<Id>,
    usage: BotUsage,
    owner_memory_counts: &HashMap<Id, u32>,
) -> Result<BotListEntry, ApiError> {
    let mut view = bot.clone();
    // Existing projection rows are not rebuilt when this rule lands. Hide any
    // departed named Users in both the owner's and a shared reader's view.
    view.access = view
        .access
        .normalized(|user| state.users.contains_key(&user));
    view.usage = usage;
    let viewer_chat = state.chat_with(bot.id, viewer).map(|chat| chat.id);
    let primary = Some(viewer == bot.owner && primary == Some(bot.id));
    if viewer != bot.owner {
        view.full_access = false;
        view.grants = Vec::new();
        view.read_grants = Vec::new();
        view.computer_access = HashMap::new();
        view.granted_computers = Vec::new();
        // The folder name belongs to the owner's Computer Workspace; a shared
        // reader sees the same shape as a Bot recorded before names were
        // locked. Owner-only guidance stays the owner's: another reader
        // learns neither how many memories the owner keeps nor which Model
        // the Bot uses.
        view.working_dir = None;
        view.owner_memory_count = None;
        view.uses_personal_model = None;
    } else {
        view.granted_computers = state.granted_computers(bot.id);
        view.owner_memory_count = Some(owner_memory_counts.get(&bot.id).copied().unwrap_or(0));
        view.uses_personal_model = Some(state.bot_uses_personal_model(bot));
        if !workspace_folder_visible(state, bot.computer) {
            view.working_dir = None;
        }
    }

    Ok(BotListEntry {
        bot: view,
        viewer_chat,
        primary,
    })
}

/// Whether a Bot's locked folder name matches the folder its Computer serves.
///
/// An SSH Computer runs on another machine and has no reachable local folder
/// name to show, so its locked name is hidden. A Local Computer and an offline
/// or unknown Computer keep the name.
pub(super) fn workspace_folder_visible(state: &State, computer: Id) -> bool {
    !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "ssh")
}

/// Returns the folder names one Computer reserves in its Workspace, so a new
/// Bot there never inherits another Bot's files, including a deleted Bot's.
///
/// `folders` restricts the lookup to those candidate names; an empty list
/// reads every reservation the Computer holds. The reservation table stores
/// full-Unicode-lowercased names, which is what this returns.
pub(super) async fn bot_workspace_existing_dirs(
    context: &crate::commands::WorkspaceEnv<'_>,
    computer: Id,
    folders: Vec<String>,
) -> Result<Vec<String>, ApiError> {
    let reservations = context
        .core
        .store
        .reader()
        .bot_workspace_dir_reservations(computer, folders)
        .await
        .map_err(store_error)?;
    Ok(reservations.into_keys().collect())
}

/// Returns the at most three deterministic folder names one Bot's name derives
/// on its Computer, lowercased for the reservation lookup.
pub(super) fn bot_workspace_dir_candidates(name: &str, bot: Id) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for _ in 0..3 {
        let next = neha::folder::derive_bot_workspace_dir(name, bot, &candidates);
        if candidates.iter().any(|known| known == &next) {
            break;
        }
        candidates.push(next);
    }
    let mut lowered: Vec<String> = candidates
        .into_iter()
        .map(|folder| folder.to_lowercase())
        .collect();
    lowered.dedup();
    lowered
}

/// Lists the Bots the account may use, in projection order.
pub(crate) async fn bot_list(
    context: &BotsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let now = context.core.expiry.clock().now();
    let mut usages = context
        .core
        .store
        .reader()
        .bot_usages(now)
        .await
        .map_err(store_error)?;
    neha_record::billing::fill_bot_usage_costs(
        context.core.store.backend(),
        account.id,
        None,
        now,
        &mut usages,
    )
    .await;
    let owner_memory_counts = context
        .core
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    let (mut entries, pairs) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let primary = state.primary_bot(account.id);
        let mut entries = Vec::new();
        let mut pairs = Vec::new();
        for bot in state
            .bots
            .values()
            .filter(|bot| bot.access.allows(bot.owner, account.id))
        {
            pairs.extend(bot.mcps.iter().map(|server| (*server, bot.id)));
            entries.push(viewed_bot(
                &state,
                bot,
                account.id,
                primary,
                usages.get(&bot.id).copied().unwrap_or_default(),
                &owner_memory_counts,
            )?);
        }
        (entries, pairs)
    };
    let present = context
        .secrets
        .provider_keys
        .bot_mcp_credentials_present(&pairs)
        .await
        .map_err(|_| ApiError::internal("cannot read the Bot's MCP credentials"))?;
    for entry in &mut entries {
        let credentials: Vec<Id> = entry
            .bot
            .mcps
            .iter()
            .copied()
            .filter(|server| present.contains(&(*server, entry.bot.id)))
            .collect();
        entry.bot.mcp_bot_credentials = credentials;
    }
    Outcome::read(entries)
}

/// Reads one Bot with its Computer and the caller's Chat.
pub(crate) async fn bot_show(
    context: &BotsEnv<'_>,
    account: &Account,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let usage = bot_usage_for_caller(context, account.id, bot).await?;
    let owner_memory_counts = context
        .core
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    let (mut shown, pairs) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let chat = state.chat_with(bot.id, account.id).map(|chat| {
            let mut chat = chat.clone();
            chat.background = Some(state.background_for_chat(chat.id, Some(account.id)));
            chat
        });
        let primary = state.primary_bot(account.id);
        let mut computer = viewed_computer_for(
            computer,
            context.computers.runtime,
            context.computers.links,
            context.computers.ssh,
            context.computers.worker.map(AsRef::as_ref),
            context.computers.compute_meter,
            bot.owner,
            account.id,
        );
        crate::computer::roster::fill_computer_roster(&state, &mut computer, account.id);
        let pairs = bot
            .mcps
            .iter()
            .map(|server| (*server, bot.id))
            .collect::<Vec<_>>();
        (
            BotShowResult {
                bot: viewed_bot(
                    &state,
                    bot,
                    account.id,
                    primary,
                    usage,
                    &owner_memory_counts,
                )?,
                computer,
                chat,
            },
            pairs,
        )
    };
    let present = context
        .secrets
        .provider_keys
        .bot_mcp_credentials_present(&pairs)
        .await
        .map_err(|_| ApiError::internal("cannot read the Bot's MCP credentials"))?;
    let credentials: Vec<Id> = shown
        .bot
        .bot
        .mcps
        .iter()
        .copied()
        .filter(|server| present.contains(&(*server, shown.bot.bot.id)))
        .collect();
    shown.bot.bot.mcp_bot_credentials = credentials;
    Outcome::read(shown)
}
