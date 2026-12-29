//! The client Memory commands: auditing a Bot's entries and removing one.
//!
//! The Run memory tool execution and prompts stay in the parent module. These
//! handlers reuse the shared views from [`neha_bot::memory`] so a client and a
//! Model read the same entry representation and text-visibility check.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{Author, EventDraft, EventKind};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::memory::{
    MemorySaveRefusal, MemorySaveWrite, memory_entries_for_call, memory_used_json_for_entries,
    plan_memory_save_with_entries,
};
use neha_record::state::{BotView, State};

use neha_space_api::responses::MemoryRemoveResult;

use crate::commands::{
    CommandContext, Outcome, append, json_error, memory_entry_json, memory_limits_json, read,
    recorded_outcome, replay_owned, store_error,
};

/// Lists the memory entries of a Bot its owner reads, and the room each kind
/// has left, from SQL-loaded active memory rows.
pub(crate) fn memory_list_with(
    state: &State,
    bot: &BotView,
    viewer: Id,
    active_entries: &[neha_record::state::MemoryView],
) -> Result<Value, ApiError> {
    let entries: Vec<Value> = active_entries
        .iter()
        .filter(|entry| entry.bot == bot.id && !entry.superseded && !state.memory_orphaned(entry))
        .filter(|entry| viewer == bot.owner || state.reads_memory(entry, viewer))
        .map(|entry| memory_entry_json(state, entry, viewer, false))
        .collect();
    let (scope, scope_id) = if viewer == bot.owner {
        (MemoryScope::Owner, None)
    } else {
        (
            MemoryScope::User,
            state.chat_with(bot.id, viewer).map(|chat| chat.id),
        )
    };

    Ok(json!({
        "entries": entries,
        "used": memory_used_json_for_entries(state, active_entries, bot.id, scope, scope_id),
        "limits": memory_limits_json(),
    }))
}

/// Saves one memory entry from the client.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn memory_save(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    kind: MemoryKind,
    scope: MemoryScope,
    scope_id: Option<Id>,
    text: String,
    replaces: Option<Id>,
) -> Result<Outcome, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::invalid_argument("memory text is empty"));
    }
    let replaces: Vec<Id> = replaces.into_iter().collect();
    let _decisions = context.locks().approvals().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (bot_view, scope, scope_id) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_view = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        match scope {
            MemoryScope::Board => {
                let board = scope_id
                    .ok_or_else(|| ApiError::invalid_argument("a Board entry names its Board"))?;
                state
                    .reads_board(board, account.id)
                    .ok_or_else(|| ApiError::not_found("no such Board"))?;
                if !state.can_act_in_conversation(board, bot, account.id) {
                    return Err(ApiError::forbidden(
                        "Board memory needs Post and a Bot Grant on an active Board",
                    ));
                }
                (bot_view.clone(), scope, Some(board))
            }
            MemoryScope::Owner => {
                if account.id != bot_view.owner {
                    return Err(ApiError::forbidden(
                        "only the Bot's owner writes owner memory",
                    ));
                }
                if scope_id.is_some() {
                    return Err(ApiError::invalid_argument(
                        "an owner entry names no Chat or Group",
                    ));
                }
                (bot_view.clone(), MemoryScope::Owner, None)
            }
            MemoryScope::User => {
                if account.id == bot_view.owner {
                    return Err(ApiError::invalid_argument(
                        "the owner writes an owner entry",
                    ));
                }
                let chat = state
                    .chat_with(bot, account.id)
                    .ok_or_else(|| ApiError::not_found("no Chat with this Bot"))?;
                if scope_id.is_some_and(|named| named != chat.id) {
                    return Err(ApiError::invalid_argument(
                        "a User entry belongs to this User's Chat with the Bot",
                    ));
                }
                (bot_view.clone(), MemoryScope::User, Some(chat.id))
            }
            MemoryScope::Group => {
                let group = scope_id
                    .ok_or_else(|| ApiError::invalid_argument("a Group entry names its Group"))?;
                if !state.groups.contains_key(&group) {
                    return Err(ApiError::not_found("no such Group"));
                }
                if !state
                    .group_role(group, account.id)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    return Err(ApiError::forbidden("this User cannot post in the Group"));
                }
                if state.bot_role(group, bot).is_none() {
                    return Err(ApiError::invalid_argument(
                        "the Bot is not a member of the Group",
                    ));
                }
                (bot_view.clone(), MemoryScope::Group, Some(group))
            }
        }
    };
    let reader = context.store().reader();
    let entries = memory_entries_for_call(&reader, bot, &replaces)
        .await
        .map_err(store_error)?;
    let write = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        plan_memory_save_with_entries(
            &state,
            &entries,
            bot,
            bot_view.owner,
            account.id,
            scope,
            scope_id,
            kind,
            text,
            &replaces,
            command_id,
        )
    };
    let (entry, output) = match write {
        MemorySaveWrite::Add { entry, output } => (entry, output),
        MemorySaveWrite::Unchanged { output } => {
            let mut result: Value = serde_json::from_str(&output)
                .map_err(|_| ApiError::internal("a memory result is not JSON"))?;
            result["user"] = json!(account.id);
            context
                .store()
                .record_command_result(command_id, fingerprint.clone(), account.id, result.clone())
                .await
                .map_err(store_error)?;
            return Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        MemorySaveWrite::Refused(refusal) => {
            return Err(match refusal {
                MemorySaveRefusal::NotFound(message) => ApiError::not_found(message),
                MemorySaveRefusal::Forbidden(message) => ApiError::forbidden(message),
                MemorySaveRefusal::InvalidArgument(message) => ApiError::invalid_argument(message),
            });
        }
    };
    let mut result: Value = serde_json::from_str(&output)
        .map_err(|_| ApiError::internal("a memory result is not JSON"))?;
    result["user"] = json!(account.id);
    let data = serde_json::to_value(&entry)
        .map_err(|_| ApiError::internal("a memory entry is not JSON"))?;
    let draft = EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(account.id);
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one memory entry the caller may clear.
pub(crate) async fn memory_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    memory: Id,
) -> Result<Outcome, ApiError> {
    let _decisions = context.locks().approvals().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let loaded = context
        .store()
        .reader()
        .memory(memory)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such memory entry"))?;
    let entry = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if loaded.superseded || state.memory_orphaned(&loaded) {
            return Err(ApiError::not_found("no such memory entry"));
        }
        let entry = loaded;
        // The request names the Bot the entry belongs to, so a client cannot
        // clear an entry by hiding which Bot it reads it from. An entry of
        // another Bot answers as if it did not exist, so the answer never
        // reveals another Bot's entries.
        if entry.bot != bot {
            return Err(ApiError::not_found("no such memory entry"));
        }
        let owner = state
            .can_use_bot(entry.bot, account.id)
            .map(|bot| bot.owner)
            .ok_or_else(|| ApiError::not_found("no such memory entry"))?;
        if account.id != owner {
            // A User who does not read an entry cannot tell it exists; answer
            // as if it did not.
            if !state.reads_memory(&entry, account.id) {
                return Err(ApiError::not_found("no such memory entry"));
            }
            if !entry.removable_by(account.id, owner) {
                return Err(ApiError::forbidden("this User cannot remove the entry"));
            }
        }
        entry
    };
    let draft = EventDraft::new(
        EventKind::MemoryRemoved,
        Author::User(account.id),
        json!({"memory": entry.memory}),
    )
    .acting(account.id);
    let result = serde_json::to_value(MemoryRemoveResult {
        memory: entry.memory,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Answers `memory_list`: one Bot's Memory entries as its owner reads them.
pub(crate) async fn memory_list_command(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.can_use_bot(bot, account.id).is_none() {
            return Err(ApiError::not_found("no such Bot"));
        }
    }
    let active_memories = context
        .store()
        .reader()
        .bot_memories(bot, true)
        .await
        .map_err(store_error)?;
    read(context.state(), |state| {
        let bot = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        memory_list_with(state, bot, account.id, &active_memories)
    })
}
