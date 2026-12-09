//! The Bot's read-only history tools.
//!
//! `search_history` finds earlier Messages and `read_history` reads them back
//! or replays one pruned tool result. Both are Record operations: they reach no
//! Computer, ask no approval, and read only the Run's own Conversation. Every
//! read stays at or before the Run's start cursor, so a concurrent Message
//! never changes what a replay sees.
//!
//! The answers are formatted here, but the events are recorded by the
//! Recorder: a resumed Run reads the answer it recorded instead of the record
//! again.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::Author;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_loop::LoopError;
use neha_loop::tools::{HistoryAuthor, MemoryCall, ReadHistoryCall, SearchHistoryCall};
use serde::Serialize;

use crate::runs::recovery::{RecordedToolNames, recorded_call_result};
use crate::state::{MessageView, State};
use crate::store::Store;
use crate::store::read::{
    HistoryAuthor as StoreAuthor, HistorySearchRequest, HistoryWindowRequest,
    ThreadActivityRequest, message_model_text,
};

/// The longest answer one history call records, in UTF-8 bytes.
const MAX_ANSWER_BYTES: usize = 28 * 1024;

/// The longest snippet one search match carries, in characters.
const SNIPPET_CHARS: usize = 200;

/// The characters of a snippet that show before the matched words.
const SNIPPET_LEAD_CHARS: usize = 60;

/// How many bytes one window answer may serialize to.
const MAX_WINDOW_BYTES: usize = 24 * 1024;

/// The one Group Thread a search or read may touch.
type ThreadFilter = Option<Id>;

/// The Conversation one history read may touch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HistoryScope {
    /// The Run that asks.
    pub(crate) run: Id,
    /// The Chat the Run works in.
    pub(crate) chat: Id,
    /// The Bot that works the Run.
    pub(crate) bot: Id,
    /// The User the Bot acts for.
    pub(crate) acting: Id,
    /// Whether the Chat is a Group.
    pub(crate) group: bool,
    /// The Run's start cursor: no Message after it is read.
    pub(crate) cutoff: Seq,
}

impl HistoryScope {
    /// Reads the scope from the Run the record holds.
    pub(crate) fn for_run(state: &State, run: Id) -> Result<Self, LoopError> {
        let view = state
            .runs
            .get(&run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;

        Ok(Self {
            run,
            chat: view.chat,
            bot: view.bot,
            acting: view.acting,
            group: state.groups.contains_key(&view.chat),
            cutoff: view.started.unwrap_or(view.seq),
        })
    }
}

/// Answers one history tool call from the record.
pub(crate) async fn answer(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &dyn RecordedToolNames,
    request: &MemoryCall,
) -> Result<String, LoopError> {
    // Every path checks the Conversation boundary before it reads: a Run that
    // outlives its membership fails closed even for a recorded result.
    {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        if let Err(refusal) = access(&state, scope, None) {
            return Ok(refusal);
        }
    }
    let answer = match request {
        MemoryCall::SearchHistory(call) => search(store, state, scope, call).await?,
        MemoryCall::ReadHistory(call) => read(store, state, scope, mcp, call).await?,
        _ => {
            return Err(LoopError::Record(
                "the history reader was given another memory call".to_owned(),
            ));
        }
    };

    Ok(bound_answer(answer))
}

/// Whether the Run may still read its Conversation.
pub(crate) fn still_allowed(state: &State, scope: &HistoryScope) -> bool {
    access(state, scope, None).is_ok()
}

/// The answer a call reads when its Conversation boundary closed mid-query.
pub(crate) fn lost_access_answer(scope: &HistoryScope) -> String {
    if scope.group {
        group_refusal()
    } else {
        chat_closed_refusal()
    }
}

/// Keeps one answer within the bytes a Record event may hold.
///
/// Every answer is trimmed at its own layer, so this only guards a bug: it
/// returns a valid JSON document rather than cutting the serialized answer.
fn bound_answer(answer: String) -> String {
    if answer.len() <= MAX_ANSWER_BYTES {
        return answer;
    }

    serde_json::json!({
        "error": "the answer is larger than this call may record",
        "truncated": true,
    })
    .to_string()
}

/// Refuses a Group whose acting User or Bot no longer reads it.
fn group_refusal() -> String {
    "You no longer read this Group, so its history is not available.".to_owned()
}

/// Refuses a Chat the Run can no longer read.
fn chat_closed_refusal() -> String {
    "This Conversation is no longer available.".to_owned()
}

/// Refuses a Thread in a 1:1 Chat, which has none.
fn chat_thread_refusal() -> String {
    "This Chat has no Threads; its history is the Messages in this Chat.".to_owned()
}

/// The refusal for a Thread the Group does not hold.
fn unknown_thread_refusal(thread: Id) -> String {
    format!("This Group has no Thread {thread}.")
}

/// Checks one history call's Conversation boundary and Thread.
///
/// A Group is rechecked against the live membership every time: a Run that
/// outlives its acting User's membership or the Bot's must fail closed. A 1:1
/// Chat accepts no Thread at all, and a Group Thread must still be in the
/// Group.
fn access(state: &State, scope: &HistoryScope, thread: Option<Id>) -> Result<ThreadFilter, String> {
    if scope.group {
        // Both the acting User and the Bot must still read the Group: a Run
        // that outlives either membership must fail closed.
        if state.reads_group(scope.chat, scope.acting).is_none()
            || state.bot_role(scope.chat, scope.bot).is_none()
        {
            return Err(group_refusal());
        }
        if let Some(thread) = thread
            && state.thread(scope.chat, thread).is_none()
        {
            return Err(unknown_thread_refusal(thread));
        }
        Ok(thread)
    } else {
        // A one-to-one Chat must still exist and stay readable for this User
        // and Bot. This also fails closed when a Group was deleted before the
        // Run closed, because a deleted Group has neither Group nor Chat row.
        if !state
            .reads_chat(scope.chat, scope.acting)
            .is_some_and(|chat| chat.bot == scope.bot)
        {
            return Err(chat_closed_refusal());
        }
        if thread.is_some() {
            return Err(chat_thread_refusal());
        }
        Ok(None)
    }
}

/// Searches one Conversation's history, or lists a Group's Threads.
async fn search(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &SearchHistoryCall,
) -> Result<String, LoopError> {
    let thread = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match access(&state, scope, call.thread) {
            Ok(thread) => thread,
            Err(refusal) => return Ok(refusal),
        }
    };
    if call.terms.is_empty() && scope.group && thread.is_none() && call.author.is_none() {
        return thread_list(store, scope, call).await;
    }
    let terms: Vec<String> = call
        .terms
        .iter()
        .map(|term| crate::search::fold_search_text(term))
        .collect();
    let limit = call.limit.saturating_add(1);
    let mut matches = store
        .reader()
        .search_conversation_history(HistorySearchRequest {
            chat: scope.chat,
            terms: terms.clone(),
            thread,
            author: call.author.map(store_author),
            since: call.since,
            until: call.until,
            before_seq: call.before_seq,
            max_seq: scope.cutoff,
            limit,
        })
        .await
        .map_err(|error| LoopError::Record(format!("history search: {error}")))?;
    matches.sort_by_key(|message| std::cmp::Reverse(message.seq));
    let mut has_more = matches.len() > call.limit;
    matches.truncate(call.limit);
    let state = state
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
    let mut entries: Vec<SearchMatch> = matches
        .iter()
        .map(|message| {
            let (kind, name) = author_fields(&state, message);
            SearchMatch {
                seq: message.seq.as_i64(),
                message: message.id,
                thread: message.thread_id,
                at: message.at,
                author_kind: kind,
                author_name: name,
                snippet: snippet(&state, message, &terms, scope.chat),
                file: message
                    .file
                    .and_then(|file| state.files.get_keyed(&(file, scope.chat)))
                    .map(|file| FileRef {
                        id: file.id,
                        name: file.name.clone(),
                    }),
            }
        })
        .collect();
    // A wide snippet may serialize larger than its text: drop the oldest
    // matches until the whole document fits, and report where to continue.
    loop {
        let output = SearchOutput {
            scope: scope_name(scope.group),
            matches: &entries,
            has_more,
            next_before_seq: if has_more {
                entries.last().map(|entry| entry.seq)
            } else {
                None
            },
        };
        let answer = serialize(&output)?;
        if answer.len() <= MAX_ANSWER_BYTES || entries.is_empty() {
            return Ok(answer);
        }
        entries.pop();
        has_more = true;
    }
}

/// Lists the Group's Threads as they stood at the Run's start cursor.
async fn thread_list(
    store: &Store,
    scope: &HistoryScope,
    call: &SearchHistoryCall,
) -> Result<String, LoopError> {
    // The Thread rows hold the latest activity; the activity read answers
    // what each Thread held at or before the Run's cursor, so a reply that
    // landed after the start does not erase a Thread from this snapshot.
    let activity = store
        .reader()
        .group_thread_activity(ThreadActivityRequest {
            group: scope.chat,
            max_seq: scope.cutoff,
        })
        .await
        .map_err(|error| LoopError::Record(format!("history Threads: {error}")))?;
    let threads = store
        .reader()
        .threads_for_group(scope.chat)
        .await
        .map_err(|error| LoopError::Record(format!("history Threads: {error}")))?;
    let views: HashMap<Id, &crate::store::read::ThreadSnapshot> = threads
        .iter()
        .map(|thread| (thread.thread.id, thread))
        .collect();
    let mut entries: Vec<ThreadEntry> = activity
        .into_iter()
        .filter(|thread| call.since.is_none_or(|since| thread.last_at >= since))
        .filter(|thread| call.until.is_none_or(|until| thread.last_at <= until))
        .filter(|thread| {
            call.before_seq
                .is_none_or(|before| thread.last_seq < before)
        })
        .filter_map(|thread| {
            let view = views.get(&thread.thread)?;
            Some(ThreadEntry {
                thread: thread.thread,
                preview: view.thread.preview.clone(),
                reply_count: thread.reply_count,
                last_activity: thread.last_at,
                last_activity_seq: thread.last_seq.as_i64(),
            })
        })
        .collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_activity_seq));
    let mut has_more = entries.len() > call.limit;
    entries.truncate(call.limit);
    loop {
        let output = ThreadsOutput {
            scope: scope_name(true),
            threads: &entries,
            has_more,
            next_before_seq: if has_more {
                entries.last().map(|entry| entry.last_activity_seq)
            } else {
                None
            },
        };
        let answer = serialize(&output)?;
        if answer.len() <= MAX_ANSWER_BYTES || entries.is_empty() {
            return Ok(answer);
        }
        entries.pop();
        has_more = true;
    }
}

/// Reads one window of Messages or one recorded tool result.
async fn read(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &dyn RecordedToolNames,
    call: &ReadHistoryCall,
) -> Result<String, LoopError> {
    match call {
        ReadHistoryCall::Window {
            around_seq,
            after_seq,
            before_seq,
            thread,
            limit,
        } => {
            let (thread, empty) = {
                let state = state
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                let thread = match access(&state, scope, *thread) {
                    Ok(thread) => thread,
                    Err(refusal) => return Ok(refusal),
                };
                // An `around_seq` read stays in the Thread that holds the
                // anchor, so concurrent Group Threads never interleave. An
                // anchor the snapshot does not hold answers an empty window
                // instead of widening to every Thread.
                match *around_seq {
                    None => (thread, false),
                    Some(seq) if seq > scope.cutoff => (thread, true),
                    Some(seq) if scope.group && thread.is_none() => {
                        match anchor_thread(&state, scope.chat, seq) {
                            Some(thread) => (Some(thread), false),
                            None => (None, true),
                        }
                    }
                    Some(_) => (thread, false),
                }
            };
            let messages = if empty {
                Vec::new()
            } else {
                store
                    .reader()
                    .read_conversation_window(HistoryWindowRequest {
                        chat: scope.chat,
                        thread,
                        around_seq: *around_seq,
                        after_seq: *after_seq,
                        before_seq: *before_seq,
                        max_seq: scope.cutoff,
                        limit: *limit,
                    })
                    .await
                    .map_err(|error| LoopError::Record(format!("history window: {error}")))?
            };
            let state = state
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

            Ok(window_output(&state, scope, messages))
        }
        ReadHistoryCall::Result {
            call,
            offset,
            limit,
        } => recorded_result_output(state, scope, mcp, call, *offset, *limit),
    }
}

/// The Thread that holds one Message, when the snapshot holds it.
fn anchor_thread(state: &State, chat: Id, seq: Seq) -> Option<Id> {
    state
        .messages
        .get_at(chat, seq)
        .ok()
        .flatten()
        .and_then(|message| message.thread_id)
}

/// Formats one window of Messages, bounded as one valid JSON document.
fn window_output(state: &State, scope: &HistoryScope, messages: Vec<MessageView>) -> String {
    let mut entries: Vec<HistoryMessageEntry> = Vec::with_capacity(messages.len());
    let mut truncated = false;
    let mut next_after_seq = None;
    for message in &messages {
        let entry = history_message(state, scope, message);
        if window_fits(scope, &entries, Some(&entry)) {
            entries.push(entry);
            continue;
        }
        truncated = true;
        if !entries.is_empty() {
            // Stop at a Message boundary: the caller pages on from the last
            // whole Message and reads this one as the head of a new window.
            next_after_seq = entries.last().map(|entry| entry.seq);
            break;
        }
        // The first Message is larger than a whole window: answer its opening
        // so the call still says something, and keep the document valid JSON.
        if let Some(partial) = fit_partial_entry(scope, &entry) {
            if messages.len() > 1 {
                next_after_seq = Some(partial.seq);
            }
            entries.push(partial);
        }
        break;
    }
    // The final fields can be a byte or two wider than the estimate argued
    // with; drop whole Messages until the real document fits.
    loop {
        let next_before_seq = entries.first().map(|entry| entry.seq);
        let answer = serialize(&WindowOutput {
            scope: scope_name(scope.group),
            messages: entries.iter().collect(),
            truncated,
            next_after_seq,
            next_before_seq,
        })
        .unwrap_or_else(|error| error.to_string());
        if answer.len() <= MAX_WINDOW_BYTES || entries.is_empty() {
            return answer;
        }
        entries.pop();
        truncated = true;
        next_after_seq = entries.last().map(|entry| entry.seq);
    }
}

/// Whether one window document with the entries still fits its budget.
///
/// Serializes the longest shape the final answer can take: `truncated: false`
/// (five bytes vs four for `true`) and whichever cursor representation is wider
/// between a number and `null` (four bytes). A document that fits this worst
/// case fits whichever final shape `window_output` emits.
fn window_fits(
    scope: &HistoryScope,
    entries: &[HistoryMessageEntry],
    extra: Option<&HistoryMessageEntry>,
) -> bool {
    let messages: Vec<&HistoryMessageEntry> = entries.iter().chain(extra).collect();
    let after = extra
        .or_else(|| entries.last())
        .map(|entry| entry.seq)
        .filter(|seq| *seq >= 10_000);
    let before = entries
        .first()
        .or(extra)
        .map(|entry| entry.seq)
        .filter(|seq| *seq >= 10_000);
    serialize(&WindowOutput {
        scope: scope_name(scope.group),
        messages,
        truncated: false,
        next_after_seq: after,
        next_before_seq: before,
    })
    .is_ok_and(|answer| answer.len() <= MAX_WINDOW_BYTES)
}

/// The longest opening of one Message whose final window document fits.
///
/// Uses `window_fits` so the opening stays within budget whether or not more
/// Messages follow it (which determines whether `next_after_seq` is set).
fn fit_partial_entry(
    scope: &HistoryScope,
    entry: &HistoryMessageEntry,
) -> Option<HistoryMessageEntry> {
    let starts: Vec<usize> = entry
        .text
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(entry.text.len()))
        .collect();
    let (mut low, mut high) = (0usize, starts.len() - 1);
    let mut best = None;
    while low <= high {
        let middle = low + (high - low) / 2;
        let mut candidate = entry.clone();
        candidate.text = entry.text[..starts[middle]].to_owned();
        if window_fits(scope, &[], Some(&candidate)) {
            best = Some(candidate);
            low = middle + 1;
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }

    best
}

/// Reads one recorded tool result and slices it on character boundaries.
fn recorded_result_output(
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &dyn RecordedToolNames,
    call: &str,
    offset: usize,
    limit: usize,
) -> Result<String, LoopError> {
    let found = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        recorded_call_result(&state, scope.run, mcp, call).map_err(LoopError::Record)?
    };
    let Some(result) = found else {
        return Ok(missing_result(call));
    };
    let mut text = result.text;
    if result.image {
        text.push_str("\n\n[image omitted; screenshot is not re-attached]");
    }

    Ok(result_answer(call, &text, offset, limit))
}

/// The JSON one recorded result answers with, sliced at character boundaries.
fn result_answer(call: &str, text: &str, offset: usize, limit: usize) -> String {
    let total = text.len();
    let start = ceil_char_boundary(text, offset.min(total));
    let mut end = floor_char_boundary(text, total.min(start.saturating_add(limit)));
    // A limit smaller than the next character still returns that character:
    // an empty answer with the same offset would page in place forever.
    if end == start && start < total {
        end = next_char_boundary(text, start);
    }
    if call_answer_fits(call, text, start, end, total) {
        return call_answer(call, text, start, end, total);
    }
    // JSON escaping can make one byte of text cost several bytes of answer:
    // find the longest prefix whose whole document fits, and report the offset
    // the caller continues from.
    let mut boundaries = Vec::new();
    let mut at = start;
    while at < end {
        at = next_char_boundary(text, at);
        boundaries.push(at);
    }
    let (mut low, mut high) = (0usize, boundaries.len().saturating_sub(1));
    let mut best = None;
    while low <= high && !boundaries.is_empty() {
        let middle = low + (high - low) / 2;
        if call_answer_fits(call, text, start, boundaries[middle], total) {
            best = Some(boundaries[middle]);
            low = middle + 1;
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }
    let end = best.unwrap_or(start);

    call_answer(call, text, start, end, total)
}

/// Whether one result document with a slice still fits its budget.
fn call_answer_fits(call: &str, text: &str, start: usize, end: usize, total: usize) -> bool {
    serialize(&CallOutput {
        call_id: call.to_owned(),
        offset: start,
        total_bytes: total,
        text: text.get(start..end).unwrap_or_default().to_owned(),
        truncated: end < total,
        next_offset: (end < total).then_some(end),
    })
    .is_ok_and(|answer| answer.len() <= MAX_ANSWER_BYTES)
}

/// The result document for one slice.
fn call_answer(call: &str, text: &str, start: usize, end: usize, total: usize) -> String {
    serialize(&CallOutput {
        call_id: call.to_owned(),
        offset: start,
        total_bytes: total,
        text: text.get(start..end).unwrap_or_default().to_owned(),
        truncated: end < total,
        next_offset: (end < total).then_some(end),
    })
    .unwrap_or_else(|error| {
        serde_json::json!({"error": format!("history result answer: {error}")}).to_string()
    })
}

/// The text one call reads when the Run recorded no such result.
fn missing_result(call: &str) -> String {
    format!("no recorded tool result for call {call} in this run")
}

/// Rounds a byte offset up to the next character boundary.
fn ceil_char_boundary(text: &str, mut offset: usize) -> usize {
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }

    offset
}

/// Rounds a byte offset down to the previous character boundary.
fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }

    offset
}

/// Returns the boundary just after the character that starts at `offset`.
fn next_char_boundary(text: &str, offset: usize) -> usize {
    let mut end = offset.saturating_add(1);
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }

    end
}

/// Serializes one answer, mapping a serialization failure to the loop error.
fn serialize(value: &impl Serialize) -> Result<String, LoopError> {
    serde_json::to_string(value)
        .map_err(|error| LoopError::Record(format!("history answer: {error}")))
}

/// The scope name one answer states.
fn scope_name(group: bool) -> &'static str {
    if group { "group" } else { "chat" }
}

/// The author kind and display name of one Message.
fn author_fields(state: &State, message: &MessageView) -> (&'static str, String) {
    match message.author {
        Author::User(user) => (
            "user",
            state
                .users
                .get(&user)
                .map_or_else(|| user.to_string(), |view| view.display_name.clone()),
        ),
        Author::Bot(bot) => (
            "bot",
            state
                .bots
                .get(&bot)
                .map_or_else(|| bot.to_string(), |view| view.name.clone()),
        ),
    }
}

/// Returns one Message's text around the first matched word.
fn snippet(state: &State, message: &MessageView, terms: &[String], chat: Id) -> String {
    let file = message
        .file
        .and_then(|file| state.files.get_keyed(&(file, chat)));
    let text = message_model_text(message, file);
    if terms.is_empty() {
        return preview(&text, SNIPPET_CHARS);
    }
    let Some((first, last)) = matched_characters(&text, terms) else {
        return preview(&text, SNIPPET_CHARS);
    };
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    let start = first.saturating_sub(SNIPPET_LEAD_CHARS);
    let matched = last + 1 - first;
    let window = SNIPPET_CHARS.max(matched + SNIPPET_LEAD_CHARS);
    let end = (start + window).min(characters.len());
    let start_byte = characters.get(start).map_or(0, |(byte, _)| *byte);
    let end_byte = characters.get(end).map_or(text.len(), |(byte, _)| *byte);
    let mut snippet = text[start_byte..end_byte]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < characters.len() {
        snippet.push('…');
    }

    snippet
}

/// Finds the first and last original character the folded words cover.
fn matched_characters(text: &str, terms: &[String]) -> Option<(usize, usize)> {
    if text.is_empty() || terms.is_empty() {
        return None;
    }
    let (folded, offsets) = crate::search::fold_search_text_with_offsets(text);
    let (at, len) = terms
        .iter()
        .filter_map(|term| folded.find(term).map(|at| (at, term.len())))
        .min_by_key(|(at, _)| *at)?;
    let end_folded = at + len;
    let first = offsets
        .iter()
        .enumerate()
        .rev()
        .find(|(_, byte)| **byte <= at)?
        .0;
    let last = offsets
        .iter()
        .enumerate()
        .rev()
        .find(|(_, byte)| **byte < end_folded)?
        .0;

    Some((first, last))
}

/// Returns the first characters of one Message's text on one line.
fn preview(text: &str, characters: usize) -> String {
    let mut preview = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = preview.char_indices().nth(characters) {
        preview.truncate(cut);
        preview.push('…');
    }

    preview
}

/// One entry of a window answer.
fn history_message(
    state: &State,
    scope: &HistoryScope,
    message: &MessageView,
) -> HistoryMessageEntry {
    let (kind, name) = author_fields(state, message);
    let file = message
        .file
        .and_then(|file| state.files.get_keyed(&(file, scope.chat)));

    HistoryMessageEntry {
        seq: message.seq.as_i64(),
        message: message.id,
        thread: message.thread_id,
        at: message.at,
        author_kind: kind,
        author_name: name,
        text: message_model_text(message, file),
    }
}

fn store_author(author: HistoryAuthor) -> StoreAuthor {
    match author {
        HistoryAuthor::User => StoreAuthor::User,
        HistoryAuthor::Bot => StoreAuthor::Bot,
    }
}

/// The JSON one search answers with.
#[derive(Serialize)]
struct SearchOutput<'a> {
    scope: &'static str,
    matches: &'a [SearchMatch],
    has_more: bool,
    next_before_seq: Option<i64>,
}

#[derive(Clone, Serialize)]
struct SearchMatch {
    seq: i64,
    message: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread: Option<Id>,
    at: Timestamp,
    author_kind: &'static str,
    author_name: String,
    snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<FileRef>,
}

#[derive(Clone, Serialize)]
struct FileRef {
    id: Id,
    name: String,
}

/// The JSON one Group Thread list answers with.
#[derive(Serialize)]
struct ThreadsOutput<'a> {
    scope: &'static str,
    threads: &'a [ThreadEntry],
    has_more: bool,
    next_before_seq: Option<i64>,
}

#[derive(Clone, Serialize)]
struct ThreadEntry {
    thread: Id,
    preview: String,
    reply_count: u32,
    last_activity: Timestamp,
    last_activity_seq: i64,
}

/// The JSON one Message window answers with.
#[derive(Serialize)]
struct WindowOutput<'a> {
    scope: &'static str,
    messages: Vec<&'a HistoryMessageEntry>,
    truncated: bool,
    next_after_seq: Option<i64>,
    next_before_seq: Option<i64>,
}

#[derive(Clone, Serialize)]
struct HistoryMessageEntry {
    seq: i64,
    message: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread: Option<Id>,
    at: Timestamp,
    author_kind: &'static str,
    author_name: String,
    text: String,
}

/// The JSON one recorded tool result answers with.
#[derive(Serialize)]
struct CallOutput {
    call_id: String,
    offset: usize,
    total_bytes: usize,
    text: String,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_offset: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(seq: i64, text: &str) -> MessageView {
        MessageView {
            id: Id::new(),
            chat: Id::new(),
            author: Author::User(Id::new()),
            acting: None,
            text: text.to_owned(),
            file: None,
            card: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(seq).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: Some(false),
            compacted_summary: None,
            run_summary: None,
            app_context: Vec::new(),
        }
    }

    fn scope() -> HistoryScope {
        HistoryScope {
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            group: false,
            cutoff: Seq::from_i64(100).unwrap(),
        }
    }

    #[test]
    fn a_window_stops_at_a_message_boundary_and_says_where_to_continue() {
        let messages: Vec<MessageView> = (0..10)
            .map(|index| message(index + 1, &"x".repeat(4_000)))
            .collect();
        let state = State::default();
        let answer = window_output(&state, &scope(), messages);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["scope"], "chat");
        assert!(
            parsed["messages"].as_array().unwrap().len() < 10,
            "the window drops whole Messages that do not fit"
        );
        assert!(parsed["next_after_seq"].is_number());
        assert!(answer.len() < MAX_ANSWER_BYTES);
    }

    #[test]
    fn a_window_that_fits_says_so_and_names_both_cursors() {
        let messages = vec![message(3, "three"), message(4, "four")];
        let answer = window_output(&State::default(), &scope(), messages);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert_eq!(parsed["truncated"], false);
        assert_eq!(parsed["next_after_seq"], serde_json::Value::Null);
        assert_eq!(parsed["next_before_seq"], 3);
        assert_eq!(parsed["messages"][1]["seq"], 4);
        assert_eq!(parsed["messages"][0]["author_kind"], "user");
    }

    #[test]
    fn one_message_larger_than_the_window_still_answers_its_opening() {
        let messages = vec![message(1, &"é".repeat(40_000))];
        let answer = window_output(&State::default(), &scope(), messages);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["next_after_seq"], serde_json::Value::Null);
        let messages = parsed["messages"].as_array().unwrap();
        assert!(
            !messages.is_empty(),
            "answer {} bytes: {answer}",
            answer.len()
        );
        let text = messages[0]["text"].as_str().unwrap();
        assert!(text.chars().count() > 1_000);
        assert!(answer.len() <= MAX_WINDOW_BYTES);

        // When more Messages follow an oversized head, next_after_seq still
        // points past it so the caller can advance.
        let with_tail = vec![message(10, &"é".repeat(40_000)), message(11, "after")];
        let answer = window_output(&State::default(), &scope(), with_tail);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["next_after_seq"], 10);
        assert!(answer.len() <= MAX_WINDOW_BYTES);
    }

    #[test]
    fn a_quote_heavy_window_stays_one_valid_document() {
        // A quote costs six answer bytes. The window still parses, and its
        // entries are whole Messages or the head of the last one.
        let messages: Vec<MessageView> = (0..5)
            .map(|index| message(index + 1, &"\"".repeat(4_000)))
            .collect();
        let answer = window_output(&State::default(), &scope(), messages);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert_eq!(parsed["truncated"], true);
        assert!(answer.len() <= MAX_WINDOW_BYTES);
    }

    #[test]
    fn a_quote_heavy_result_keeps_a_valid_answer() {
        let text = "\"".repeat(16_384);
        let answer = result_answer("call-0", &text, 0, 16_384);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert!(answer.len() <= MAX_ANSWER_BYTES);
        let returned = parsed["text"].as_str().unwrap();
        assert!(!returned.is_empty());
        assert_eq!(parsed["offset"], 0);
        assert_eq!(parsed["truncated"], true);
        let next = usize::try_from(parsed["next_offset"].as_u64().unwrap()).unwrap();
        assert_eq!(next, returned.len(), "the cursor advances by what it read");
    }

    #[test]
    fn a_one_byte_read_returns_one_character_and_advances() {
        let answer = result_answer("call-0", "你好世界", 0, 1);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert_eq!(parsed["text"], "你");
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["next_offset"], 3);

        // An offset inside a character rounds up to its start.
        let answer = result_answer("call-0", "你好世界", 1, 3);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(parsed["offset"], 3);
        assert_eq!(parsed["text"], "好");
    }

    #[test]
    fn a_bound_keeps_the_answer_inside_one_record_event() {
        let answer = bound_answer("你".repeat(20_000));
        assert!(answer.len() <= MAX_ANSWER_BYTES);
        assert!(serde_json::from_str::<serde_json::Value>(&answer).is_ok());
        assert_eq!(bound_answer("short".to_owned()), "short");
    }

    #[test]
    fn a_slice_never_splits_a_multibyte_character() {
        let text = "你好世界";
        assert_eq!(ceil_char_boundary(text, 1), 3);
        assert_eq!(floor_char_boundary(text, 4), 3);
        assert_eq!(ceil_char_boundary(text, 3), 3);
        assert_eq!(floor_char_boundary(text, 3), 3);
        assert_eq!(ceil_char_boundary(text, 12), 12);
        assert_eq!(floor_char_boundary(text, 0), 0);
        assert_eq!(next_char_boundary(text, 3), 6);
    }

    #[test]
    fn a_snippet_keeps_the_matched_words_on_a_character_boundary() {
        let state = State::default();
        let entry = message(1, "the quarterly Budget review is on Friday");
        let terms = ["budget".to_owned(), "friday".to_owned()];

        assert_eq!(
            snippet(&state, &entry, &terms, Id::new()),
            "the quarterly Budget review is on Friday"
        );
        let long = message(
            1,
            &format!("{} budget {}", "é".repeat(200), "é".repeat(200)),
        );
        let found = snippet(&state, &long, &terms, Id::new());
        assert!(found.contains("budget"));
        assert!(found.starts_with('…') && found.ends_with('…'));
        assert!(found.chars().count() <= 202);
    }

    fn chat_state(scope: &HistoryScope, owner: Id, access: neha::record::BotAccess) -> State {
        let mut state = State::default();
        let bot: crate::state::BotView = serde_json::from_value(serde_json::json!({
            "id": scope.bot,
            "owner": owner,
            "name": "Scout",
            "access": access,
            "computer": Id::new(),
            "chat": scope.chat,
        }))
        .unwrap();
        let chat: crate::state::ChatView = serde_json::from_value(serde_json::json!({
            "id": scope.chat,
            "owner": scope.acting,
            "bot": scope.bot,
        }))
        .unwrap();
        state.bots.insert(scope.bot, bot);
        state.chats.insert(scope.chat, chat);
        state
    }

    #[test]
    fn a_group_membership_or_a_chat_boundary_fails_closed() {
        let empty = State::default();
        let mut group = scope();
        group.group = true;
        assert_eq!(
            access(&empty, &group, None).unwrap_err(),
            group_refusal(),
            "a Run whose User no longer reads the Group refuses its history"
        );
        let chat = scope();
        assert_eq!(
            access(&empty, &chat, None).unwrap_err(),
            chat_closed_refusal(),
            "a missing Chat or deleted Group fails closed"
        );
        assert!(!still_allowed(&empty, &chat));
        assert!(!still_allowed(&empty, &group));

        let open = chat_state(&chat, chat.acting, neha::record::BotAccess::OwnerOnly);
        assert!(still_allowed(&open, &chat));
        assert_eq!(
            access(&open, &chat, Some(Id::new())).unwrap_err(),
            chat_thread_refusal(),
            "a one-to-one Chat holds no Threads"
        );

        let owner = Id::new();
        let shared = chat_state(&chat, owner, neha::record::BotAccess::Everyone);
        assert!(still_allowed(&shared, &chat));
        let revoked = chat_state(&chat, owner, neha::record::BotAccess::OwnerOnly);
        assert_eq!(
            access(&revoked, &chat, None).unwrap_err(),
            chat_closed_refusal(),
            "revoking Bot sharing closes the non-owner Chat boundary"
        );
    }

    #[tokio::test]
    async fn a_lost_group_reads_no_recorded_result() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let state = std::sync::RwLock::new(State::default());
        let mut scope = scope();
        scope.group = true;
        let request = MemoryCall::ReadHistory(ReadHistoryCall::Result {
            call: "call-0".to_owned(),
            offset: 0,
            limit: 64,
        });
        let mcp = crate::runs::recorder::McpCatalog::build(Vec::new());

        let answer = answer(&store, &state, &scope, &mcp, &request)
            .await
            .unwrap();

        assert_eq!(answer, group_refusal());
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_deleted_group_fails_closed_even_when_messages_remain_in_the_store() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let run = Id::new();
        let message = Id::new();
        let events = vec![
            neha::record::EventDraft::new(
                neha::record::EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/harbor",
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Harbor"}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::GroupMemberAdded,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner,
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": message,
                    "chat": group,
                    "text": "retained harbor secret",
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunQueued,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": Id::new(),
                    "message": message,
                }),
            )
            .acting(owner),
            neha::record::EventDraft::new(
                neha::record::EventKind::GroupDeleted,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "deleted_by": owner,
                    "members": [owner],
                    "was_public": false,
                }),
            ),
        ];
        store
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "history:deleted-group",
                events,
            ))
            .await
            .unwrap();
        let (rebuilt, _seq) = store.rebuild_projections().await.unwrap();
        // `GroupDeleted` removes `state.groups[group]` while `proj_messages`
        // and `state.runs[run]` remain: `HistoryScope::for_run` + `answer`
        // must still fail closed rather than falling into the 1:1 Chat branch.
        let scope = HistoryScope::for_run(&rebuilt, run).unwrap();
        assert!(!scope.group);
        let state = std::sync::RwLock::new(rebuilt);
        let request = MemoryCall::SearchHistory(SearchHistoryCall {
            terms: vec!["harbor".to_owned()],
            thread: None,
            author: None,
            since: None,
            until: None,
            before_seq: None,
            limit: 10,
        });
        let mcp = crate::runs::recorder::McpCatalog::build(Vec::new());

        let reply = answer(&store, &state, &scope, &mcp, &request)
            .await
            .unwrap();
        assert_eq!(reply, chat_closed_refusal());
        assert!(!reply.contains("retained harbor secret"));
        store.close().await.unwrap();
    }

    #[test]
    fn a_window_budget_accounts_for_its_real_cursors() {
        // Five-digit cursors and real flags make the final document longer
        // than the old estimate; every size still lands at or below the cap.
        for text in [4_880usize, 4_896, 4_900, 4_910] {
            let messages: Vec<MessageView> = (0..8)
                .map(|index| {
                    let mut entry = message(10_000 + index, &"a".repeat(text));
                    entry.chat = Id::new();
                    entry
                })
                .collect();
            let answer = window_output(&State::default(), &scope(), messages);
            assert!(
                answer.len() <= MAX_WINDOW_BYTES,
                "the document fits its budget: {} at {text}",
                answer.len()
            );
            let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();
            assert_eq!(parsed["truncated"], true);
        }

        // One Message at the boundary is the case the earlier estimate missed:
        // its single-entry document is wider than the estimate by the backward
        // cursor, so a thirty-byte sweep around the edge must all fit.
        for text in 24_380..=24_420 {
            let messages = vec![message(10_000, &"a".repeat(text))];
            let answer = window_output(&State::default(), &scope(), messages);
            let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();
            assert!(
                answer.len() <= MAX_WINDOW_BYTES,
                "one Message at {text} fits: {}",
                answer.len()
            );
            assert!(
                !parsed["messages"].as_array().unwrap().is_empty(),
                "the opening of the single Message survives at {text}"
            );
            assert_eq!(parsed["truncated"], true);
        }
    }

    #[test]
    fn a_quote_heavy_full_result_still_fits_and_advances() {
        let text = "\"".repeat(24_576);
        let answer = result_answer("call-0", &text, 0, 24_576);
        let parsed: serde_json::Value = serde_json::from_str(&answer).unwrap();

        assert!(answer.len() <= MAX_ANSWER_BYTES, "{}", answer.len());
        assert_eq!(parsed["offset"], 0);
        assert_eq!(parsed["truncated"], true);
        let next = usize::try_from(parsed["next_offset"].as_u64().unwrap()).unwrap();
        assert!(next > 0, "the cursor advances");
        assert_eq!(next, parsed["text"].as_str().unwrap().len());
    }

    #[test]
    fn a_group_checks_the_user_and_the_bot_separately() {
        let group = Id::new();
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let view: crate::state::GroupView = serde_json::from_value(serde_json::json!({
            "id": group,
            "owner": owner,
            "name": "Recall",
            "members": [
                {"member": {"kind": "user", "id": owner}, "role": "manage"},
                {"member": {"kind": "user", "id": member}, "role": "post"},
                {"member": {"kind": "bot", "id": bot}, "role": "post"},
            ],
        }))
        .unwrap();
        let state = |view: &crate::state::GroupView| {
            let mut state = State::default();
            state.groups.insert(group, view.clone());
            state
        };
        let mut scope = scope();
        scope.group = true;
        scope.chat = group;
        scope.acting = member;
        scope.bot = bot;

        assert!(
            still_allowed(&state(&view), &scope),
            "a member and its Bot read"
        );
        // The Bot alone loses its role.
        let mut without_bot = view.clone();
        without_bot
            .members
            .retain(|entry| entry.member != neha::record::GroupMemberRef::Bot { id: bot });
        assert!(
            !still_allowed(&state(&without_bot), &scope),
            "a removed Bot reads nothing"
        );
        // The acting User alone loses theirs.
        let mut without_user = view.clone();
        without_user
            .members
            .retain(|entry| entry.member != neha::record::GroupMemberRef::User { id: member });
        assert!(
            !still_allowed(&state(&without_user), &scope),
            "a removed User reads nothing"
        );
    }

    #[test]
    fn a_message_text_carries_its_file_line() {
        let file = crate::state::FileView {
            id: Id::new(),
            chat: Id::new(),
            name: "notes.md".to_owned(),
            media_type: "text/markdown".to_owned(),
            sha256: String::new(),
            size: 12,
            author: Author::User(Id::new()),
            acting: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(2).unwrap(),
        };
        let message = message(1, "see the note");
        let text = message_model_text(&message, Some(&file));
        assert!(text.starts_with("see the note\n\n[File id="));
        assert!(text.contains("notes.md"));
    }
}
