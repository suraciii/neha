//! Thin pointers for Thread links pasted into the triggering User message.
//!
//! Only the triggering Message is scanned for the Step-1 prefix; consumed
//! Steers keep their own turns and never rewrite it. Each Thread reference
//! becomes one compact line carrying the identifiers and sanitized names the
//! acting User and Bot may both read; an unreadable or missing Thread gets a
//! neutral line that still stops a web-capable Model from fetching the link.

use std::collections::HashMap;

use neha::entity_ref::{MAX_ENTITY_TITLE_CHARS, extract_thread_references, sanitize_display_text};
use neha::id::Id;
use neha::record::{Author, RunOrigin};
use neha_loop::model::{Message as LoopMessage, Role as LoopRole};

use crate::error::BotError;
use neha_record::state::{StateRef, resolve_readable_target_container};
use neha_record::store::RecordBackend;
use neha_record::store::read::{HistorySnapshot, ThreadSnapshot};

/// The most distinct Thread references one trigger message may annotate.
pub const MAX_REFERENCED_THREADS: usize = 8;

fn sanitize_note_text(raw: &str) -> String {
    // `sanitize_display_text` collapses newlines and drops controls/bidi; a
    // double quote would end the quoted attribute in the pointer line.
    sanitize_display_text(raw, MAX_ENTITY_TITLE_CHARS).replace('"', "'")
}

fn unreadable_line(thread: Id) -> String {
    format!("[Neha internal link (not readable in this conversation): neha:thread/{thread}]")
}

/// Builds the trigger-turn Thread pointer note for one Run, or `None` when the
/// triggering Message carries no Thread references.
///
/// SQL reads happen without the State lock; the live Run and readability
/// intersection are checked only after the rows arrive. Every reference keeps
/// its position in first-seen order and at most [`MAX_REFERENCED_THREADS`] are
/// annotated.
pub async fn load_referenced_threads_note(
    store: &dyn RecordBackend,
    state: StateRef<'_>,
    snapshot: &HistorySnapshot,
    allowed_origins: &[String],
) -> Result<Option<String>, BotError> {
    let run_message = {
        let guard = state.read().map_err(|_| BotError::internal("state lock"))?;
        let run = guard
            .runs
            .get(&snapshot.run)
            .ok_or_else(|| BotError::internal("the Run is gone"))?;
        if run.subagent.is_some()
            || matches!(
                run.origin,
                RunOrigin::Subagent | RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
            )
        {
            return Ok(None);
        }
        run.message
    };
    let origins: Vec<&str> = allowed_origins.iter().map(String::as_str).collect();
    let mut thread_ids: Vec<Id> = Vec::new();
    if let Some(message) = snapshot.message(run_message)
        && (matches!(message.author, Author::User(_))
            || (snapshot.group && message.thread_id == Some(message.id)))
    {
        for thread in extract_thread_references(&message.text, &origins, MAX_REFERENCED_THREADS) {
            if !thread_ids.contains(&thread) {
                thread_ids.push(thread);
            }
            if thread_ids.len() >= MAX_REFERENCED_THREADS {
                break;
            }
        }
    }
    if thread_ids.is_empty() {
        return Ok(None);
    }

    let reader = store.reader();
    let threads = reader
        .threads_by_ids(&thread_ids)
        .await
        .map_err(|error| BotError::internal(format!("referenced threads: {error}")))?;
    let mut by_id: HashMap<Id, ThreadSnapshot> = threads
        .into_iter()
        .map(|snapshot| (snapshot.thread.id, snapshot))
        .collect();
    let pairs: Vec<(Id, Id)> = by_id
        .values()
        .map(|snapshot| (snapshot.thread.chat, snapshot.thread.id))
        .collect();
    let mut bound_titles: HashMap<Id, String> = HashMap::new();
    if !pairs.is_empty() {
        let mut tasks = reader
            .tasks_for_threads(&pairs)
            .await
            .map_err(|error| BotError::internal(format!("referenced thread tasks: {error}")))?;
        tasks.sort_unstable_by_key(|task| task.task);
        for task in tasks {
            let Some(title) = task.title.as_deref() else {
                continue;
            };
            let title = sanitize_note_text(title);
            if title.is_empty() {
                continue;
            }
            bound_titles.entry(task.thread).or_insert(title);
        }
    }

    let guard = state.read().map_err(|_| BotError::internal("state lock"))?;
    let run = guard
        .runs
        .get(&snapshot.run)
        .ok_or_else(|| BotError::internal("the Run is gone"))?;
    let mut lines = Vec::with_capacity(thread_ids.len());
    for thread_id in &thread_ids {
        let Some(thread) = by_id.remove(thread_id) else {
            lines.push(unreadable_line(*thread_id));
            continue;
        };
        let Ok(container_id) =
            resolve_readable_target_container(&guard, run, Some(thread.thread.chat), false)
        else {
            lines.push(unreadable_line(*thread_id));
            continue;
        };
        let title = bound_titles
            .get(thread_id)
            .cloned()
            .unwrap_or_else(|| sanitize_note_text(&thread.thread.preview));
        let group_name = guard
            .groups
            .get(&container_id)
            .map(|group| sanitize_note_text(&group.name))
            .or_else(|| {
                guard
                    .boards
                    .get(&container_id)
                    .map(|board| sanitize_note_text(&board.name))
            })
            .unwrap_or_default();
        lines.push(format!(
            "[Referenced Thread: title=\"{title}\" group=\"{container_id}\" group_name=\"{group_name}\" thread=\"{thread_id}\" link=\"neha:thread/{thread_id}\"]"
        ));
    }
    Ok((!lines.is_empty()).then(|| lines.join("\n")))
}

/// Attaches the Thread pointer note to the trailing User turn when one ends
/// `history`, or pushes a trailing User turn so the system prompt prefix and
/// earlier history stay byte-identical for KV prefix caching.
pub fn append_referenced_threads_note(history: &mut Vec<LoopMessage>, note: Option<&str>) {
    let Some(note) = note.filter(|note| !note.is_empty()) else {
        return;
    };
    if history.last().is_some_and(|entry| {
        entry.role == LoopRole::User
            && entry
                .content
                .as_deref()
                .is_some_and(|content| content.contains(note))
    }) {
        return;
    }
    if let Some(last) = history
        .last_mut()
        .filter(|entry| entry.role == LoopRole::User)
    {
        let content = last.content.get_or_insert_default();
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(note);
    } else {
        history.push(LoopMessage::user(note.to_owned()));
    }
}
