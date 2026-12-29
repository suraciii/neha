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
) -> Result<Value, ApiError> {
    let mut value = serde_json::to_value(bot).map_err(json_error)?;
    // Existing projection rows are not rebuilt when this rule lands. Hide any
    // departed named Users in both the owner's and a shared reader's view.
    value["access"] = serde_json::to_value(
        bot.access
            .clone()
            .normalized(|user| state.users.contains_key(&user)),
    )
    .map_err(json_error)?;
    value["usage"] = serde_json::to_value(usage).map_err(json_error)?;
    value["viewer_chat"] = json!(state.chat_with(bot.id, viewer).map(|chat| chat.id));
    value["primary"] = json!(viewer == bot.owner && primary == Some(bot.id));
    if viewer != bot.owner {
        value["full_access"] = json!(false);
        value["grants"] = json!([]);
        value["read_grants"] = json!([]);
        value["computer_access"] = json!({});
        value["granted_computers"] = json!([]);
        if let Some(object) = value.as_object_mut() {
            // The folder name belongs to the owner's Computer Workspace; a
            // shared reader sees the same shape as a Bot recorded before names
            // were locked.
            object.remove("working_dir");
            // Owner-only guidance: another reader learns neither how many
            // memories the owner keeps nor which Model the Bot uses.
            object.remove("owner_memory_count");
            object.remove("uses_personal_model");
        }
    } else {
        value["granted_computers"] = json!(state.granted_computers(bot.id));
        value["owner_memory_count"] = json!(owner_memory_counts.get(&bot.id).copied().unwrap_or(0));
        value["uses_personal_model"] = json!(state.bot_uses_personal_model(bot));
        hide_unreadable_workspace_dir(state, bot.computer, &mut value);
    }

    Ok(value)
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

/// Removes `workspace_dir` from a Bot view when its Computer cannot serve
/// that folder.
fn hide_unreadable_workspace_dir(state: &State, computer: Id, value: &mut Value) {
    if !workspace_folder_visible(state, computer)
        && let Some(object) = value.as_object_mut()
    {
        object.remove("working_dir");
    }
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
    read(context.core.state, |state| {
        let primary = state.primary_bot(account.id);
        let bots: Vec<Value> = state
            .bots
            .values()
            .filter(|bot| bot.access.allows(bot.owner, account.id))
            .map(|bot| {
                viewed_bot(
                    state,
                    bot,
                    account.id,
                    primary,
                    usages.get(&bot.id).copied().unwrap_or_default(),
                    &owner_memory_counts,
                )
            })
            .collect::<Result<_, ApiError>>()?;
        Ok(Value::Array(bots))
    })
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
    read(context.core.state, |state| {
        let bot = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let chat = state
            .chat_with(bot.id, account.id)
            .map(|chat| {
                let mut chat = chat.clone();
                chat.background = Some(state.background_for_chat(chat.id, Some(account.id)));
                chat
            })
            .map(serde_json::to_value)
            .transpose()
            .map_err(json_error)?;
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
        crate::computer::roster::fill_computer_roster(state, &mut computer, account.id);
        Ok(json!({
            "bot": viewed_bot(
                state,
                bot,
                account.id,
                primary,
                usage,
                &owner_memory_counts,
            )?,
            "computer": computer,
            "chat": chat,
        }))
    })
}
