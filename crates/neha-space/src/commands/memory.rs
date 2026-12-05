//! The client Memory commands: auditing a Bot's entries and removing one.
//!
//! The Run memory tool execution and prompts stay in the parent module. These
//! handlers reuse the shared views from [`crate::memory`] so a client and a
//! Model read the same entry representation and text-visibility check.

use neha::id::Id;
use neha::memory::MemoryScope;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::{Value, json};

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{BotView, State};

use super::{
    CommandContext, Outcome, append, memory_entry_json, memory_limits_json, memory_used_json,
    recorded_outcome, replay_owned,
};

/// Lists the memory entries of a Bot its owner reads, and the room each kind
/// has left.
pub(super) fn memory_list(state: &State, bot: &BotView, viewer: Id) -> Result<Value, ApiError> {
    let entries: Vec<Value> = state
        .active_memories_of(bot.id)
        .into_iter()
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
        "used": memory_used_json(state, bot.id, scope, scope_id),
        "limits": memory_limits_json(),
    }))
}

/// Removes one memory entry the caller may clear.
pub(super) async fn memory_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    memory: Id,
) -> Result<Outcome, ApiError> {
    let _decisions = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let entry = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let entry = state
            .memories
            .iter()
            .find(|entry| entry.memory == memory && !entry.superseded)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such memory entry"))?;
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
    let result = json!({"memory": entry.memory, "user": account.id});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
