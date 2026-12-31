//! A Bot's Memory rules and the views shared by commands and Runs.
//!
//! This module owns scope applicability, capacity checks, Memory tool planning,
//! and the JSON views both command handlers and Model tools read.
//! Prompt assembly and record writes stay with their callers.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{Author, EventDraft, EventKind, MemoryAdded, RunOrigin};
use neha_loop::tools::MemoryCall;
use serde_json::{Value, json};

use neha_record::state::{ContainerKind, MemoryView, ReplayState, State, StateAccess};
use neha_record::store::{StoreError, StoreReader};

/// Loads the active Memory entries for `bot`, then point-reads any named
/// `replaces` or `forget` IDs that are absent from that active set.
///
/// The active query hits `memories_bot_active_seq`; superseded rows are only
/// fetched when a caller names them, so a planner can still tell a missing
/// entry from a superseded one without loading the Bot's history.
pub async fn memory_entries_for_call(
    reader: &StoreReader,
    bot: Id,
    named: &[Id],
) -> Result<Vec<MemoryView>, StoreError> {
    let mut entries = reader.bot_memories(bot, true).await?;
    let mut seen: std::collections::HashSet<Id> =
        entries.iter().map(|entry| entry.memory).collect();
    for id in named {
        if seen.insert(*id)
            && let Some(entry) = reader.memory(*id).await?
        {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// The Unicode characters each kind of one Bot's memory uses, keyed by kind,
/// computed over SQL-fetched memory rows instead of resident `State::memories`.
pub fn memory_used_json_for_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    scope: MemoryScope,
    scope_id: Option<Id>,
) -> Value {
    let mut used = serde_json::Map::new();
    for kind in MemoryKind::ALL {
        used.insert(
            kind.as_str().to_owned(),
            json!(state.memory_used_in_entries(entries.iter(), bot, scope, scope_id, kind)),
        );
    }

    Value::Object(used)
}

/// The Unicode characters each kind of one Bot's memory may hold, keyed by kind.
pub fn memory_limits_json() -> Value {
    let mut limits = serde_json::Map::new();
    for kind in MemoryKind::ALL {
        limits.insert(kind.as_str().to_owned(), json!(kind.limit()));
    }

    Value::Object(limits)
}

/// One memory entry as the command surface and the memory tool show it.
///
/// A caller who does not read an entry's text gets its metadata and the mark
/// that the text is withheld, so the owner can audit a User's entry without
/// reading it.
pub fn memory_entry_json(state: &State, entry: &MemoryView, viewer: Id, reveal: bool) -> Value {
    let owner = state.bots.get(&entry.bot).map(|bot| bot.owner);
    let readable = reveal || state.reads_memory(entry, viewer);
    let mut value = json!({
        "memory": entry.memory,
        "kind": entry.kind,
        "scope": entry.scope,
        "scope_id": entry.scope_id,
        "author": entry.author,
        "author_bot": entry.author_bot,
        "source": entry.source,
        "source_kind": entry.source_kind,
        "size": entry.text.chars().count(),
        "readable": readable,
        "removable": owner.is_some_and(|owner| entry.removable_by(viewer, owner)),
    });
    if readable {
        value["text"] = json!(entry.text);
    }

    value
}

/// The Unicode characters each kind of one Bot's memory has left after one
/// write leaves `used` characters of each kind, in the order of
/// [`MemoryKind::ALL`].
pub fn memory_remaining_after_json(used: [usize; 2]) -> Value {
    let mut remaining = serde_json::Map::new();
    for (kind, used) in MemoryKind::ALL.into_iter().zip(used) {
        remaining.insert(
            kind.as_str().to_owned(),
            json!(kind.limit().saturating_sub(used)),
        );
    }

    Value::Object(remaining)
}

/// The Unicode characters each kind of one Bot's memory has left, computed
/// over SQL-fetched memory rows instead of resident `State::memories`.
pub fn memory_remaining_json_for_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    scope: MemoryScope,
    scope_id: Option<Id>,
) -> Value {
    let mut remaining = serde_json::Map::new();
    for kind in MemoryKind::ALL {
        remaining.insert(
            kind.as_str().to_owned(),
            json!(kind.limit().saturating_sub(state.memory_used_in_entries(
                entries.iter(),
                bot,
                scope,
                scope_id,
                kind,
            ))),
        );
    }

    Value::Object(remaining)
}

/// Returns whether a memory entry applies to one request.
///
/// A Primary Bot's owner entries are its owner's private context and apply
/// only while the owner acts in a container that is still the owner's alone.
/// A dedicated Bot's owner entries are its trained memory and reach every
/// conversation. A private User entry applies only in its Chat, and a Group or
/// Board entry only in that container. The Bot's instructions apply everywhere
/// and are not a memory entry.
pub fn memory_applies(state: &State, bot: Id, entry: &MemoryView, acting: Id, chat: Id) -> bool {
    let Some(bot_view) = state.bots.get(&bot) else {
        return false;
    };
    let group = state.is_threaded_container(chat);
    match entry.scope {
        MemoryScope::Owner => {
            state.primary_bot(bot_view.owner) != Some(bot)
                || (acting == bot_view.owner && state.is_solo_owner_container(chat, acting))
        }
        MemoryScope::User => !group && entry.scope_id == Some(chat) && entry.acting == acting,
        MemoryScope::Group | MemoryScope::Board => group && entry.scope_id == Some(chat),
    }
}

/// Returns the scope one request reads memory in, and its Group or Chat id.
pub fn conversation_scope(
    state: &State,
    acting: Id,
    chat: Id,
    owner: Id,
) -> (MemoryScope, Option<Id>) {
    if state.container_kind(chat) == Some(ContainerKind::Board) {
        (MemoryScope::Board, Some(chat))
    } else if state.groups.contains_key(&chat) {
        (MemoryScope::Group, Some(chat))
    } else if acting == owner {
        (MemoryScope::Owner, None)
    } else {
        (MemoryScope::User, Some(chat))
    }
}

/// Returns whether a memory tool call may name one entry in this request's
/// conversation scope.
///
/// A Group request touches only entries of its own Group, and another User's
/// Chat touches only that Chat's private entries. The owner's own Chat keeps
/// the owner's audit ability to clear an entry of any scope by id.
fn may_touch_memory(entry: &MemoryView, state: &State, acting: Id, chat: Id, owner: Id) -> bool {
    if state.is_threaded_container(chat) {
        (entry.scope, entry.scope_id) == conversation_scope(state, acting, chat, owner)
    } else if acting == owner {
        true
    } else {
        entry.scope == MemoryScope::User && entry.scope_id == Some(chat)
    }
}

/// The JSON a `remember` answers with, computed over SQL-fetched memory rows.
#[allow(clippy::too_many_arguments)]
pub fn remember_output_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    memory: Id,
    kind: MemoryKind,
    scope: MemoryScope,
    scope_id: Option<Id>,
    replaced: &[Id],
) -> String {
    json!({
        "memory": memory,
        "kind": kind,
        "scope": scope,
        "scope_id": scope_id,
        "replaced": replaced,
        "remaining": memory_remaining_json_for_entries(state, entries, bot, scope, scope_id),
    })
    .to_string()
}

/// What one memory tool call writes.
pub enum MemoryWrite {
    /// One entry to add, and what the Model reads.
    Add { entry: MemoryAdded, output: String },
    /// Entries to remove, as events the record keeps, and what the Model
    /// reads.
    Remove {
        drafts: Vec<EventDraft>,
        output: String,
    },
    /// Nothing to write; the text is what the Model reads.
    Nothing(String),
}

/// Why a client memory save wrote nothing.
#[derive(Clone, Debug)]
pub enum MemorySaveRefusal {
    /// The Bot, entry, or Group named does not exist.
    NotFound(String),
    /// The User may not write or replace the entry.
    Forbidden(String),
    /// The write passes a limit or names an impossible change.
    InvalidArgument(String),
}

impl MemorySaveRefusal {
    pub fn message(self) -> String {
        match self {
            Self::NotFound(message) | Self::Forbidden(message) | Self::InvalidArgument(message) => {
                message
            }
        }
    }
}

/// What a client memory save asks the command handler to do.
pub enum MemorySaveWrite {
    Add {
        entry: MemoryAdded,
        output: String,
    },
    /// The same text already applies; the output names the existing entry.
    Unchanged {
        output: String,
    },
    Refused(MemorySaveRefusal),
}

/// What one write plans against the projection.
enum PlannedMemoryWrite {
    Add { entry: MemoryAdded, output: String },
    Unchanged { output: String },
}

/// Refusal returned when a non-User Run attempts to mutate long-term Memory
/// without clean owner-trusted standing.
pub(crate) const NON_USER_RUN_MEMORY_REFUSAL: &str = "the memory write changed nothing: memory \
    can only be updated in a Run started by a User message (or clean, untainted owner-trusted \
    notes); mention anything worth remembering in your reply so the User can decide";

/// Refusal returned when a non-User Run attempts to add or forget a Guideline
/// (`MemoryKind::Rule`).
pub(crate) const NON_USER_RUN_RULE_MEMORY_REFUSAL: &str = "the memory write changed nothing: \
    guidelines can only be changed in a Run started by a User message; save working facts as a \
    note or mention guideline changes in your reply so the User can decide";

/// Returns whether a Run may write or remove Guideline (`Rule`) Memory entries
/// or run silent compaction memory flushes.
///
/// Guidelines and silent compaction flushes stay strictly User-initiated and
/// attended (`origin_attended == true`) so unattended Runs, delegated
/// Subagents, and Bot-to-Bot handoffs never rewrite standing behavioral rules
/// or silently mutate durable memory.
#[must_use]
pub const fn run_may_mutate_memory(origin: RunOrigin, origin_attended: bool) -> bool {
    matches!(origin, RunOrigin::User) && origin_attended
}

/// Returns whether `run` may write or forget Bot working Notes (`MemoryKind::Note`).
///
/// Attended User-initiated Runs always pass (subject to external-taint
/// auto-review in the loop). Other Runs may update Notes only when they are
/// non-Subagent, non-quiet, free of external taint, and hold owner-trusted
/// standing (`OwnerWatched` or `OwnerSchedule`) — letting clean Schedule
/// Automations, Board Tasks, and ProcessEvent wakes keep working notes without
/// external state files while blocking Bot handoffs, Watchers, Webhooks,
/// Subagents, and externally tainted runs from altering durable memory.
#[must_use]
pub fn run_may_mutate_note(
    state: &State,
    run: &neha_record::state::RunView,
    external_taint: bool,
) -> bool {
    if run_may_mutate_memory(run.origin, run.origin_attended) {
        return true;
    }
    if external_taint
        || run.external_taint == Some(true)
        || run.quiet
        || run.subagent.is_some()
        || matches!(run.origin, RunOrigin::Subagent)
    {
        return false;
    }
    matches!(
        state.local_trust_tier(run),
        neha_record::state::LocalTrustTier::OwnerWatched
            | neha_record::state::LocalTrustTier::OwnerSchedule
    )
}

/// Plans one memory tool call against Hot `state` and SQL-fetched `entries`
/// for `bot`, using the Run's recorded external taint state.
pub fn plan_memory_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
    request: &MemoryCall,
) -> MemoryWrite {
    let external_taint = state
        .runs
        .get(&run)
        .is_some_and(|run_view| run_view.external_taint == Some(true));
    plan_memory_with_entries_for_taint(
        state,
        entries,
        bot,
        acting,
        chat,
        run,
        request,
        external_taint,
    )
}

/// Plans one memory tool call against Hot `state` and SQL-fetched `entries`
/// for `bot`, enforcing the live `external_taint` flag from the running loop.
#[allow(clippy::too_many_arguments)]
pub fn plan_memory_with_entries_for_taint(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
    request: &MemoryCall,
    external_taint: bool,
) -> MemoryWrite {
    let Some(bot_view) = state.bots.get(&bot) else {
        return MemoryWrite::Nothing("the Bot is gone".to_owned());
    };
    let mut forget_notes_only = false;
    // `Recorder::memory` verifies `run` is present in `state.runs` before
    // calling here; standalone planner unit tests may pass a synthetic `run`
    // without a `RunQueued` event, so `.is_some()` enforces the gate for
    // every recorded Run while keeping those unit fixtures focused.
    if let Some(run_view) = state.runs.get(&run) {
        match request {
            MemoryCall::Remember { kind, .. } => {
                if *kind == MemoryKind::Rule
                    && !run_may_mutate_memory(run_view.origin, run_view.origin_attended)
                {
                    return MemoryWrite::Nothing(NON_USER_RUN_RULE_MEMORY_REFUSAL.to_owned());
                }
                if *kind == MemoryKind::Note
                    && !run_may_mutate_note(state, run_view, external_taint)
                {
                    return MemoryWrite::Nothing(NON_USER_RUN_MEMORY_REFUSAL.to_owned());
                }
            }
            MemoryCall::Forget { .. }
                if !run_may_mutate_memory(run_view.origin, run_view.origin_attended) =>
            {
                if !run_may_mutate_note(state, run_view, external_taint) {
                    return MemoryWrite::Nothing(NON_USER_RUN_MEMORY_REFUSAL.to_owned());
                }
                forget_notes_only = true;
            }
            _ => {}
        }
    }
    let owner = bot_view.owner;
    match request {
        MemoryCall::Remember {
            kind,
            scope,
            text,
            replaces,
        } => plan_remember_with_entries(
            state, entries, bot, owner, acting, chat, run, *kind, *scope, text, replaces,
        ),
        MemoryCall::Forget { ids, text } => plan_forget_with_entries(
            state,
            entries,
            bot,
            owner,
            acting,
            chat,
            ids,
            text.as_deref(),
            forget_notes_only,
        ),
        MemoryCall::List => MemoryWrite::Nothing(list_memories_output_with_entries(
            state, entries, bot, acting, chat, owner,
        )),
        MemoryCall::SearchHistory(_)
        | MemoryCall::ReadHistory(_)
        | MemoryCall::GroupRead(_)
        | MemoryCall::GroupSearch(_)
        | MemoryCall::LibrarySearch(_)
        | MemoryCall::CanvasRead { .. }
        | MemoryCall::CanvasEdit(_) => {
            MemoryWrite::Nothing("the history tool reads the record directly".to_owned())
        }
        MemoryCall::PingUser { .. } => {
            MemoryWrite::Nothing("ping_user is answered by the run".to_owned())
        }
    }
}

/// Plans one memory tool call against the record's projection.
///
/// The plan holds every entry the call writes, so the caller appends them in
/// one transaction: a call that passes a limit or names an entry the acting
/// User cannot remove changes nothing.
pub fn plan_memory(
    state: &ReplayState,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
    request: &MemoryCall,
) -> MemoryWrite {
    let entries: Vec<MemoryView> = state.memories_of(bot).into_iter().cloned().collect();
    plan_memory_with_entries(state, &entries, bot, acting, chat, run, request)
}

/// Plans one `remember` call using SQL-fetched `entries` for `bot`.
#[allow(clippy::too_many_arguments)]
pub fn plan_remember_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    owner: Id,
    acting: Id,
    chat: Id,
    run: Id,
    kind: MemoryKind,
    scope: Option<MemoryScope>,
    text: &str,
    replaces: &[Id],
) -> MemoryWrite {
    let text = text.trim();
    if text.is_empty() {
        return MemoryWrite::Nothing(
            "the memory write changed nothing: text cannot be empty".to_owned(),
        );
    }
    let chars = text.chars().count();
    if kind == MemoryKind::Note && chars > neha::memory::MAX_NOTE_ENTRY_CHARS {
        return MemoryWrite::Nothing(format!(
            "the memory write changed nothing: one note entry may be at most {} characters \
             (got {chars}); keep each note concise and atomic, and put long notes or \
             project docs in a file, Canvas, or Page instead",
            neha::memory::MAX_NOTE_ENTRY_CHARS
        ));
    }
    // A credential belongs in the Vault, not in Memory: the record keeps
    // memory text readable by the owner, and a value pasted into a note
    // outlives the Run that saw it. Both the Model's `remember` tool and the
    // silent compaction flush pass through this planner; a User's own client
    // save (`plan_memory_save`) does not.
    if neha::redact::has_credential(text) {
        return MemoryWrite::Nothing(
            "I cannot remember that: the text carries a private key or an API key. \
             Secrets belong in the Vault, not in Memory: save the value with the vault \
             tool and remember only what it is for."
                .to_owned(),
        );
    }
    // The conversation decides the scope: the owner's own Chat writes owner
    // entries, and another User's Chat writes that User's own entries. A
    // caller cannot pick a scope the conversation does not give.
    let allowed = if state.container_kind(chat) == Some(ContainerKind::Board) {
        if !state.can_act_in_conversation(chat, bot, acting) {
            return MemoryWrite::Nothing(
                "the memory write changed nothing: Board access is required".to_owned(),
            );
        }
        MemoryScope::Board
    } else if state.groups.contains_key(&chat) {
        if !state
            .group_role(chat, acting)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return MemoryWrite::Nothing(
                "the memory write changed nothing: the acting User cannot post in the Group"
                    .to_owned(),
            );
        }
        MemoryScope::Group
    } else {
        match (state.chats.get(&chat), acting == owner) {
            (Some(view), true) if view.bot == bot && view.owner == acting => MemoryScope::Owner,
            (Some(view), false) if view.bot == bot && view.owner == acting => MemoryScope::User,
            _ => {
                return MemoryWrite::Nothing(
                    "the memory write changed nothing: this Chat is not the acting User's Chat with the Bot"
                        .to_owned(),
                );
            }
        }
    };
    if let Some(requested) = scope
        && requested != allowed
    {
        return MemoryWrite::Nothing(match allowed {
            MemoryScope::Owner => {
                "the memory write changed nothing: omit scope or use \"owner\" in the owner's Chat"
                    .to_owned()
            }
            MemoryScope::User => {
                "the memory write changed nothing: omit scope or use \"user\" in this Chat; \
                 only the Bot's owner writes owner entries"
                    .to_owned()
            }
            MemoryScope::Group => {
                "the memory write changed nothing: omit scope or use \"group\" in a Group"
                    .to_owned()
            }
            MemoryScope::Board => {
                "the memory write changed nothing: omit scope or use \"board\" in a Board"
                    .to_owned()
            }
        });
    }
    let scope = allowed;
    let scope_id = if scope == MemoryScope::Owner {
        None
    } else {
        Some(chat)
    };
    match plan_memory_write(
        state,
        entries,
        bot,
        acting,
        scope,
        scope_id,
        kind,
        text,
        replaces,
        run,
        MemorySourceKind::Run,
        |entry| may_touch_memory(entry, state, acting, chat, owner),
        |entry| state.may_remove_memory(entry, acting),
    ) {
        Ok(PlannedMemoryWrite::Add { entry, output }) => MemoryWrite::Add { entry, output },
        Ok(PlannedMemoryWrite::Unchanged { output }) => MemoryWrite::Nothing(output),
        Err(refusal) => MemoryWrite::Nothing(refusal.message()),
    }
}

/// Plans one `remember` call.
#[allow(clippy::too_many_arguments)]
pub fn plan_remember(
    state: &ReplayState,
    bot: Id,
    owner: Id,
    acting: Id,
    chat: Id,
    run: Id,
    kind: MemoryKind,
    scope: Option<MemoryScope>,
    text: &str,
    replaces: &[Id],
) -> MemoryWrite {
    let entries: Vec<MemoryView> = state.memories_of(bot).into_iter().cloned().collect();
    plan_remember_with_entries(
        state, &entries, bot, owner, acting, chat, run, kind, scope, text, replaces,
    )
}

/// Plans one memory entry a client command asked to save using SQL-fetched
/// `entries` for `bot`.
#[allow(clippy::too_many_arguments)]
pub fn plan_memory_save_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    owner: Id,
    acting: Id,
    scope: MemoryScope,
    scope_id: Option<Id>,
    kind: MemoryKind,
    text: &str,
    replaces: &[Id],
    command: Id,
) -> MemorySaveWrite {
    match plan_memory_write(
        state,
        entries,
        bot,
        acting,
        scope,
        scope_id,
        kind,
        text,
        replaces,
        command,
        MemorySourceKind::Command,
        |entry| entry.scope == scope && entry.scope_id == scope_id,
        |entry| entry.removable_by(acting, owner),
    ) {
        Ok(PlannedMemoryWrite::Add { entry, output }) => MemorySaveWrite::Add { entry, output },
        Ok(PlannedMemoryWrite::Unchanged { output }) => MemorySaveWrite::Unchanged { output },
        Err(refusal) => MemorySaveWrite::Refused(refusal),
    }
}

/// Plans one memory entry a client command asked to save.
#[allow(clippy::too_many_arguments)]
pub fn plan_memory_save(
    state: &ReplayState,
    bot: Id,
    owner: Id,
    acting: Id,
    scope: MemoryScope,
    scope_id: Option<Id>,
    kind: MemoryKind,
    text: &str,
    replaces: &[Id],
    command: Id,
) -> MemorySaveWrite {
    let entries: Vec<MemoryView> = state.memories_of(bot).into_iter().cloned().collect();
    plan_memory_save_with_entries(
        state, &entries, bot, owner, acting, scope, scope_id, kind, text, replaces, command,
    )
}

/// Plans one memory write against the projection.
#[allow(clippy::too_many_arguments)]
fn plan_memory_write(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    acting: Id,
    scope: MemoryScope,
    scope_id: Option<Id>,
    kind: MemoryKind,
    text: &str,
    replaces: &[Id],
    source: Id,
    source_kind: MemorySourceKind,
    target_in_scope: impl Fn(&MemoryView) -> bool,
    target_removable: impl Fn(&MemoryView) -> bool,
) -> Result<PlannedMemoryWrite, MemorySaveRefusal> {
    let bot_entries: Vec<&MemoryView> = entries
        .iter()
        .filter(|entry| entry.bot == bot && !state.memory_orphaned(entry))
        .collect();
    let active_entries: Vec<&MemoryView> = bot_entries
        .iter()
        .copied()
        .filter(|entry| !entry.superseded && !state.memory_orphaned(entry))
        .collect();
    let same = |entry: &&MemoryView| {
        entry.kind == kind
            && entry.scope == scope
            && entry.scope_id == scope_id
            && (entry.acting == acting || (scope == MemoryScope::Group && kind == MemoryKind::Note))
            && entry.text == text
    };
    let existing = active_entries.iter().copied().find(same);
    if let Some(existing) = existing
        && replaces.iter().all(|id| *id == existing.memory)
    {
        return Ok(PlannedMemoryWrite::Unchanged {
            output: remember_output_with_entries(
                state,
                entries,
                bot,
                existing.memory,
                kind,
                scope,
                scope_id,
                &[],
            ),
        });
    }

    // Every entry the write replaces must still apply and must be one the
    // acting User may remove. A single target that is absent, replaced, or
    // the caller's to keep changes nothing: a replacement never lands in part.
    let mut targets: Vec<&MemoryView> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for replaced in replaces {
        if !seen.insert(*replaced) {
            continue;
        }
        let Some(&entry) = bot_entries.iter().find(|entry| entry.memory == *replaced) else {
            return Err(MemorySaveRefusal::NotFound(format!(
                "the memory write changed nothing: no entry {replaced} belongs to this Bot"
            )));
        };
        if entry.superseded {
            return Err(MemorySaveRefusal::NotFound(format!(
                "the memory write changed nothing: the entry {replaced} no longer applies"
            )));
        }
        if !target_in_scope(entry) {
            return Err(MemorySaveRefusal::Forbidden(format!(
                "the memory write changed nothing: the entry {replaced} is not in this conversation's scope"
            )));
        }
        if !target_removable(entry) {
            return Err(MemorySaveRefusal::Forbidden(format!(
                "the memory write changed nothing: the entry {replaced} is not one the acting User can replace"
            )));
        }
        // A Bot's note write (including a silent compaction flush) never
        // supersedes a User's rule. Promoting a note into a rule stays allowed.
        if kind == MemoryKind::Note && entry.kind == MemoryKind::Rule {
            return Err(MemorySaveRefusal::Forbidden(format!(
                "the memory write changed nothing: a note cannot replace rule {replaced}"
            )));
        }
        targets.push(entry);
    }
    if let Some(existing) = existing
        && seen.insert(existing.memory)
    {
        if !target_removable(existing) {
            return Err(MemorySaveRefusal::Forbidden(format!(
                "the memory write changed nothing: the entry {} is not one the acting User can replace",
                existing.memory
            )));
        }
        targets.push(existing);
    }
    // Each scope has its own budget. Only a replaced entry of this scope and
    // kind frees room: a cross-scope replacement releases nothing here, and
    // the kinds have separate limits.
    let mut used_after = [
        state.memory_used_in_entries(entries.iter(), bot, scope, scope_id, MemoryKind::Rule),
        state.memory_used_in_entries(entries.iter(), bot, scope, scope_id, MemoryKind::Note),
    ];
    for target in &targets {
        if target.scope != scope || target.scope_id != scope_id {
            continue;
        }
        let index = match target.kind {
            MemoryKind::Rule => 0,
            MemoryKind::Note => 1,
        };
        used_after[index] = used_after[index].saturating_sub(target.text.chars().count());
    }
    let index = match kind {
        MemoryKind::Rule => 0,
        MemoryKind::Note => 1,
    };
    used_after[index] = used_after[index].saturating_add(text.chars().count());
    let used = state.memory_used_in_entries(entries.iter(), bot, scope, scope_id, kind);
    let used_after_kind = used_after[index];
    if used_after_kind > kind.limit() {
        return Err(MemorySaveRefusal::InvalidArgument(format!(
            "I cannot remember that: my {} memory uses {used} of {} characters, and this write would make it {used_after_kind}",
            kind.as_str(),
            kind.limit()
        )));
    }

    let (author, author_bot) = match kind {
        MemoryKind::Rule => (acting, false),
        MemoryKind::Note => (bot, true),
    };
    let memory = Id::new();
    let replaced: Vec<Id> = targets.iter().map(|entry| entry.memory).collect();
    let entry = MemoryAdded {
        memory,
        bot,
        kind,
        scope,
        scope_id,
        author,
        author_bot,
        acting,
        source,
        source_kind,
        text: text.to_owned(),
        replaces: replaced.clone(),
    };
    let output = json!({
        "memory": memory,
        "kind": kind,
        "scope": scope,
        "scope_id": scope_id,
        "replaced": replaced,
        "remaining": memory_remaining_after_json(used_after),
    })
    .to_string();

    Ok(PlannedMemoryWrite::Add { entry, output })
}

/// Plans one `forget` call using SQL-fetched `entries` for `bot`.
#[allow(clippy::too_many_arguments)]
fn plan_forget_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    owner: Id,
    acting: Id,
    chat: Id,
    ids: &[Id],
    text: Option<&str>,
    notes_only: bool,
) -> MemoryWrite {
    let mut targets: Vec<&MemoryView> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.bot == bot && entry.memory == *id && !state.memory_orphaned(entry))
        else {
            // The entry is already gone: a replay of this call changes
            // nothing.
            continue;
        };
        if entry.superseded {
            continue;
        }
        if notes_only && entry.kind == MemoryKind::Rule {
            return MemoryWrite::Nothing(NON_USER_RUN_RULE_MEMORY_REFUSAL.to_owned());
        }
        if !may_touch_memory(entry, state, acting, chat, owner) {
            return MemoryWrite::Nothing(format!(
                "the memory write changed nothing: the entry {id} is not in this conversation's scope"
            ));
        }
        if seen.insert(entry.memory) {
            targets.push(entry);
        }
    }
    if let Some(text) = text {
        let text = text.trim();
        for entry in entries
            .iter()
            .filter(|entry| entry.bot == bot && !entry.superseded && !state.memory_orphaned(entry))
        {
            if notes_only && entry.kind == MemoryKind::Rule {
                continue;
            }
            if entry.text.trim() == text
                && state.reads_memory(entry, acting)
                && may_touch_memory(entry, state, acting, chat, owner)
                && state.may_remove_memory(entry, acting)
                && seen.insert(entry.memory)
            {
                targets.push(entry);
            }
        }
    }
    for target in &targets {
        if !state.may_remove_memory(target, acting) {
            return MemoryWrite::Nothing(format!(
                "the memory write changed nothing: the entry {} cannot be forgotten by the acting User",
                target.memory
            ));
        }
    }
    if targets.is_empty() {
        return MemoryWrite::Nothing(json!({"removed": []}).to_string());
    }
    let mut drafts = Vec::with_capacity(targets.len());
    let mut removed = Vec::with_capacity(targets.len());
    for target in &targets {
        removed.push(target.memory);
        let author = match target.kind {
            // A rule is removed by the User whose words gave it; a note is
            // removed by the Bot that wrote it.
            MemoryKind::Rule => Author::User(acting),
            MemoryKind::Note => Author::Bot(bot),
        };
        drafts.push(
            EventDraft::new(
                EventKind::MemoryRemoved,
                author,
                json!({"memory": target.memory}),
            )
            .acting(acting),
        );
    }

    MemoryWrite::Remove {
        drafts,
        output: json!({"removed": removed}).to_string(),
    }
}

/// The entries one request's memory tool reads, computed over SQL-fetched
/// `entries` for `bot`.
pub fn list_memories_output_with_entries(
    state: &State,
    entries: &[MemoryView],
    bot: Id,
    acting: Id,
    chat: Id,
    owner: Id,
) -> String {
    let active_entries: Vec<Value> = entries
        .iter()
        .filter(|entry| {
            entry.bot == bot
                && !entry.superseded
                && !state.memory_orphaned(entry)
                && state.reads_memory(entry, acting)
                && memory_applies(state, bot, entry, acting, chat)
        })
        .map(|entry| memory_entry_json(state, entry, acting, false))
        .collect();
    let (scope, scope_id) = conversation_scope(state, acting, chat, owner);

    json!({
        "entries": active_entries,
        "used": memory_used_json_for_entries(state, entries, bot, scope, scope_id),
        "limits": memory_limits_json(),
    })
    .to_string()
}

/// The entries one request's memory tool reads.
pub fn list_memories_output(
    state: &ReplayState,
    bot: Id,
    acting: Id,
    chat: Id,
    owner: Id,
) -> String {
    let entries: Vec<MemoryView> = state.memories_of(bot).into_iter().cloned().collect();
    list_memories_output_with_entries(state, &entries, bot, acting, chat, owner)
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::memory::{MAX_NOTE_ENTRY_CHARS, MemoryKind, MemoryScope, MemorySourceKind};
    use neha::record::{Author, Event, EventKind, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::state::{MemoryView, ReplayState};
    use serde_json::json;

    use super::{MemoryWrite, plan_memory_save_with_entries, plan_remember_with_entries};

    fn owner_chat_state() -> (ReplayState, Id, Id, Id, Id) {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let mut state = ReplayState::default();
        for (seq, kind, data) in [
            (
                1,
                EventKind::UserJoined,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            (
                2,
                EventKind::ComputerCreated,
                json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
            ),
            (
                3,
                EventKind::BotCreated,
                json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
            ),
            (
                4,
                EventKind::ChatCreated,
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
        ] {
            state
                .apply(&Event {
                    seq: Seq::from_i64(seq).unwrap(),
                    kind,
                    version: KIND_VERSION,
                    at: Timestamp::UNIX_EPOCH,
                    author: Author::User(owner),
                    acting: None,
                    command: Some(Id::new()),
                    data,
                })
                .unwrap();
        }
        (state, owner, bot, chat, run)
    }

    #[test]
    fn bot_remember_caps_single_note_length_while_keeping_rules_and_legacy_notes_working() {
        let (state, owner, bot, chat, run) = owner_chat_state();
        let too_long = "x".repeat(MAX_NOTE_ENTRY_CHARS + 1);
        let refused = plan_remember_with_entries(
            state.hot(),
            &[],
            bot,
            owner,
            owner,
            chat,
            run,
            MemoryKind::Note,
            None,
            &too_long,
            &[],
        );
        match refused {
            MemoryWrite::Nothing(message) => {
                assert!(
                    message.contains(&MAX_NOTE_ENTRY_CHARS.to_string()),
                    "refusal names the per-note limit: {message}"
                );
            }
            MemoryWrite::Add { .. } | MemoryWrite::Remove { .. } => {
                panic!("expected oversized note to be refused");
            }
        }

        // User-authored rules keep the full rule scope budget even via `remember`.
        let long_rule = plan_remember_with_entries(
            state.hot(),
            &[],
            bot,
            owner,
            owner,
            chat,
            run,
            MemoryKind::Rule,
            None,
            &too_long,
            &[],
        );
        assert!(matches!(long_rule, MemoryWrite::Add { .. }));

        // A user's direct save (plan_memory_save) is still governed only by the scope budget.
        let direct_save = plan_memory_save_with_entries(
            state.hot(),
            &[],
            bot,
            owner,
            owner,
            MemoryScope::Owner,
            None,
            MemoryKind::Note,
            &too_long,
            &[],
            Id::new(),
        );
        assert!(matches!(direct_save, super::MemorySaveWrite::Add { .. }));

        // Existing legacy notes longer than MAX_NOTE_ENTRY_CHARS remain replaceable by a concise note.
        let legacy_id = Id::new();
        let legacy = MemoryView {
            memory: legacy_id,
            bot,
            kind: MemoryKind::Note,
            scope: MemoryScope::Owner,
            scope_id: None,
            author: bot,
            author_bot: true,
            acting: owner,
            source: run,
            source_kind: MemorySourceKind::Run,
            text: "y".repeat(MAX_NOTE_ENTRY_CHARS + 500),
            superseded: false,
            superseded_by: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(5).unwrap(),
        };
        let exact_cap = "z".repeat(MAX_NOTE_ENTRY_CHARS);
        let replaced = plan_remember_with_entries(
            state.hot(),
            &[legacy],
            bot,
            owner,
            owner,
            chat,
            run,
            MemoryKind::Note,
            None,
            &exact_cap,
            &[legacy_id],
        );
        assert!(matches!(replaced, MemoryWrite::Add { .. }));
    }

    #[test]
    fn memory_mutation_gate_separates_rules_and_clean_owner_trusted_notes() {
        use neha::record::RunOrigin;
        use neha_loop::tools::MemoryCall;

        use super::{
            NON_USER_RUN_MEMORY_REFUSAL, NON_USER_RUN_RULE_MEMORY_REFUSAL,
            plan_memory_with_entries, plan_memory_with_entries_for_taint, run_may_mutate_memory,
        };

        let (mut state, owner, bot, chat, _) = owner_chat_state();
        let existing_note_id = Id::new();
        let existing_rule_id = Id::new();
        let existing_entries = vec![
            MemoryView {
                memory: existing_note_id,
                bot,
                kind: MemoryKind::Note,
                scope: MemoryScope::Owner,
                scope_id: None,
                author: bot,
                author_bot: true,
                acting: owner,
                source: Id::new(),
                source_kind: MemorySourceKind::Run,
                text: "Build uses cargo.".to_owned(),
                superseded: false,
                superseded_by: None,
                at: Timestamp::UNIX_EPOCH,
                seq: Seq::from_i64(5).unwrap(),
            },
            MemoryView {
                memory: existing_rule_id,
                bot,
                kind: MemoryKind::Rule,
                scope: MemoryScope::Owner,
                scope_id: None,
                author: owner,
                author_bot: false,
                acting: owner,
                source: Id::new(),
                source_kind: MemorySourceKind::Run,
                text: "Keep answers brief.".to_owned(),
                superseded: false,
                superseded_by: None,
                at: Timestamp::UNIX_EPOCH,
                seq: Seq::from_i64(6).unwrap(),
            },
        ];

        // Register a clean owner Schedule Automation, a Watcher Automation, a
        // User-authored Message (for an attended User Run), and a Bot-authored
        // Message (for an unattended Bot-handoff User Run).
        let schedule_work = Id::new();
        let watcher_work = Id::new();
        let user_message = Id::new();
        let bot_handoff_message = Id::new();
        state
            .apply(&Event {
                seq: Seq::from_i64(7).unwrap(),
                kind: EventKind::AutomationAdded,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(owner),
                command: Some(Id::new()),
                data: json!({
                    "work": schedule_work,
                    "bot": bot,
                    "conversation": chat,
                    "creator": owner,
                    "name": "Main audit",
                    "prompt": "Check origin/main",
                    "trigger": { "kind": "schedule", "every_seconds": 3600 },
                    "time_zone": "UTC",
                }),
            })
            .unwrap();
        state
            .apply(&Event {
                seq: Seq::from_i64(8).unwrap(),
                kind: EventKind::AutomationAdded,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(owner),
                command: Some(Id::new()),
                data: json!({
                    "work": watcher_work,
                    "bot": bot,
                    "conversation": chat,
                    "creator": owner,
                    "name": "Watch disk",
                    "prompt": "Report disk",
                    "trigger": { "kind": "watch", "command": "df -h", "every_seconds": 900 },
                    "time_zone": "UTC",
                }),
            })
            .unwrap();
        state
            .apply(&Event {
                seq: Seq::from_i64(9).unwrap(),
                kind: EventKind::MessageAdded,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author: Author::User(owner),
                acting: None,
                command: Some(Id::new()),
                data: json!({
                    "message": user_message,
                    "chat": chat,
                    "text": "Please remember my preferences.",
                }),
            })
            .unwrap();
        state
            .apply(&Event {
                seq: Seq::from_i64(10).unwrap(),
                kind: EventKind::MessageAdded,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(owner),
                command: Some(Id::new()),
                data: json!({
                    "message": bot_handoff_message,
                    "chat": chat,
                    "text": "Handoff from another Bot.",
                }),
            })
            .unwrap();

        struct MemoryGateCase {
            label: &'static str,
            origin: RunOrigin,
            message_id: Option<Id>,
            extra: serde_json::Value,
            rule_allowed: bool,
            note_allowed: bool,
            live_taint: bool,
        }

        let cases = [
            MemoryGateCase {
                label: "user-attended",
                origin: RunOrigin::User,
                message_id: Some(user_message),
                extra: json!({}),
                rule_allowed: true,
                note_allowed: true,
                live_taint: false,
            },
            MemoryGateCase {
                label: "user-bot-handoff",
                origin: RunOrigin::User,
                message_id: Some(bot_handoff_message),
                extra: json!({}),
                rule_allowed: false,
                note_allowed: false,
                live_taint: false,
            },
            MemoryGateCase {
                label: "board-task-clean",
                origin: RunOrigin::BoardTask,
                message_id: None,
                extra: json!({}),
                rule_allowed: false,
                note_allowed: true,
                live_taint: false,
            },
            MemoryGateCase {
                label: "board-task-tainted",
                origin: RunOrigin::BoardTask,
                message_id: None,
                extra: json!({}),
                rule_allowed: false,
                note_allowed: false,
                live_taint: true,
            },
            MemoryGateCase {
                label: "schedule-clean",
                origin: RunOrigin::Automation,
                message_id: None,
                extra: json!({ "automation": schedule_work }),
                rule_allowed: false,
                note_allowed: true,
                live_taint: false,
            },
            MemoryGateCase {
                label: "schedule-tainted",
                origin: RunOrigin::Automation,
                message_id: None,
                extra: json!({ "automation": schedule_work }),
                rule_allowed: false,
                note_allowed: false,
                live_taint: true,
            },
            MemoryGateCase {
                label: "watcher",
                origin: RunOrigin::Automation,
                message_id: None,
                extra: json!({ "automation": watcher_work }),
                rule_allowed: false,
                note_allowed: false,
                live_taint: false,
            },
            MemoryGateCase {
                label: "process-event-schedule-clean",
                origin: RunOrigin::ProcessEvent,
                message_id: None,
                extra: json!({ "origin_automation": schedule_work, "external_taint": false }),
                rule_allowed: false,
                note_allowed: true,
                live_taint: false,
            },
            MemoryGateCase {
                label: "process-event-unattended",
                origin: RunOrigin::ProcessEvent,
                message_id: None,
                extra: json!({}),
                rule_allowed: false,
                note_allowed: false,
                live_taint: false,
            },
            MemoryGateCase {
                label: "subagent",
                origin: RunOrigin::Subagent,
                message_id: None,
                extra: json!({ "subagent": Id::new(), "subagent_title": "Child" }),
                rule_allowed: false,
                note_allowed: false,
                live_taint: false,
            },
            MemoryGateCase {
                label: "subagent-delivery-unattended",
                origin: RunOrigin::SubagentDelivery,
                message_id: None,
                extra: json!({}),
                rule_allowed: false,
                note_allowed: false,
                live_taint: false,
            },
        ];

        for (index, case) in cases.iter().enumerate() {
            let MemoryGateCase {
                label,
                origin,
                message_id,
                extra,
                rule_allowed,
                note_allowed,
                live_taint,
            } = case;
            let origin = *origin;
            let message_id = *message_id;
            let rule_allowed = *rule_allowed;
            let note_allowed = *note_allowed;
            let live_taint = *live_taint;
            let run = Id::new();
            let mut data = json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message_id.unwrap_or_else(Id::new),
                "origin": origin,
            });
            if let (Some(target), Some(patch)) = (data.as_object_mut(), extra.as_object()) {
                for (k, v) in patch {
                    target.insert(k.clone(), v.clone());
                }
            }
            state
                .apply(&Event {
                    seq: Seq::from_i64(20 + index as i64).unwrap(),
                    kind: EventKind::RunQueued,
                    version: KIND_VERSION,
                    at: Timestamp::UNIX_EPOCH,
                    author: Author::User(owner),
                    acting: Some(owner),
                    command: Some(Id::new()),
                    data,
                })
                .unwrap();
            let run_view = &state.hot().runs[&run];
            assert_eq!(
                run_may_mutate_memory(run_view.origin, run_view.origin_attended),
                rule_allowed,
                "{label}"
            );

            // Remember Rule: strictly User only.
            let rule_write = plan_memory_with_entries_for_taint(
                state.hot(),
                &existing_entries,
                bot,
                owner,
                chat,
                run,
                &MemoryCall::Remember {
                    kind: MemoryKind::Rule,
                    scope: None,
                    text: format!("rule for {label}"),
                    replaces: Vec::new(),
                },
                live_taint,
            );
            if rule_allowed {
                assert!(
                    matches!(rule_write, MemoryWrite::Add { .. }),
                    "{label} Rule should succeed"
                );
            } else {
                match rule_write {
                    MemoryWrite::Nothing(message) => {
                        assert_eq!(
                            message, NON_USER_RUN_RULE_MEMORY_REFUSAL,
                            "{label} Rule must return the non-User rule refusal"
                        );
                    }
                    MemoryWrite::Add { .. } | MemoryWrite::Remove { .. } => {
                        panic!("{label} Rule must be refused")
                    }
                }
            }

            // Remember Note: allowed for User and clean OwnerWatched/OwnerSchedule.
            let note_write = plan_memory_with_entries_for_taint(
                state.hot(),
                &existing_entries,
                bot,
                owner,
                chat,
                run,
                &MemoryCall::Remember {
                    kind: MemoryKind::Note,
                    scope: None,
                    text: format!("note for {label}"),
                    replaces: Vec::new(),
                },
                live_taint,
            );
            if note_allowed {
                assert!(
                    matches!(note_write, MemoryWrite::Add { .. }),
                    "{label} Note should succeed"
                );
            } else {
                match note_write {
                    MemoryWrite::Nothing(message) => {
                        assert_eq!(
                            message, NON_USER_RUN_MEMORY_REFUSAL,
                            "{label} Note must return the non-User refusal"
                        );
                    }
                    MemoryWrite::Add { .. } | MemoryWrite::Remove { .. } => {
                        panic!("{label} Note must be refused")
                    }
                }
            }

            // Forget Note follows note_allowed.
            let forget_note = plan_memory_with_entries_for_taint(
                state.hot(),
                &existing_entries,
                bot,
                owner,
                chat,
                run,
                &MemoryCall::Forget {
                    ids: vec![existing_note_id],
                    text: None,
                },
                live_taint,
            );
            if note_allowed {
                assert!(
                    matches!(forget_note, MemoryWrite::Remove { .. }),
                    "{label} forget Note should succeed"
                );
            } else {
                assert!(
                    matches!(forget_note, MemoryWrite::Nothing(ref m) if m == NON_USER_RUN_MEMORY_REFUSAL),
                    "{label} forget Note must be refused"
                );
            }

            // Forget Rule is strictly User only even when note_allowed is true,
            // whether addressed by id or by text, and Note may never replace a Rule.
            let forget_rule = plan_memory_with_entries_for_taint(
                state.hot(),
                &existing_entries,
                bot,
                owner,
                chat,
                run,
                &MemoryCall::Forget {
                    ids: vec![existing_rule_id],
                    text: None,
                },
                live_taint,
            );
            if rule_allowed {
                assert!(
                    matches!(forget_rule, MemoryWrite::Remove { .. }),
                    "{label} forget Rule should succeed"
                );
            } else {
                assert!(
                    matches!(forget_rule, MemoryWrite::Nothing(_)),
                    "{label} forget Rule must be refused"
                );
                let forget_rule_by_text = plan_memory_with_entries_for_taint(
                    state.hot(),
                    &existing_entries,
                    bot,
                    owner,
                    chat,
                    run,
                    &MemoryCall::Forget {
                        ids: Vec::new(),
                        text: Some("Keep answers brief.".to_owned()),
                    },
                    live_taint,
                );
                assert!(
                    matches!(forget_rule_by_text, MemoryWrite::Nothing(_)),
                    "{label} forget Rule by text must not remove Guidelines"
                );
                let replace_rule_with_note = plan_memory_with_entries_for_taint(
                    state.hot(),
                    &existing_entries,
                    bot,
                    owner,
                    chat,
                    run,
                    &MemoryCall::Remember {
                        kind: MemoryKind::Note,
                        scope: None,
                        text: "override attempt".to_owned(),
                        replaces: vec![existing_rule_id],
                    },
                    live_taint,
                );
                assert!(
                    matches!(replace_rule_with_note, MemoryWrite::Nothing(_)),
                    "{label} Note write must never replace an existing Rule"
                );
            }

            // Reading memories stays allowed regardless of RunOrigin.
            let list = plan_memory_with_entries(
                state.hot(),
                &existing_entries,
                bot,
                owner,
                chat,
                run,
                &MemoryCall::List,
            );
            match list {
                MemoryWrite::Nothing(output) => {
                    assert!(
                        output.contains("Build uses cargo."),
                        "{label} list_memories stays readable: {output}"
                    );
                }
                MemoryWrite::Add { .. } | MemoryWrite::Remove { .. } => {
                    panic!("{label} list_memories returned unexpected write");
                }
            }
        }
    }
}
