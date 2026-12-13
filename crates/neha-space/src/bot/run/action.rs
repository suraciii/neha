//! The Bot's read-only history and Group tools.
//!
//! `search_history` finds earlier Messages and `read_history` reads them back
//! or replays one pruned tool result. `group_read` lists a Group's recent
//! Threads or reads one Thread, and `group_search` searches the whole Group.
//! All of them are Record operations: they reach no Computer, ask no approval,
//! and read only the Run's own Conversation. The history tools read at or
//! before the Run's start cursor, so a concurrent Message never changes what a
//! replay sees; the Group tools read the latest cursor, because a Bot pulls a
//! prerequisite's work log after it started.
//!
//! The answers are formatted here, but the events are recorded by the
//! Recorder: a resumed Run reads the answer it recorded instead of the record
//! again.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, PageCardReference, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_loop::LoopError;
use neha_loop::tools::{
    GroupReadCall, GroupSearchCall, HistoryAuthor, MemoryCall, ReadHistoryCall, SearchHistoryCall,
};
use serde::Serialize;

use crate::bot::run::recovery::{RecordedToolNames, recorded_call_result};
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

/// The longest preview one Thread list entry carries, in UTF-8 bytes.
const THREAD_PREVIEW_BYTES: usize = 200;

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
            // Board tools query the Run's Thread, never the whole Chat history.
            group: crate::state::StateAccess::is_threaded_container(state, view.chat),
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
        if let Err(refusal) = access(&state, scope, None, true) {
            return Ok(refusal);
        }
    }
    let answer = match request {
        MemoryCall::SearchHistory(call) => search(store, state, scope, call).await?,
        MemoryCall::ReadHistory(call) => read(store, state, scope, mcp, call).await?,
        MemoryCall::GroupRead(call) => group_read(store, state, scope, call).await?,
        MemoryCall::GroupSearch(call) => group_search(store, state, scope, call).await?,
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
    access(state, scope, None, true).is_ok()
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

/// Refuses a Group tool in a Chat, which has no Group history.
fn chat_group_refusal() -> String {
    "This tool reads a Group; this Run works in a Chat.".to_owned()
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
fn access(
    state: &State,
    scope: &HistoryScope,
    thread: Option<Id>,
    thread_exists: bool,
) -> Result<ThreadFilter, String> {
    if scope.group {
        // Both the acting User and the Bot must still read the Group: a Run
        // that outlives either membership must fail closed.
        if !crate::state::StateAccess::reads_container(state, scope.chat, scope.acting)
            || crate::state::StateAccess::bot_container_role(state, scope.chat, scope.bot).is_none()
        {
            return Err(group_refusal());
        }
        if let Some(thread) = thread
            && !thread_exists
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
    let thread_exists = match call.thread {
        Some(thread) if scope.group => store
            .reader()
            .thread(Some(scope.chat), thread)
            .await
            .map_err(|error| LoopError::Record(format!("history thread: {error}")))?
            .is_some(),
        _ => true,
    };
    let thread = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match access(&state, scope, call.thread, thread_exists) {
            Ok(thread) => thread,
            Err(refusal) => return Ok(refusal),
        }
    };
    if call.terms.is_empty() && scope.group && thread.is_none() && call.author.is_none() {
        return thread_list(
            store,
            state,
            scope,
            &ThreadListQuery {
                max_seq: scope.cutoff,
                since: call.since,
                until: call.until,
                before_seq: call.before_seq,
                limit: call.limit,
            },
            false,
        )
        .await;
    }
    search_matches(
        store,
        state,
        scope,
        &SearchQuery {
            words: &call.terms,
            thread,
            author: call.author,
            since: call.since,
            until: call.until,
            before_seq: call.before_seq,
            max_seq: scope.cutoff,
            limit: call.limit,
        },
    )
    .await
}

/// The words and bounds one history search runs with.
struct SearchQuery<'a> {
    /// The words as the Model wrote them.
    words: &'a [String],
    thread: Option<Id>,
    author: Option<HistoryAuthor>,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    before_seq: Option<Seq>,
    /// The newest cursor a match may carry.
    max_seq: Seq,
    limit: usize,
}

/// Searches one Conversation for Messages that hold every word.
async fn search_matches(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    query: &SearchQuery<'_>,
) -> Result<String, LoopError> {
    let terms: Vec<String> = query
        .words
        .iter()
        .map(|term| crate::search::fold_search_text(term))
        .collect();
    let limit = query.limit.saturating_add(1);
    let mut matches = store
        .reader()
        .search_conversation_history(HistorySearchRequest {
            chat: scope.chat,
            terms: terms.clone(),
            thread: query.thread,
            author: query.author.map(store_author),
            since: query.since,
            until: query.until,
            before_seq: query.before_seq,
            max_seq: query.max_seq,
            limit,
        })
        .await
        .map_err(|error| LoopError::Record(format!("history search: {error}")))?;
    matches.sort_by_key(|message| std::cmp::Reverse(message.seq));
    let mut has_more = matches.len() > query.limit;
    matches.truncate(query.limit);
    let file_ids: Vec<Id> = matches.iter().filter_map(|message| message.file).collect();
    let files = store
        .reader()
        .files_in_scope(scope.chat, file_ids)
        .await
        .map_err(|error| LoopError::Record(format!("history files: {error}")))?;
    let state = state
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
    let mut entries: Vec<SearchMatch> = matches
        .iter()
        .map(|message| {
            let (kind, name) = author_fields(&state, message.author);
            SearchMatch {
                seq: message.seq.as_i64(),
                message: message.id,
                thread: message.thread_id,
                at: message.at,
                author_kind: kind,
                author_name: name,
                snippet: snippet(&files, message, &terms),
                file: message
                    .file
                    .and_then(|file| files.get(&file))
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

/// The filters and bound one Group Thread list reads.
struct ThreadListQuery {
    /// The newest cursor a Thread may carry.
    max_seq: Seq,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    before_seq: Option<Seq>,
    limit: usize,
}

/// Lists a Group's Threads, most recently active first.
async fn thread_list(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    query: &ThreadListQuery,
    enriched: bool,
) -> Result<String, LoopError> {
    // The Thread rows hold the latest activity; the activity read answers
    // what each Thread held at or before the bound, so a reply that landed
    // after a Run's start does not erase a Thread from its snapshot.
    let activity = store
        .reader()
        .group_thread_activity(ThreadActivityRequest {
            group: scope.chat,
            max_seq: query.max_seq,
        })
        .await
        .map_err(|error| LoopError::Record(format!("history Threads: {error}")))?;
    let threads = store
        .reader()
        .threads_for_group(scope.chat)
        .await
        .map_err(|error| LoopError::Record(format!("history Threads: {error}")))?;
    // Only a Group read names the author, the creation time, and the Task.
    // The empty-query `search_history` list keeps the row it always answered:
    // it reads the stored Thread row alone, so a Task created after the Run's
    // snapshot never appears in it.
    let state = if enriched {
        Some(
            state
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?,
        )
    } else {
        None
    };
    let views: HashMap<Id, &crate::store::read::ThreadSnapshot> = threads
        .iter()
        .map(|thread| (thread.thread.id, thread))
        .collect();
    // A Board Task's Thread is its work log: the pointer names the Task and
    // its state so the Model knows what the Thread answered.
    let tasks: HashMap<Id, (Id, TaskState)> = state.as_ref().map_or_else(HashMap::new, |state| {
        state
            .tasks
            .values()
            .filter(|task| task.group == scope.chat)
            .map(|task| (task.thread, (task.task, task.state)))
            .collect()
    });
    let mut entries: Vec<ThreadEntry> = activity
        .into_iter()
        .filter(|thread| query.since.is_none_or(|since| thread.last_at >= since))
        .filter(|thread| query.until.is_none_or(|until| thread.last_at <= until))
        .filter(|thread| {
            query
                .before_seq
                .is_none_or(|before| thread.last_seq < before)
        })
        .filter_map(|thread| {
            let view = views.get(&thread.thread)?;
            let (author_kind, author_name, created) = match &state {
                Some(state) => {
                    let (kind, name) = author_fields(state, view.thread.author);
                    (Some(kind), Some(name), Some(view.thread.created))
                }
                None => (None, None, None),
            };
            let (task, task_state) = tasks
                .get(&thread.thread)
                .copied()
                .map_or((None, None), |(task, state)| (Some(task), Some(state)));
            Some(ThreadEntry {
                thread: thread.thread,
                preview: if enriched {
                    truncated(&view.thread.preview, THREAD_PREVIEW_BYTES)
                } else {
                    view.thread.preview.clone()
                },
                reply_count: thread.reply_count,
                last_activity: thread.last_at,
                last_activity_seq: thread.last_seq.as_i64(),
                author_kind,
                author_name,
                created,
                task,
                task_state,
            })
        })
        .collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_activity_seq));
    let mut has_more = entries.len() > query.limit;
    entries.truncate(query.limit);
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

/// Lists a Group's most recently active Threads, or reads one Thread.
async fn group_read(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &GroupReadCall,
) -> Result<String, LoopError> {
    if !scope.group {
        return Ok(chat_group_refusal());
    }
    let live = live_seq(store).await?;
    match call.thread {
        Some(thread) => group_thread(store, state, scope, thread, call, live).await,
        None => {
            thread_list(
                store,
                state,
                scope,
                &ThreadListQuery {
                    max_seq: live,
                    since: None,
                    until: None,
                    before_seq: call.before,
                    limit: call.limit,
                },
                true,
            )
            .await
        }
    }
}

/// Reads one Group Thread's Messages, oldest first.
async fn group_thread(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    thread: Id,
    call: &GroupReadCall,
    live: Seq,
) -> Result<String, LoopError> {
    let thread_exists = store
        .reader()
        .thread(Some(scope.chat), thread)
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread read: {error}")))?
        .is_some();
    {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        // The Thread must still belong to the live Group, not just the one the
        // Run started in.
        if let Err(refusal) = access(&state, scope, Some(thread), thread_exists) {
            return Ok(refusal);
        }
    }
    let messages = store
        .reader()
        .read_conversation_window(HistoryWindowRequest {
            chat: scope.chat,
            thread: Some(thread),
            around_seq: None,
            after_seq: None,
            before_seq: call.before,
            max_seq: live,
            limit: call.limit,
        })
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread read: {error}")))?;
    let file_ids: Vec<Id> = messages.iter().filter_map(|message| message.file).collect();
    let files = store
        .reader()
        .files_in_scope(scope.chat, file_ids)
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread files: {error}")))?;
    let state = state
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

    Ok(group_window_output(&state, &files, scope, messages))
}

/// Searches the whole Group's history at its latest cursor.
async fn group_search(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &GroupSearchCall,
) -> Result<String, LoopError> {
    if !scope.group {
        return Ok(chat_group_refusal());
    }
    let live = live_seq(store).await?;
    let answer = search_matches(
        store,
        state,
        scope,
        &SearchQuery {
            words: &call.terms,
            thread: None,
            author: None,
            since: None,
            until: None,
            before_seq: None,
            max_seq: live,
            limit: call.limit,
        },
    )
    .await?;
    // The Group's Canvas is part of the history a Bot may search: a hit is
    // reported beside the Message matches, with the revision it read so the
    // Bot can open or edit it without a second read.
    let Some(canvas) = canvas_hit(state, scope, &call.terms) else {
        return Ok(answer);
    };
    fit_canvas_hit(answer, canvas)
}

/// Adds one Canvas hit to a Group search answer within its byte budget.
///
/// The Message matches give way from the oldest end when the Canvas would
/// push the whole document over one answer's budget, so the Canvas is never
/// the reason a near-full search answers an error instead.
fn fit_canvas_hit(answer: String, canvas: CanvasHit) -> Result<String, LoopError> {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&answer) else {
        // A refusal is not a document to enrich.
        return Ok(answer);
    };
    let Some(object) = value.as_object_mut() else {
        return Ok(answer);
    };
    object.insert(
        "canvas".to_owned(),
        serde_json::to_value(&canvas).map_err(|error| LoopError::Record(error.to_string()))?,
    );
    loop {
        let text =
            serde_json::to_string(&value).map_err(|error| LoopError::Record(error.to_string()))?;
        if text.len() <= MAX_ANSWER_BYTES {
            return Ok(text);
        }
        let Some(matches) = value
            .get_mut("matches")
            .and_then(serde_json::Value::as_array_mut)
        else {
            return Ok(text);
        };
        if matches.is_empty() {
            return Ok(text);
        }
        matches.pop();
        let next = matches.last().and_then(|entry| entry.get("seq")).cloned();
        if let Some(object) = value.as_object_mut() {
            object.insert("has_more".to_owned(), serde_json::Value::Bool(true));
            object.insert(
                "next_before_seq".to_owned(),
                next.unwrap_or(serde_json::Value::Null),
            );
        }
    }
}

/// One Canvas match beside a Group or Board search's Message matches.
#[derive(Serialize)]
struct CanvasHit {
    #[serde(skip_serializing_if = "Option::is_none")]
    doc: Option<String>,
    revision: u64,
    updated_at: Timestamp,
    updated_by: Author,
    snippet: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    other_docs: Vec<String>,
}

/// Returns the Canvas hit for a Group or standalone Board search, when every
/// word appears in a Canvas document.
fn canvas_hit(
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    words: &[String],
) -> Option<CanvasHit> {
    let state = state.read().ok()?;
    if access(&state, scope, None, true).is_err() {
        return None;
    }
    let terms: Vec<String> = words
        .iter()
        .map(|word| crate::search::fold_search_text(word))
        .collect();
    if let Some(canvas) = state
        .groups
        .get(&scope.chat)
        .and_then(|group| group.canvas.as_ref())
    {
        let folded = crate::search::fold_search_text(&canvas.content);
        if !terms.iter().all(|term| folded.contains(term)) {
            return None;
        }
        return Some(CanvasHit {
            doc: None,
            revision: canvas.revision,
            updated_at: canvas.updated_at,
            updated_by: canvas.updated_by,
            snippet: canvas_snippet(&canvas.content, &terms),
            other_docs: Vec::new(),
        });
    }
    let board_canvas = state.board_canvas(scope.chat)?;
    let mut matches = board_canvas.docs.iter().filter(|doc| {
        let folded_content = crate::search::fold_search_text(&doc.content);
        let folded_name = crate::search::fold_search_text(&doc.doc);
        terms
            .iter()
            .all(|term| folded_content.contains(term) || folded_name.contains(term))
    });
    let first = matches.next()?;
    let other_docs = matches.map(|doc| doc.doc.clone()).collect();
    Some(CanvasHit {
        doc: Some(first.doc.clone()),
        revision: first.revision,
        updated_at: first.updated_at,
        updated_by: first.updated_by,
        snippet: canvas_snippet(&first.content, &terms),
        other_docs,
    })
}

/// Returns one window of the Canvas around the first matched word.
fn canvas_snippet(content: &str, terms: &[String]) -> String {
    let (folded, offsets) = crate::search::fold_search_text_with_offsets(content);
    let Some((at, len)) = terms
        .iter()
        .filter_map(|term| folded.find(term).map(|at| (at, term.len())))
        .min_by_key(|(at, _)| *at)
    else {
        return preview(content, SNIPPET_CHARS);
    };
    let end_folded = at + len;
    let first = offsets
        .iter()
        .enumerate()
        .rev()
        .find(|(_, byte)| **byte <= at)
        .map_or(0, |(index, _)| index);
    let last = offsets
        .iter()
        .enumerate()
        .rev()
        .find(|(_, byte)| **byte < end_folded)
        .map_or(first, |(index, _)| index);
    let characters: Vec<(usize, char)> = content.char_indices().collect();
    let start = first.saturating_sub(SNIPPET_LEAD_CHARS);
    let window = SNIPPET_CHARS.max(last + 1 - first + SNIPPET_LEAD_CHARS);
    let end = (start + window).min(characters.len());
    let start_byte = characters.get(start).map_or(0, |(byte, _)| *byte);
    let end_byte = characters.get(end).map_or(content.len(), |(byte, _)| *byte);
    let mut snippet = content[start_byte..end_byte]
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

/// Reads the record's latest cursor, which a Group tool reads as it stands.
async fn live_seq(store: &Store) -> Result<Seq, LoopError> {
    store
        .last_seq()
        .await
        .map_err(|error| LoopError::Record(format!("Group history cursor: {error}")))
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
            let thread_exists = match thread {
                Some(thread) if scope.group => store
                    .reader()
                    .thread(Some(scope.chat), *thread)
                    .await
                    .map_err(|error| LoopError::Record(format!("history thread: {error}")))?
                    .is_some(),
                _ => true,
            };
            let thread = {
                let state = state
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                match access(&state, scope, *thread, thread_exists) {
                    Ok(thread) => thread,
                    Err(refusal) => return Ok(refusal),
                }
            };
            // An `around_seq` read stays in the Thread that holds the
            // anchor, so concurrent Group Threads never interleave. When the
            // cursor names a Group Memory entry of this Bot instead of a
            // Message, resolve its originating Message or Run Thread so
            // concurrent Group Threads still stay apart; an anchor the
            // snapshot does not hold answers an empty window.
            let (thread, empty) = match *around_seq {
                None => (thread, false),
                Some(seq) if seq > scope.cutoff => (thread, true),
                Some(seq) if scope.group && thread.is_none() => {
                    match anchor_thread(store, state, scope, seq, scope.cutoff).await? {
                        Some(thread) => (Some(thread), false),
                        None => (None, true),
                    }
                }
                Some(_) => (thread, false),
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
            let file_ids: Vec<Id> = messages.iter().filter_map(|message| message.file).collect();
            let files = store
                .reader()
                .files_in_scope(scope.chat, file_ids)
                .await
                .map_err(|error| LoopError::Record(format!("history files: {error}")))?;
            let state = state
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

            Ok(window_output(&state, &files, scope, messages))
        }
        ReadHistoryCall::Result {
            call,
            offset,
            limit,
        } => recorded_result_output(state, scope, mcp, call, *offset, *limit),
    }
}

/// The Thread that holds the anchor Message, or the originating Thread of a
/// Group Memory entry at `seq` so `read_history(around_seq=<memory.seq>)`
/// stays inside that entry's Thread without widening arbitrary cursors.
async fn anchor_thread(
    store: &Store,
    state: crate::state::StateRef<'_>,
    scope: &HistoryScope,
    seq: Seq,
    max_seq: Seq,
) -> Result<Option<Id>, LoopError> {
    let messages = store
        .reader()
        .read_conversation_window(HistoryWindowRequest {
            chat: scope.chat,
            thread: None,
            around_seq: Some(seq),
            after_seq: None,
            before_seq: None,
            max_seq,
            limit: 1,
        })
        .await
        .map_err(|error| LoopError::Record(format!("history anchor: {error}")))?;
    if let Some(exact) = messages.iter().find(|message| message.seq == seq) {
        return Ok(exact.thread_id);
    }
    let memory_source = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        state
            .active_memories_of(scope.bot)
            .into_iter()
            .find(|entry| {
                entry.scope == neha::memory::MemoryScope::Group
                    && entry.scope_id == Some(scope.chat)
                    && entry.seq == seq
            })
            .map(|entry| {
                let hot_thread = if entry.source_kind == neha::memory::MemorySourceKind::Run {
                    state
                        .runs
                        .get(&entry.source)
                        .and_then(|run| state.run_thread_id(run))
                } else {
                    None
                };
                (entry.source_kind, entry.source, hot_thread)
            })
    };
    let Some((source_kind, source, hot_thread)) = memory_source else {
        return Ok(None);
    };
    match source_kind {
        neha::memory::MemorySourceKind::Message => {
            let found = store
                .reader()
                .steer_messages(scope.chat, vec![source])
                .await
                .map_err(|error| LoopError::Record(format!("history memory anchor: {error}")))?;
            if let Some(message) = found
                .messages
                .get(&source)
                .filter(|message| message.seq <= max_seq)
            {
                return Ok(message.thread_id);
            }
        }
        neha::memory::MemorySourceKind::Run => {
            if let Some(thread) = hot_thread {
                return Ok(Some(thread));
            }
            if let Some(run) = store
                .reader()
                .run_identity(source)
                .await
                .map_err(|error| LoopError::Record(format!("history memory run anchor: {error}")))?
                .filter(|run| run.chat == scope.chat && run.seq <= max_seq)
                && let Some(thread) = run.thread
            {
                return Ok(Some(thread));
            }
        }
        neha::memory::MemorySourceKind::Command => {}
    }
    Ok(messages
        .into_iter()
        .next()
        .and_then(|message| message.thread_id))
}

/// Formats one window of Messages, bounded as one valid JSON document.
fn window_output(
    state: &State,
    files: &std::collections::HashMap<Id, crate::state::FileView>,
    scope: &HistoryScope,
    messages: Vec<MessageView>,
) -> String {
    let mut entries: Vec<HistoryMessageEntry> = Vec::with_capacity(messages.len());
    let mut truncated = false;
    let mut next_after_seq = None;
    for message in &messages {
        let entry = history_message(state, files, message);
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

/// Formats one Group Thread page, keeping the newest Messages that fit.
///
/// `group_read` pages backwards with `before`, so the page that survives the
/// byte budget must be the newest one: the store answers the newest Messages
/// oldest first, and this keeps their tail. The kept entries still read oldest
/// first, and `next_before_seq` names the oldest kept Message so the next page
/// continues exactly where this one stopped.
fn group_window_output(
    state: &State,
    files: &std::collections::HashMap<Id, crate::state::FileView>,
    scope: &HistoryScope,
    messages: Vec<MessageView>,
) -> String {
    let mut entries: Vec<HistoryMessageEntry> = Vec::new();
    let mut truncated = false;
    for message in messages.iter().rev() {
        let entry = group_history_message(state, files, message);
        // Newest first in the candidate only while it is checked; the answer
        // keeps the ascending order every window uses.
        let mut candidate = Vec::with_capacity(entries.len() + 1);
        candidate.push(entry);
        candidate.extend(entries.iter().cloned());
        if !window_fits(scope, &candidate, None) {
            truncated = true;
            break;
        }
        entries = candidate;
    }
    if entries.is_empty()
        && let Some(newest) = messages.last()
    {
        // The newest Message is larger than a whole page: answer its opening
        // so the call still says something, and keep the document valid JSON.
        let entry = group_history_message(state, files, newest);
        if let Some(partial) = fit_partial_entry(scope, &entry) {
            entries.push(partial);
        }
        truncated = true;
    }
    // The final fields can be a byte or two wider than the estimate argued
    // with; drop the oldest Messages until the real document fits.
    loop {
        let answer = serialize(&WindowOutput {
            scope: scope_name(scope.group),
            messages: entries.iter().collect(),
            truncated,
            next_after_seq: None,
            next_before_seq: entries.first().map(|entry| entry.seq),
        })
        .unwrap_or_else(|error| error.to_string());
        if answer.len() <= MAX_WINDOW_BYTES || entries.is_empty() {
            return answer;
        }
        entries.remove(0);
        truncated = true;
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
fn author_fields(state: &State, author: Author) -> (&'static str, String) {
    match author {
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

/// Returns one preview cut to a byte budget on a character boundary.
fn truncated(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }

    text[..end].to_owned()
}

/// Returns one Message's text around the first matched word.
fn snippet(
    files: &std::collections::HashMap<Id, crate::state::FileView>,
    message: &MessageView,
    terms: &[String],
) -> String {
    let file = message.file.and_then(|file| files.get(&file));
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
    files: &std::collections::HashMap<Id, crate::state::FileView>,
    message: &MessageView,
) -> HistoryMessageEntry {
    let (kind, name) = author_fields(state, message.author);
    let file = message.file.and_then(|file| files.get(&file));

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

/// Renders one Message as a Group Thread read shows it.
///
/// A Page save posts an empty-text Message whose Card names the Page version.
/// The Group read keeps that reference as a line, like the File line, so a
/// prerequisite's deliverable stays visible in its Thread.
fn group_history_message(
    state: &State,
    files: &std::collections::HashMap<Id, crate::state::FileView>,
    message: &MessageView,
) -> HistoryMessageEntry {
    let mut entry = history_message(state, files, message);
    if let Some(page) = page_reference(message) {
        if !entry.text.trim().is_empty() {
            entry.text.push_str("\n\n");
        }
        entry
            .text
            .push_str(&format!("[Page id={} version={}]", page.page, page.version));
    }

    entry
}

/// Reads one Message's Page Card reference, when the Card names a Page.
fn page_reference(message: &MessageView) -> Option<PageCardReference> {
    let card = message.card.as_ref()?;
    if card.kind != neha::record::PAGE_CARD_KIND {
        return None;
    }
    serde_json::from_value(card.input.clone()?).ok()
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
    /// The Root Message's writer, in a Group read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    author_kind: Option<&'static str>,
    /// That writer's display name, in a Group read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    author_name: Option<String>,
    /// When the Root Message was recorded, in a Group read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<Timestamp>,
    /// The Board Task whose work log this Thread is, when one names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<Id>,
    /// That Task's live state.
    #[serde(skip_serializing_if = "Option::is_none")]
    task_state: Option<TaskState>,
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
            automation: None,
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
        let files = std::collections::HashMap::new();
        let answer = window_output(&state, &files, &scope(), messages);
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
        let files = std::collections::HashMap::new();
        let answer = window_output(&State::default(), &files, &scope(), messages);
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
        let files = std::collections::HashMap::new();
        let answer = window_output(&State::default(), &files, &scope(), messages);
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
        let answer = window_output(&State::default(), &files, &scope(), with_tail);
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
        let files = std::collections::HashMap::new();
        let answer = window_output(&State::default(), &files, &scope(), messages);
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
        let files = std::collections::HashMap::new();
        let entry = message(1, "the quarterly Budget review is on Friday");
        let terms = ["budget".to_owned(), "friday".to_owned()];

        assert_eq!(
            snippet(&files, &entry, &terms),
            "the quarterly Budget review is on Friday"
        );
        let long = message(
            1,
            &format!("{} budget {}", "é".repeat(200), "é".repeat(200)),
        );
        let found = snippet(&files, &long, &terms);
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
            access(&empty, &group, None, true).unwrap_err(),
            group_refusal(),
            "a Run whose User no longer reads the Group refuses its history"
        );
        let chat = scope();
        assert_eq!(
            access(&empty, &chat, None, true).unwrap_err(),
            chat_closed_refusal(),
            "a missing Chat or deleted Group fails closed"
        );
        assert!(!still_allowed(&empty, &chat));
        assert!(!still_allowed(&empty, &group));

        let open = chat_state(&chat, chat.acting, neha::record::BotAccess::OwnerOnly);
        assert!(still_allowed(&open, &chat));
        assert_eq!(
            access(&open, &chat, Some(Id::new()), false).unwrap_err(),
            chat_thread_refusal(),
            "a one-to-one Chat holds no Threads"
        );

        let owner = Id::new();
        let shared = chat_state(&chat, owner, neha::record::BotAccess::Everyone);
        assert!(still_allowed(&shared, &chat));
        let revoked = chat_state(&chat, owner, neha::record::BotAccess::OwnerOnly);
        assert_eq!(
            access(&revoked, &chat, None, true).unwrap_err(),
            chat_closed_refusal(),
            "revoking Bot sharing closes the non-owner Chat boundary"
        );
    }

    #[tokio::test]
    async fn a_lost_group_reads_no_recorded_result() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let state = crate::state::SharedState::from_state(State::default());
        let mut scope = scope();
        scope.group = true;
        let request = MemoryCall::ReadHistory(ReadHistoryCall::Result {
            call: "call-0".to_owned(),
            offset: 0,
            limit: 64,
        });
        let mcp = crate::bot::run::journal::McpCatalog::build(Vec::new());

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
        let state = crate::state::SharedState::from_state(rebuilt);
        let request = MemoryCall::SearchHistory(SearchHistoryCall {
            terms: vec!["harbor".to_owned()],
            thread: None,
            author: None,
            since: None,
            until: None,
            before_seq: None,
            limit: 10,
        });
        let mcp = crate::bot::run::journal::McpCatalog::build(Vec::new());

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
        let files = std::collections::HashMap::new();
        for text in [4_880usize, 4_896, 4_900, 4_910] {
            let messages: Vec<MessageView> = (0..8)
                .map(|index| {
                    let mut entry = message(10_000 + index, &"a".repeat(text));
                    entry.chat = Id::new();
                    entry
                })
                .collect();
            let answer = window_output(&State::default(), &files, &scope(), messages);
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
            let answer = window_output(&State::default(), &files, &scope(), messages);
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

    #[test]
    fn a_group_thread_read_names_a_page_card_where_a_history_read_does_not() {
        let page = Id::new();
        let mut message = message(1, "");
        message.card = Some(
            serde_json::from_value(serde_json::json!({
                "kind": neha::record::PAGE_CARD_KIND,
                "input": {"page": page, "version": 3},
            }))
            .unwrap(),
        );
        let mut scope = scope();
        scope.group = true;
        let state = State::default();
        let files = std::collections::HashMap::new();

        let group: serde_json::Value = serde_json::from_str(&group_window_output(
            &state,
            &files,
            &scope,
            vec![message.clone()],
        ))
        .unwrap();
        assert_eq!(
            group["messages"][0]["text"],
            serde_json::json!(format!("[Page id={page} version=3]"))
        );

        // read_history keeps the Message's own text: the Page reference is a
        // Group read feature, so its existing answers do not change.
        let history: serde_json::Value =
            serde_json::from_str(&window_output(&state, &files, &scope, vec![message])).unwrap();
        assert_eq!(history["messages"][0]["text"], "");
    }

    #[test]
    fn a_group_thread_page_keeps_the_newest_messages_and_pages_the_rest() {
        let messages: Vec<MessageView> = (0..8)
            .map(|index| message(index + 1, &"a".repeat(4_000)))
            .collect();
        assert!(
            messages
                .iter()
                .map(|message| message.text.len())
                .sum::<usize>()
                > MAX_WINDOW_BYTES,
            "the whole Thread needs more than one page"
        );
        let mut scope = scope();
        scope.group = true;
        let state = State::default();
        let files = std::collections::HashMap::new();
        let seqs = |page: &serde_json::Value| -> Vec<i64> {
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["seq"].as_i64().unwrap())
                .collect()
        };
        let ids = |page: &serde_json::Value| -> Vec<String> {
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["message"].as_str().unwrap().to_owned())
                .collect()
        };

        let first: serde_json::Value = serde_json::from_str(&group_window_output(
            &state,
            &files,
            &scope,
            messages.clone(),
        ))
        .unwrap();
        assert_eq!(first["truncated"], true);
        assert_eq!(first["next_after_seq"], serde_json::Value::Null);
        let first_seqs = seqs(&first);
        assert!(first_seqs.len() < messages.len(), "the page is bounded");
        assert!(
            first_seqs.windows(2).all(|pair| pair[0] < pair[1]),
            "the page reads oldest first: {first_seqs:?}"
        );
        assert_eq!(
            first_seqs.last().copied(),
            Some(8),
            "the newest Message survives the page"
        );

        // The next page is what the store would answer for `before` equal to
        // the cursor the first page named.
        let next_before = first["next_before_seq"].as_i64().unwrap();
        assert!(next_before > 1, "older Messages are left to read");
        let older: Vec<MessageView> = messages
            .iter()
            .filter(|message| message.seq.as_i64() < next_before)
            .cloned()
            .collect();
        let second: serde_json::Value =
            serde_json::from_str(&group_window_output(&state, &files, &scope, older)).unwrap();
        let second_seqs = seqs(&second);
        assert!(
            second_seqs.windows(2).all(|pair| pair[0] < pair[1]),
            "the next page reads oldest first too: {second_seqs:?}"
        );
        assert_eq!(second_seqs.first().copied(), Some(1));

        // Together the pages hold every Message once: following the cursor
        // never skips a newer reply that a page dropped.
        let mut pages = ids(&first);
        pages.extend(ids(&second));
        assert_eq!(pages.len(), messages.len(), "no Message repeats");
        pages.sort();
        pages.dedup();
        assert_eq!(pages.len(), messages.len(), "no Message is skipped");
        let mut expected: Vec<String> = messages
            .iter()
            .map(|message| message.id.to_string())
            .collect();
        expected.sort();
        assert_eq!(pages, expected);
    }
}

#[cfg(test)]
mod group_tests {
    use std::sync::Arc;

    use neha::record::{EventDraft, EventKind};
    use serde_json::{Value, json};

    use super::*;
    use crate::store::ProjectedStore;

    /// A Group with two Threads, a File, and one completed Board Task.
    struct GroupSpace {
        _directory: tempfile::TempDir,
        projected: Arc<ProjectedStore>,
        state: crate::state::SharedState,
        group: Id,
        owner: Id,
        member: Id,
        bot: Id,
        root: Id,
        other_root: Id,
        task: Id,
        /// The cursor after the Messages and before the Task.
        cutoff: Seq,
    }

    fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
        EventDraft::new(kind, author, data)
    }

    async fn group_space() -> GroupSpace {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = crate::store::Store::open(&home).await.unwrap();
        let projected = ProjectedStore::open(Arc::new(store)).await.unwrap();
        let owner = Id::new();
        let member = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let root = Id::new();
        let other_root = Id::new();
        let file = Id::new();
        let task = Id::new();
        let drafts = vec![
            draft(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Eve", "is_admin": false}),
            ),
            draft(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Mallory", "is_admin": false}),
            ),
            draft(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            draft(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            draft(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Project"}),
            ),
            draft(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                json!({
                    "group": group,
                    "member": {"kind": "user", "id": member},
                    "added_by": owner,
                }),
            ),
            draft(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner,
                }),
            ),
            draft(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root, "chat": group, "text": "Task work log root"}),
            ),
            draft(
                EventKind::FileAdded,
                Author::User(member),
                json!({
                    "file": file,
                    "chat": group,
                    "name": "notes.md",
                    "media_type": "text/markdown",
                    "size": 12,
                    "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                }),
            ),
            draft(
                EventKind::MessageAdded,
                Author::User(member),
                json!({
                    "message": Id::new(),
                    "chat": group,
                    "text": "Here is the result",
                    "reply_to": root,
                    "file": file,
                }),
            ),
            draft(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": other_root,
                    "chat": group,
                    "text": "é".repeat(150),
                }),
            ),
            draft(
                EventKind::MessageAdded,
                Author::User(member),
                json!({
                    "message": Id::new(),
                    "chat": group,
                    "text": "The release notes are ready",
                    "reply_to": other_root,
                }),
            ),
        ];
        projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "seed".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        // The Run's snapshot ends after the Messages but before the Task, so
        // the regression test can prove the empty-query list never borrows a
        // Task its cursor did not hold.
        let cutoff = projected.record().last_seq().await.unwrap();
        let drafts = vec![
            draft(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "ready",
                }),
            ),
            draft(
                EventKind::TaskStateChanged,
                Author::User(owner),
                json!({
                    "task": task,
                    "state": "claimed",
                    "run": Id::new(),
                    "bot": bot,
                    "by": owner,
                }),
            ),
            draft(
                EventKind::TaskStateChanged,
                Author::User(owner),
                json!({"task": task, "state": "completed", "by": owner}),
            ),
        ];
        projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "seed".to_owned(),
                drafts,
            ))
            .await
            .unwrap();

        GroupSpace {
            _directory: directory,
            state: projected.shared_state(),
            projected,
            group,
            owner,
            member,
            bot,
            root,
            other_root,
            task,
            cutoff,
        }
    }

    fn scope(space: &GroupSpace, group: bool) -> HistoryScope {
        HistoryScope {
            run: Id::new(),
            chat: space.group,
            bot: space.bot,
            acting: space.member,
            group,
            cutoff: space.cutoff,
        }
    }

    async fn ask(space: &GroupSpace, request: MemoryCall) -> Value {
        ask_at(space, scope(space, true), request).await
    }

    async fn ask_at(space: &GroupSpace, scope: HistoryScope, request: MemoryCall) -> Value {
        let mcp = crate::bot::run::journal::McpCatalog::build(Vec::new());
        let answer = answer(
            &space.projected.record(),
            &space.state,
            &scope,
            &mcp,
            &request,
        )
        .await
        .unwrap();

        serde_json::from_str(&answer).unwrap_or_else(|_| json!({ "text": answer }))
    }

    /// Records a saved Page and the empty-text Message that shows its Card.
    async fn add_page_card(space: &GroupSpace) -> Id {
        let page = Id::new();
        space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "page".to_owned(),
                vec![
                    draft(
                        EventKind::PageCreated,
                        Author::Bot(space.bot),
                        json!({
                            "page": page,
                            "owner": space.owner,
                            "bot": space.bot,
                            "source_chat": space.group,
                            "title": "Plan",
                        }),
                    )
                    .acting(space.owner),
                    draft(
                        EventKind::PageSaved,
                        Author::Bot(space.bot),
                        json!({
                            "page": page,
                            "version": 1,
                            "sha256": "a".repeat(64),
                            "size": 12,
                            "media_type": "text/html",
                        }),
                    )
                    .acting(space.owner),
                    draft(
                        EventKind::MessageAdded,
                        Author::Bot(space.bot),
                        json!({
                            "message": Id::new(),
                            "chat": space.group,
                            "text": "",
                            "reply_to": space.root,
                            "card": {"kind": "page", "input": {"page": page, "version": 1}},
                        }),
                    )
                    .acting(space.owner),
                ],
            ))
            .await
            .unwrap();

        page
    }

    #[tokio::test]
    async fn a_group_thread_read_names_a_page_deliverable() {
        let space = group_space().await;
        let page = add_page_card(&space).await;
        let read = ask(
            &space,
            MemoryCall::GroupRead(GroupReadCall {
                thread: Some(space.root),
                limit: 50,
                before: None,
            }),
        )
        .await;

        let messages = read["messages"].as_array().unwrap();
        let card = messages
            .iter()
            .find(|message| message["text"].as_str().unwrap().contains("[Page id="))
            .expect("the Page Card Message is in the Thread read");
        assert_eq!(card["text"], json!(format!("[Page id={page} version=1]")));
    }

    #[tokio::test]
    async fn a_group_read_lists_threads_with_their_task_and_bounded_preview() {
        let space = group_space().await;
        let listed = ask(
            &space,
            MemoryCall::GroupRead(GroupReadCall {
                thread: None,
                limit: 20,
                before: None,
            }),
        )
        .await;

        assert_eq!(listed["scope"], "group");
        assert_eq!(listed["has_more"], false);
        let threads = listed["threads"].as_array().unwrap();
        assert_eq!(threads.len(), 2);
        let task_thread = threads
            .iter()
            .find(|thread| thread["thread"] == json!(space.root))
            .expect("the Task's Thread is listed");
        assert_eq!(task_thread["task"], json!(space.task));
        assert_eq!(task_thread["task_state"], "completed");
        assert_eq!(task_thread["author_kind"], "user");
        assert_eq!(task_thread["author_name"], "Eve");
        assert_eq!(task_thread["reply_count"], 1);
        let other = threads
            .iter()
            .find(|thread| thread["thread"] == json!(space.other_root))
            .expect("the other Thread is listed");
        assert!(other.get("task").is_none());
        assert!(other.get("task_state").is_none());

        // A long root preview stops at 200 bytes on a character boundary.
        let preview = other["preview"].as_str().unwrap();
        assert!(preview.len() <= 200, "{} bytes", preview.len());
        assert!(preview.ends_with('é'));
    }

    #[tokio::test]
    async fn a_group_read_returns_one_thread_oldest_first_with_its_file_line() {
        let space = group_space().await;
        let read = ask(
            &space,
            MemoryCall::GroupRead(GroupReadCall {
                thread: Some(space.root),
                limit: 50,
                before: None,
            }),
        )
        .await;

        assert_eq!(read["scope"], "group");
        let messages = read["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["message"], json!(space.root));
        assert_eq!(messages[0]["thread"], json!(space.root));
        assert!(messages[0]["seq"].as_i64().unwrap() < messages[1]["seq"].as_i64().unwrap());
        assert!(
            messages[1]["text"].as_str().unwrap().contains("[File id="),
            "the File line stays: {}",
            messages[1]["text"]
        );
        assert!(
            messages[1]["author_name"]
                .as_str()
                .unwrap()
                .contains("Mallory")
        );
    }

    #[tokio::test]
    async fn a_group_search_finds_a_message_in_another_thread() {
        let space = group_space().await;
        let searched = ask(
            &space,
            MemoryCall::GroupSearch(GroupSearchCall {
                terms: vec!["release".to_owned(), "notes".to_owned()],
                limit: 10,
            }),
        )
        .await;

        assert_eq!(searched["scope"], "group");
        assert_eq!(searched["has_more"], false);
        let matches = searched["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["thread"], json!(space.other_root));
        assert!(
            matches[0]["snippet"]
                .as_str()
                .unwrap()
                .contains("release notes")
        );
    }

    #[tokio::test]
    async fn a_group_search_reports_a_canvas_hit_until_access_closes() {
        let space = group_space().await;
        space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "canvas".to_owned(),
                vec![draft(
                    EventKind::GroupCanvasSaved,
                    Author::User(space.owner),
                    json!({
                        "group": space.group,
                        "revision": 1,
                        "content": "# Launch\n\nThe launch plan lives in the Canvas.",
                    }),
                )],
            ))
            .await
            .unwrap();
        let search = || {
            MemoryCall::GroupSearch(GroupSearchCall {
                terms: vec!["launch".to_owned()],
                limit: 10,
            })
        };

        let searched = ask(&space, search()).await;
        assert_eq!(searched["canvas"]["revision"], 1);
        assert_eq!(searched["canvas"]["updated_by"]["kind"], "user");
        assert!(
            searched["canvas"]["snippet"]
                .as_str()
                .unwrap()
                .contains("launch")
        );

        space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "revoke".to_owned(),
                vec![draft(
                    EventKind::GroupGrantRevoked,
                    Author::User(space.owner),
                    json!({
                        "group": space.group,
                        "principal": {"kind": "user", "id": space.member},
                    }),
                )],
            ))
            .await
            .unwrap();
        let refused = ask(&space, search()).await;
        assert!(
            refused.get("canvas").is_none(),
            "a removed member reads no Canvas hit: {refused}"
        );
        assert!(
            refused["text"]
                .as_str()
                .unwrap()
                .contains("no longer read this Group")
        );
    }

    #[test]
    fn a_canvas_hit_keeps_the_group_search_answer_bounded() {
        let matches: Vec<Value> = (0..8)
            .map(|index| {
                json!({
                    "seq": index + 1,
                    "message": Id::new(),
                    "thread": Id::new(),
                    "at": Timestamp::UNIX_EPOCH,
                    "author_kind": "user",
                    "author_name": "Ada",
                    "snippet": "あ".repeat(1_500),
                })
            })
            .collect();
        let answer = json!({
            "scope": "group",
            "matches": matches,
            "has_more": false,
            "next_before_seq": null,
        })
        .to_string();
        let canvas = CanvasHit {
            doc: None,
            revision: 3,
            updated_at: Timestamp::UNIX_EPOCH,
            updated_by: Author::User(Id::new()),
            snippet: "あ".repeat(100),
            other_docs: Vec::new(),
        };

        let fitted = fit_canvas_hit(answer, canvas).unwrap();

        assert!(
            fitted.len() <= MAX_ANSWER_BYTES,
            "the Canvas hit keeps the answer within its budget: {} bytes",
            fitted.len()
        );
        let value: Value = serde_json::from_str(&fitted).unwrap();
        assert_eq!(value["canvas"]["revision"], 3);
        assert_eq!(value["has_more"], true);
        assert!(
            value["matches"].as_array().unwrap().len() < 8,
            "the oldest matches give way"
        );
        assert!(value["next_before_seq"].is_number());
    }

    #[tokio::test]
    async fn the_group_tools_refuse_a_chat() {
        let space = group_space().await;
        let mcp = crate::bot::run::journal::McpCatalog::build(Vec::new());
        let owner = space
            .state
            .read()
            .unwrap()
            .bots
            .get(&space.bot)
            .unwrap()
            .owner;
        // A Chat Run owns a Chat, so the conversation boundary passes before
        // the Group reader refuses it.
        let chat = Id::new();
        space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "chat".to_owned(),
                vec![draft(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": space.bot}),
                )],
            ))
            .await
            .unwrap();
        let chat_scope = HistoryScope {
            run: Id::new(),
            chat,
            bot: space.bot,
            acting: owner,
            group: false,
            cutoff: Seq::ZERO,
        };
        for request in [
            MemoryCall::GroupRead(GroupReadCall {
                thread: None,
                limit: 20,
                before: None,
            }),
            MemoryCall::GroupSearch(GroupSearchCall {
                terms: vec!["release".to_owned()],
                limit: 10,
            }),
        ] {
            let answer = answer(
                &space.projected.record(),
                &space.state,
                &chat_scope,
                &mcp,
                &request,
            )
            .await
            .unwrap();
            assert_eq!(answer, chat_group_refusal());
        }
    }

    #[tokio::test]
    async fn search_history_keeps_its_old_thread_row_while_group_read_enriches_it() {
        let space = group_space().await;
        // The empty-query list reads the Run's snapshot: the Task was created
        // after the cutoff, so that answer must not borrow it.
        let searched = ask_at(
            &space,
            scope(&space, true),
            MemoryCall::SearchHistory(SearchHistoryCall {
                terms: Vec::new(),
                thread: None,
                author: None,
                since: None,
                until: None,
                before_seq: None,
                limit: 20,
            }),
        )
        .await;
        let rows = searched["threads"].as_array().unwrap();
        let root = rows
            .iter()
            .find(|row| row["thread"] == json!(space.root))
            .unwrap();
        for key in [
            "author_kind",
            "author_name",
            "created",
            "task",
            "task_state",
        ] {
            assert!(
                root.get(key).is_none(),
                "search_history reads its old row, without {key}: {root}"
            );
        }
        let other = rows
            .iter()
            .find(|row| row["thread"] == json!(space.other_root))
            .unwrap();
        assert!(
            other["preview"].as_str().unwrap().len() > THREAD_PREVIEW_BYTES,
            "the stored Thread preview keeps its own bound"
        );

        // A Group read reads the live record: the Task and the clipped
        // preview appear there.
        let listed = ask(
            &space,
            MemoryCall::GroupRead(GroupReadCall {
                thread: None,
                limit: 20,
                before: None,
            }),
        )
        .await;
        let rows = listed["threads"].as_array().unwrap();
        let root = rows
            .iter()
            .find(|row| row["thread"] == json!(space.root))
            .unwrap();
        assert_eq!(root["task"], json!(space.task));
        assert_eq!(root["task_state"], "completed");
        assert_eq!(root["author_kind"], "user");
        assert_eq!(root["author_name"], "Eve");
        assert!(root.get("created").is_some());
        let other = rows
            .iter()
            .find(|row| row["thread"] == json!(space.other_root))
            .unwrap();
        assert!(
            other["preview"].as_str().unwrap().len() <= THREAD_PREVIEW_BYTES,
            "a Group read clips its preview"
        );
    }

    #[tokio::test]
    async fn read_history_around_seq_resolves_group_memory_cursor_to_originating_thread() {
        let space = group_space().await;
        // Record a Group Memory entry AFTER `space.other_root` (Thread B),
        // whose provenance `source` is `space.root` (Thread A). Calling
        // `read_history(around_seq=<memory.seq>)` without naming a Thread
        // must lock onto Thread A (its originating Message's Thread), not the
        // nearer Thread B.
        let memory_id = Id::new();
        let memory_seq = space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "test:group-memory-anchor".to_owned(),
                vec![
                    draft(
                        EventKind::MemoryAdded,
                        Author::Bot(space.bot),
                        json!({
                            "memory": memory_id,
                            "bot": space.bot,
                            "kind": "note",
                            "scope": "group",
                            "scope_id": space.group,
                            "author": space.bot,
                            "author_bot": true,
                            "acting": space.owner,
                            "source": space.root,
                            "source_kind": "message",
                            "text": "Decision from Thread A",
                            "replaces": [],
                        }),
                    )
                    .acting(space.owner),
                ],
            ))
            .await
            .unwrap()
            .events[0]
            .seq;

        let mut s = scope(&space, true);
        s.cutoff = Seq::from_i64(memory_seq.as_i64() + 1).unwrap();
        let window = ask_at(
            &space,
            s,
            MemoryCall::ReadHistory(ReadHistoryCall::Window {
                around_seq: Some(memory_seq),
                after_seq: None,
                before_seq: None,
                thread: None,
                limit: 10,
            }),
        )
        .await;
        let messages = window["messages"].as_array().unwrap();
        assert!(
            !messages.is_empty(),
            "a Group Memory cursor resolves to its originating Thread: {window}"
        );
        assert!(
            messages
                .iter()
                .all(|message| message["thread"].as_str() == Some(&space.root.to_string())),
            "resolved Thread must be Thread A (space.root), not Thread B: {window}"
        );

        // An arbitrary non-Message cursor that is not a Group Memory entry
        // answers an empty window instead of widening to an arbitrary Thread.
        let unrelated_seq = Seq::from_i64(memory_seq.as_i64() + 1).unwrap();
        let empty = ask_at(
            &space,
            s,
            MemoryCall::ReadHistory(ReadHistoryCall::Window {
                around_seq: Some(unrelated_seq),
                after_seq: None,
                before_seq: None,
                thread: None,
                limit: 10,
            }),
        )
        .await;
        assert_eq!(
            empty["messages"].as_array().unwrap().len(),
            0,
            "an unrelated non-Message cursor must stay empty: {empty}"
        );
    }

    #[tokio::test]
    async fn a_group_search_reports_a_standalone_board_canvas_hit() {
        let space = group_space().await;
        let board = Id::new();
        space
            .projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                "board-canvas-search".to_owned(),
                vec![
                    draft(
                        EventKind::BoardCreated,
                        Author::User(space.owner),
                        json!({
                            "board": board, "owner": space.owner, "name": "Ops",
                            "standalone": true, "claimants": [], "tags": [],
                        }),
                    ),
                    draft(
                        EventKind::BoardGrantSet,
                        Author::User(space.owner),
                        json!({
                            "board": board,
                            "principal": {"kind": "user", "id": space.member},
                            "role": "read",
                        }),
                    ),
                    draft(
                        EventKind::BoardGrantSet,
                        Author::User(space.owner),
                        json!({
                            "board": board,
                            "principal": {"kind": "bot", "id": space.bot},
                            "role": "post",
                        }),
                    ),
                    draft(
                        EventKind::BoardCanvasSaved,
                        Author::User(space.owner),
                        json!({
                            "board": board,
                            "doc": "Runbook",
                            "revision": 1,
                            "content": "Deploy checklist: canary rollback protocol",
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        let mut board_scope = scope(&space, true);
        board_scope.chat = board;
        board_scope.acting = space.member;
        let searched = ask_at(
            &space,
            board_scope,
            MemoryCall::GroupSearch(GroupSearchCall {
                terms: vec!["canary".to_owned(), "rollback".to_owned()],
                limit: 10,
            }),
        )
        .await;
        assert_eq!(searched["canvas"]["doc"], "Runbook");
        assert_eq!(searched["canvas"]["revision"], 1);
        assert!(
            searched["canvas"]["snippet"]
                .as_str()
                .unwrap()
                .contains("canary rollback"),
            "standalone Board Canvas hit must include matching snippet: {searched}"
        );
    }
}
