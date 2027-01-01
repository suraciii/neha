//! The Bot's read-only history, Group, and Library tools.
//!
//! `search_history` finds earlier Messages and `read_history` reads them back
//! or replays one pruned tool result. `group_read` lists a Group's recent
//! Threads or reads one Thread, and `group_search` searches the whole Group.
//! `library_search` finds the Files and Pages of the Run's current
//! Conversation or Board by name or title.
//! All of them are Record operations: they reach no Computer, ask no approval,
//! and read only what the acting User and the Bot may both read. The history
//! tools read the Run's own Conversation at or before the Run's start cursor,
//! so a concurrent Message never changes what a replay sees; the Group tools
//! read the latest cursor, because a Bot pulls a prerequisite's work log
//! after it started. The Library tool reads only the Run's own Conversation
//! or Board, with private Page access narrowed in a shared container.
//!
//! The answers are formatted here, but the events are recorded by the
//! Recorder: a resumed Run reads the answer it recorded instead of the record
//! again.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, PageAccess, PageCardReference, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_loop::LoopError;
use neha_loop::tools::{
    GroupReadCall, GroupSearchCall, HistoryAuthor, LibraryKind, LibrarySearchCall, MemoryCall,
    ReadHistoryCall, SearchHistoryCall,
};
use serde::Serialize;

use crate::run::McpCatalog;
use crate::run::recovery::recorded_call_result_with;
use neha_record::state::{
    CONTAINER_CLOSED_REFUSAL, CROSS_CONTAINER_GROUP_GUIDANCE, FileView, LiveActivity, MessageView,
    NO_SUCH_READABLE_CONTAINER, PageView, SHARED_CROSS_CONTAINER_REFUSAL,
    SOLO_CROSS_CONTAINER_REFUSAL, State, StateAccess, WaitingKind, derive_live_activity,
    latest_message_fields, resolve_readable_target_container,
};
use neha_record::store::background::BackgroundProcessStatus;
use neha_record::store::read::{
    HistoryAuthor as StoreAuthor, HistorySearchRequest, HistoryWindowRequest, ThreadActivityRequest,
};

/// The longest answer one history call records, in UTF-8 bytes.
pub const MAX_ANSWER_BYTES: usize = 28 * 1024;

/// The longest snippet one search match carries, in characters.
const SNIPPET_CHARS: usize = 200;

/// The characters of a snippet that show before the matched words.
const SNIPPET_LEAD_CHARS: usize = 60;

/// The longest preview one Thread list entry carries, in UTF-8 bytes.
const THREAD_PREVIEW_BYTES: usize = 200;

/// The longest pending-wake reason one Thread list entry carries.
const MAX_NEXT_WAKE_REASON_CHARS: usize = 120;

/// The Thread preview bound, for tests outside this crate.
#[cfg(any(test, feature = "test-support"))]
pub const THREAD_PREVIEW_BYTES_FOR_TEST: usize = THREAD_PREVIEW_BYTES;

/// How many bytes one window answer may serialize to.
const MAX_WINDOW_BYTES: usize = 24 * 1024;

/// The one Group Thread a search or read may touch.
type ThreadFilter = Option<Id>;

/// The Conversation one history read may touch.
#[derive(Clone, Copy, Debug)]
pub struct HistoryScope {
    /// The Run that asks.
    pub run: Id,
    /// The Chat the Run works in.
    pub chat: Id,
    /// The Bot that works the Run.
    pub bot: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// Whether the Chat is a Group.
    pub group: bool,
    /// The Run's start cursor: no Message after it is read.
    pub cutoff: Seq,
}

impl HistoryScope {
    /// Reads the scope from the Run the record holds.
    pub fn for_run(state: &State, run: Id) -> Result<Self, LoopError> {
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
            group: neha_record::state::StateAccess::is_threaded_container(state, view.chat),
            cutoff: view.started.unwrap_or(view.seq),
        })
    }
}

/// Answers one history tool call from the record.
pub async fn answer(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &McpCatalog,
    request: &MemoryCall,
) -> Result<(String, Option<Id>), LoopError> {
    // Every path checks the Conversation boundary before it reads: a Run that
    // outlives its membership fails closed even for a recorded result.
    {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        if let Err(refusal) = access(&state, scope, None, true) {
            return Ok((refusal, None));
        }
    }
    let (answer, resolved_group) = match request {
        MemoryCall::SearchHistory(call) => (search(store, state, scope, call).await?, None),
        MemoryCall::ReadHistory(call) => (read(store, state, scope, mcp, call).await?, None),
        MemoryCall::GroupRead(call) => group_read(store, state, scope, call).await?,
        MemoryCall::GroupSearch(call) => (group_search(store, state, scope, call).await?, None),
        MemoryCall::LibrarySearch(call) => (library_search(store, state, scope, call).await?, None),
        _ => {
            return Err(LoopError::Record(
                "the history reader was given another memory call".to_owned(),
            ));
        }
    };

    Ok((bound_answer(answer), resolved_group))
}

/// Rechecks one read-only call under the write lock before its answer commits.
///
/// A Group, Group search, or Library call returns the exact refusal its target
/// resolver gives (including the opaque target refusal when a Grant was
/// revoked mid-query); the other history calls keep their Conversation check.
pub fn recheck_call(
    state: &State,
    scope: &HistoryScope,
    request: &MemoryCall,
    resolved_group: Option<Id>,
) -> Result<(), String> {
    match request {
        MemoryCall::GroupRead(call) => {
            let requested = call.group.or(resolved_group);
            if requested.is_none() && call.thread.is_some() && !scope.group {
                return Err(NO_SUCH_READABLE_CONTAINER.to_owned());
            }
            resolve_for_call(state, scope, requested, false).map(|_| ())
        }
        MemoryCall::GroupSearch(call) => {
            resolve_for_call(state, scope, call.group, false).map(|_| ())
        }
        MemoryCall::LibrarySearch(call) => {
            resolve_for_call(state, scope, call.group, true).map(|_| ())
        }
        _ => access(state, scope, None, true).map(|_| ()),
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

/// The Group refusal text, for tests outside this crate.
#[cfg(any(test, feature = "test-support"))]
pub fn group_refusal_for_test() -> String {
    group_refusal()
}

/// The closed-Chat refusal text, for tests outside this crate.
#[cfg(any(test, feature = "test-support"))]
pub fn chat_closed_refusal_for_test() -> String {
    chat_closed_refusal()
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
        if !StateAccess::reads_container(state, scope.chat, scope.acting)
            || !(state.manages_space(scope.bot, scope.acting)
                || StateAccess::bot_container_role(state, scope.chat, scope.bot).is_some())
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

/// Whether `acting` and `bot` may both read one threaded container.
fn reads_target(state: &State, target: Id, bot: Id, acting: Id) -> bool {
    StateAccess::is_threaded_container(state, target)
        && StateAccess::reads_container(state, target, acting)
        && (state.manages_space(bot, acting)
            || StateAccess::bot_container_role(state, target, bot).is_some())
}

/// Resolves one Group tool call's target, reading the live Run when present.
///
/// The pure `resolve_readable_target_container` rule owns the decision. A
/// scope built without a Run view (unit fixtures) still checks its current
/// container against live Grants and fails closed for any other target.
fn resolve_for_call(
    state: &State,
    scope: &HistoryScope,
    requested_group: Option<Id>,
    allow_chat_self: bool,
) -> Result<Id, String> {
    if let Some(run) = state.runs.get(&scope.run) {
        return resolve_readable_target_container(state, run, requested_group, allow_chat_self)
            .map_err(str::to_owned);
    }
    let threaded = StateAccess::is_threaded_container(state, scope.chat);
    match requested_group {
        None if threaded => {
            if reads_target(state, scope.chat, scope.bot, scope.acting) {
                Ok(scope.chat)
            } else {
                Err(CONTAINER_CLOSED_REFUSAL.to_owned())
            }
        }
        None if allow_chat_self => {
            if state
                .reads_chat(scope.chat, scope.acting)
                .is_some_and(|chat| chat.bot == scope.bot)
            {
                Ok(scope.chat)
            } else {
                Err(CONTAINER_CLOSED_REFUSAL.to_owned())
            }
        }
        None => Err(CROSS_CONTAINER_GROUP_GUIDANCE.to_owned()),
        Some(target) if threaded && target == scope.chat => {
            if reads_target(state, target, scope.bot, scope.acting) {
                Ok(target)
            } else {
                Err(CONTAINER_CLOSED_REFUSAL.to_owned())
            }
        }
        Some(_) if threaded && StateAccess::is_shared_container(state, scope.chat) => {
            Err(SHARED_CROSS_CONTAINER_REFUSAL.to_owned())
        }
        Some(_) if threaded => Err(SOLO_CROSS_CONTAINER_REFUSAL.to_owned()),
        Some(_) => Err(NO_SUCH_READABLE_CONTAINER.to_owned()),
    }
}

/// Searches one Conversation's history, or lists a Group's Threads.
async fn search(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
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
            None,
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
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    query: &SearchQuery<'_>,
) -> Result<String, LoopError> {
    let terms: Vec<String> = query
        .words
        .iter()
        .map(|term| neha::search::fold_search_text(term))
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
    let file_ids: Vec<Id> = matches.iter().flat_map(MessageView::file_ids).collect();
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
        .map(|message| search_match(&state, &files, message, &terms))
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

/// Pauses `group_read`'s `thread_list` after its async SQL reads complete and
/// before its post-SQL ACL recheck, so tests can revoke Grants deterministically.
#[cfg(feature = "test-support")]
static THREAD_LIST_AFTER_SQL_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a one-shot pause after `thread_list`'s async SQL reads for `run`.
#[cfg(feature = "test-support")]
pub fn pause_thread_list_after_sql_for_test(run: Id) -> neha_record::pause::PauseGuard<Id> {
    THREAD_LIST_AFTER_SQL_PAUSES.arm(run)
}

/// Lists a Group's Threads, most recently active first.
async fn thread_list(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    query: &ThreadListQuery,
    group_acl: Option<(&HistoryScope, Option<Id>)>,
) -> Result<String, LoopError> {
    let enriched = group_acl.is_some();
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
    let (group_tasks, running_processes_by_thread, deferred_wakes_by_thread) = if enriched {
        let group_tasks = store
            .reader()
            .tasks_page(&[scope.chat], None, None)
            .await
            .map_err(|error| LoopError::Record(format!("history Tasks: {error}")))?;
        let processes = store
            .background_processes_for_chat(scope.chat)
            .await
            .map_err(|error| LoopError::Record(format!("history background processes: {error}")))?;
        let mut counts: HashMap<Id, usize> = HashMap::new();
        for row in processes {
            if row.status == BackgroundProcessStatus::Running
                && let Some(thread) = row.thread_id
            {
                *counts.entry(thread).or_insert(0) += 1;
            }
        }
        let wakes = store
            .pending_deferred_wakes_for_chat(scope.chat)
            .await
            .map_err(|error| LoopError::Record(format!("history deferred wakes: {error}")))?;
        let mut wake_by_thread: HashMap<Id, (Timestamp, String)> = HashMap::new();
        for row in wakes {
            if let (Some(thread), Some(due_at)) = (row.thread_id, row.due_at) {
                wake_by_thread.entry(thread).or_insert((due_at, row.reason));
            }
        }
        (group_tasks, counts, wake_by_thread)
    } else {
        (Vec::new(), HashMap::new(), HashMap::new())
    };
    #[cfg(feature = "test-support")]
    if let Some((caller_scope, _)) = group_acl {
        THREAD_LIST_AFTER_SQL_PAUSES.hit(&caller_scope.run).await;
    }
    let (state, run_signals) = if let Some((caller_scope, requested_group)) = group_acl {
        let guard = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        // Re-check container read ACLs after the async SQL reads so a Grant
        // revoked mid-query fails closed before reading live Run signals or
        // returning Thread data.
        match resolve_for_call(&guard, caller_scope, requested_group, false) {
            Ok(target) if target == scope.chat => {}
            Ok(_) => return Ok(NO_SUCH_READABLE_CONTAINER.to_owned()),
            Err(refusal) => return Ok(refusal),
        }
        let signals = guard.chat_thread_run_signals(scope.chat);
        (Some(guard), signals)
    } else {
        (None, HashMap::new())
    };
    let views: HashMap<Id, &neha_record::store::read::ThreadSnapshot> = threads
        .iter()
        .map(|thread| (thread.thread.id, thread))
        .collect();
    // A Board Task's Thread is its work log: the pointer names the Task and
    // its state so the Model knows what the Thread answered.
    let tasks: HashMap<Id, (Id, TaskState, Option<String>)> = group_tasks
        .into_iter()
        .map(|task| {
            let title = task
                .title
                .as_deref()
                .map(|title| {
                    neha::entity_ref::sanitize_display_text(
                        title,
                        neha::entity_ref::MAX_ENTITY_TITLE_CHARS,
                    )
                })
                .filter(|title| !title.is_empty());
            (task.thread, (task.task, task.state, title))
        })
        .collect();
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
            let (task, task_state, task_title) = tasks
                .get(&thread.thread)
                .cloned()
                .map_or((None, None, None), |(task, state, title)| {
                    (Some(task), Some(state), title)
                });
            let (
                live_activity,
                waiting_kind,
                running_processes,
                latest_author_kind,
                latest_preview,
                next_wake_at,
                next_wake_reason,
            ) = if enriched {
                let bg = running_processes_by_thread
                    .get(&thread.thread)
                    .copied()
                    .unwrap_or(0);
                let wake = deferred_wakes_by_thread.get(&thread.thread);
                let has_deferred_wake = wake.is_some();
                let (live, wait_kind) = derive_live_activity(
                    run_signals.get(&thread.thread).copied(),
                    view.status,
                    bg,
                    has_deferred_wake,
                );
                let (latest_author, latest_text) = latest_message_fields(&view.thread, false);
                let (next_wake_at, next_wake_reason) = match wake {
                    Some((due_at, reason)) => {
                        let cleaned = neha::entity_ref::sanitize_display_text(
                            reason,
                            MAX_NEXT_WAKE_REASON_CHARS,
                        );
                        (Some(*due_at), (!cleaned.is_empty()).then_some(cleaned))
                    }
                    None => (None, None),
                };
                (
                    Some(live),
                    wait_kind,
                    (bg > 0).then_some(bg),
                    latest_author,
                    latest_text,
                    next_wake_at,
                    next_wake_reason,
                )
            } else {
                (None, None, None, None, None, None, None)
            };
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
                task_title,
                activity: live_activity,
                waiting_kind,
                running_processes,
                latest_author_kind,
                latest_preview,
                next_wake_at,
                next_wake_reason,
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
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &GroupReadCall,
) -> Result<(String, Option<Id>), LoopError> {
    let mut requested_group = call.group;
    if !scope.group
        && requested_group.is_none()
        && let Some(thread) = call.thread
    {
        let found = store
            .reader()
            .threads_by_ids(&[thread])
            .await
            .map_err(|error| LoopError::Record(format!("Group read thread: {error}")))?;
        let Some(snapshot) = found.into_iter().next() else {
            return Ok((NO_SUCH_READABLE_CONTAINER.to_owned(), None));
        };
        requested_group = Some(snapshot.thread.chat);
    }
    let target = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match resolve_for_call(&state, scope, requested_group, false) {
            Ok(target) => target,
            Err(refusal) => return Ok((refusal, requested_group)),
        }
    };
    let target_scope = HistoryScope {
        chat: target,
        group: true,
        ..*scope
    };
    let live = live_seq(store).await?;
    let answer = match call.thread {
        Some(thread) => group_thread(store, state, scope, &target_scope, thread, call, live).await,
        None => {
            thread_list(
                store,
                state,
                &target_scope,
                &ThreadListQuery {
                    max_seq: live,
                    since: None,
                    until: None,
                    before_seq: call.before,
                    limit: call.limit,
                },
                Some((scope, call.group)),
            )
            .await
        }
    }?;
    Ok((answer, Some(target)))
}

/// Reads one Group Thread's Messages, oldest first.
async fn group_thread(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    target_scope: &HistoryScope,
    thread: Id,
    call: &GroupReadCall,
    live: Seq,
) -> Result<String, LoopError> {
    let thread_exists = store
        .reader()
        .thread(Some(target_scope.chat), thread)
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread read: {error}")))?
        .is_some();
    {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        // The target container and the Thread must both still be readable and
        // belong together.
        match resolve_for_call(&state, scope, Some(target_scope.chat), false) {
            Ok(target) if target == target_scope.chat => {}
            Ok(_) => return Ok(NO_SUCH_READABLE_CONTAINER.to_owned()),
            Err(refusal) => return Ok(refusal),
        }
        if !thread_exists {
            return Ok(unknown_thread_refusal(thread));
        }
    }
    let messages = store
        .reader()
        .read_conversation_window(HistoryWindowRequest {
            chat: target_scope.chat,
            thread: Some(thread),
            around_seq: None,
            after_seq: None,
            before_seq: call.before,
            max_seq: live,
            limit: call.limit,
        })
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread read: {error}")))?;
    let file_ids: Vec<Id> = messages.iter().flat_map(MessageView::file_ids).collect();
    let files = store
        .reader()
        .files_in_scope(target_scope.chat, file_ids)
        .await
        .map_err(|error| LoopError::Record(format!("Group Thread files: {error}")))?;
    let mut page_ids: Vec<Id> = Vec::new();
    for message in &messages {
        if let Some(page) = page_reference(message)
            && !page_ids.contains(&page.page)
        {
            page_ids.push(page.page);
        }
    }
    let pages = if page_ids.is_empty() {
        Vec::new()
    } else {
        store
            .reader()
            .pages_by_ids(&page_ids, Some(page_ids.len()))
            .await
            .map_err(|error| LoopError::Record(format!("Group Thread pages: {error}")))?
    };
    let state = state
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
    // A Page's title is only readable through the same audience rule every
    // other Page read applies; an unauthorized Page keeps its compact line.
    let page_titles: HashMap<Id, String> = pages
        .into_iter()
        .filter(|view| {
            state.can_read_page(&view.access, view.owner, view.chat, target_scope.acting)
        })
        .filter_map(|view| {
            let title = neha::entity_ref::sanitize_display_text(
                &view.title,
                neha::entity_ref::MAX_ENTITY_TITLE_CHARS,
            );
            (!title.is_empty()).then_some((view.id, title))
        })
        .collect();

    Ok(group_window_output(
        &state,
        &files,
        &page_titles,
        target_scope,
        messages,
    ))
}

/// Searches the whole Group's history at its latest cursor.
async fn group_search(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &GroupSearchCall,
) -> Result<String, LoopError> {
    let target = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match resolve_for_call(&state, scope, call.group, false) {
            Ok(target) => target,
            Err(refusal) => return Ok(refusal),
        }
    };
    let target_scope = HistoryScope {
        chat: target,
        group: true,
        ..*scope
    };
    let live = live_seq(store).await?;
    let answer = search_matches(
        store,
        state,
        &target_scope,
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
    let Some(canvas) = canvas_hit(state, &target_scope, &call.terms) else {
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
    revision: u64,
    updated_at: Timestamp,
    updated_by: Author,
    snippet: String,
}

/// Returns the Canvas hit for a Group or standalone Board search, when every
/// word appears in the shared Canvas.
fn canvas_hit(
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    words: &[String],
) -> Option<CanvasHit> {
    let state = state.read().ok()?;
    if !reads_target(&state, scope.chat, scope.bot, scope.acting) {
        return None;
    }
    let terms: Vec<String> = words
        .iter()
        .map(|word| neha::search::fold_search_text(word))
        .collect();
    let canvas = state
        .groups
        .get(&scope.chat)
        .and_then(|group| group.canvas.as_ref())
        .or_else(|| {
            state
                .boards
                .get(&scope.chat)
                .and_then(|board| board.canvas.as_ref())
        })?;
    let folded = neha::search::fold_search_text(&canvas.content);
    if !terms.iter().all(|term| folded.contains(term)) {
        return None;
    }
    Some(CanvasHit {
        revision: canvas.revision,
        updated_at: canvas.updated_at,
        updated_by: canvas.updated_by,
        snippet: canvas_snippet(&canvas.content, &terms),
    })
}

/// Returns one window of the Canvas around the first matched word.
fn canvas_snippet(content: &str, terms: &[String]) -> String {
    let (folded, offsets) = neha::search::fold_search_text_with_offsets(content);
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
async fn live_seq(store: &dyn neha_record::store::RecordBackend) -> Result<Seq, LoopError> {
    store
        .last_seq()
        .await
        .map_err(|error| LoopError::Record(format!("Group history cursor: {error}")))
}

/// Finds the Files and Pages of the Run's own Conversation or Board by name or
/// title.
///
/// The rows are the Library `GET /api/bot/library` reads in the same
/// Conversation: the Pages this Bot authored there, the Files it delivered,
/// and in a standalone Board its reference Files too. Each item must sit in
/// the Run's own Conversation, which the acting User still reads and the Bot
/// still takes part in, and a Page must stay readable by the acting User. In a
/// shared container (a Group or a Board another User reads) only container-wide
/// Page access is offered, so a narrowed `OwnerOnly` or `People` Page never
/// enters the shared Run's answer. A row that fails any of these is dropped
/// before its title is matched, so a query never reveals it. An empty query
/// lists the newest items.
async fn library_search(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    call: &LibrarySearchCall,
) -> Result<String, LoopError> {
    let target = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match resolve_for_call(&state, scope, call.group, true) {
            Ok(target) => target,
            Err(refusal) => return Ok(refusal),
        }
    };
    let target_scope = HistoryScope {
        chat: target,
        group: target != scope.chat || scope.group,
        ..*scope
    };
    let board_scope = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        neha_record::state::StateAccess::container_kind(&*state, target_scope.chat)
            == Some(neha_record::state::ContainerKind::Board)
    };
    let library = store
        .reader()
        .page_library(scope.bot)
        .await
        .map_err(|error| LoopError::Record(format!("library search: {error}")))?;
    // A Board's Library holds the reference Files uploaded there too, not only
    // the Files this Bot delivered: `bot_library` and `bot_file_download` let
    // the run token read every File in its Board's scope. Other Conversations
    // search only the Files the Bot delivered.
    let board_files = if board_scope {
        Some(
            store
                .reader()
                .files_page(target_scope.chat, None, neha::surface::MAX_LIBRARY_ITEMS)
                .await
                .map_err(|error| LoopError::Record(format!("library search: {error}")))?,
        )
    } else {
        None
    };
    let files = board_files.as_deref().unwrap_or(&library.files);
    let state = state
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
    let entries = library_entries(&state, &target_scope, call, &library.pages, files);

    serialize(&entries)
}

/// Whether the acting User still reads the Run's Conversation and the Bot
/// still takes part.
///
/// This is the rule the Bot's own Library reads apply to a Run token: a
/// one-to-one Chat is the acting User's Chat with this Bot, and a Group or
/// Board keeps both the acting User's and the Bot's live Grants. A deleted
/// Container has no row, so it fails closed.
fn library_reads_conversation(state: &State, scope: &HistoryScope) -> bool {
    if StateAccess::is_threaded_container(state, scope.chat) {
        StateAccess::reads_container(state, scope.chat, scope.acting)
            && (state.manages_space(scope.bot, scope.acting)
                || StateAccess::bot_container_role(state, scope.chat, scope.bot)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Read)))
    } else {
        state
            .reads_chat(scope.chat, scope.acting)
            .is_some_and(|chat| chat.bot == scope.bot)
    }
}

/// The items one `library_search` call answers with, newest first.
///
/// Items that share a time are ordered by identifier, so the same record
/// always answers the same list.
fn library_entries(
    state: &State,
    scope: &HistoryScope,
    call: &LibrarySearchCall,
    pages: &[PageView],
    files: &[FileView],
) -> Vec<LibraryEntry> {
    if !library_reads_conversation(state, scope) {
        return Vec::new();
    }
    let needle = neha::search::fold_search_text(&call.query);
    let shared =
        !neha_record::state::StateAccess::is_solo_owner_container(state, scope.chat, scope.acting);
    let board_scope = neha_record::state::StateAccess::container_kind(state, scope.chat)
        == Some(neha_record::state::ContainerKind::Board);
    let page_is_container_wide =
        |access: &PageAccess| !matches!(access, PageAccess::OwnerOnly | PageAccess::People { .. });
    let matches =
        |title: &str| needle.is_empty() || neha::search::fold_search_text(title).contains(&needle);
    let mut entries: Vec<LibraryEntry> = Vec::new();
    if call.kind != LibraryKind::File {
        entries.extend(
            pages
                .iter()
                .filter(|page| {
                    page.chat == scope.chat
                        && page.bot == scope.bot
                        && (!shared || page_is_container_wide(&page.access))
                        && state.can_read_page(&page.access, page.owner, page.chat, scope.acting)
                        && matches(&page.title)
                })
                .map(LibraryEntry::page),
        );
    }
    if call.kind != LibraryKind::Page {
        entries.extend(
            files
                .iter()
                .filter(|file| {
                    file.chat == scope.chat
                        && (board_scope || file.author == Author::Bot(scope.bot))
                        && matches(&file.name)
                })
                .map(LibraryEntry::file),
        );
    }
    entries.sort_by_key(|entry| (std::cmp::Reverse(entry.at), entry.id));
    entries.truncate(call.limit);

    entries
}

/// One item of a `library_search` answer.
#[derive(Serialize)]
struct LibraryEntry {
    id: Id,
    kind: &'static str,
    title: String,
    media_type: String,
    size: u64,
    /// The Page's current version; a File carries none.
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    chat_id: Id,
    at: Timestamp,
}

impl LibraryEntry {
    fn page(page: &PageView) -> Self {
        Self {
            id: page.id,
            kind: "page",
            title: page.title.clone(),
            media_type: page.media_type.clone(),
            size: page.size,
            version: Some(page.current_version),
            chat_id: page.chat,
            at: page.updated,
        }
    }

    fn file(file: &FileView) -> Self {
        Self {
            id: file.id,
            kind: "file",
            title: file.name.clone(),
            media_type: file.media_type.clone(),
            size: file.size,
            version: None,
            chat_id: file.chat,
            at: file.at,
        }
    }
}

/// Reads one window of Messages or one recorded tool result.
async fn read(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &McpCatalog,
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
            let file_ids: Vec<Id> = messages.iter().flat_map(MessageView::file_ids).collect();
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
        } => recorded_result_output(store, state, scope, mcp, call, *offset, *limit).await,
    }
}

/// The Thread that holds the anchor Message, or the originating Thread of a
/// Group Memory entry at `seq` so `read_history(around_seq=<memory.seq>)`
/// stays inside that entry's Thread without widening arbitrary cursors.
async fn anchor_thread(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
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
    let active_memories = store
        .reader()
        .bot_memories(scope.bot, true)
        .await
        .map_err(|error| LoopError::Record(format!("history memory anchor: {error}")))?;
    let memory_source = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        active_memories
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
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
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
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    page_titles: &HashMap<Id, String>,
    scope: &HistoryScope,
    messages: Vec<MessageView>,
) -> String {
    let mut entries: Vec<HistoryMessageEntry> = Vec::new();
    let mut truncated = false;
    for message in messages.iter().rev() {
        let entry = group_history_message(state, files, page_titles, message);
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
        let entry = group_history_message(state, files, page_titles, newest);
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
async fn recorded_result_output(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    scope: &HistoryScope,
    mcp: &McpCatalog,
    call: &str,
    offset: usize,
    limit: usize,
) -> Result<String, LoopError> {
    let run_approvals = store
        .reader()
        .approvals_for_run(scope.run)
        .await
        .map_err(|error| LoopError::Record(format!("history result approvals: {error}")))?;
    let found = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        recorded_call_result_with(&state, &run_approvals, scope.run, mcp, call)
            .map_err(LoopError::Record)?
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
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    message: &MessageView,
    terms: &[String],
) -> String {
    let text = message_text(files, message);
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

/// Every resolved File row one Message carries, in canonical order.
fn message_file_views<'a>(
    files: &'a std::collections::HashMap<Id, neha_record::state::FileView>,
    message: &MessageView,
) -> Vec<&'a neha_record::state::FileView> {
    message
        .file_ids()
        .into_iter()
        .filter_map(|file| files.get(&file))
        .collect()
}

/// Renders one Message with its `view` Card and every attachment for history
/// search and read tool results, not only the legacy first File.
fn message_text(
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    message: &MessageView,
) -> String {
    neha_record::state::chats::format_message_for_tool_read(
        message,
        message_file_views(files, message),
    )
}

/// Formats one search hit, keeping the legacy first File beside the full list.
fn search_match(
    state: &State,
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    message: &MessageView,
    terms: &[String],
) -> SearchMatch {
    let (kind, name) = author_fields(state, message.author);
    let file_refs: Vec<FileRef> = message
        .file_ids()
        .into_iter()
        .filter_map(|file| files.get(&file))
        .map(|file| FileRef {
            id: file.id,
            name: file.name.clone(),
        })
        .collect();
    SearchMatch {
        seq: message.seq.as_i64(),
        message: message.id,
        thread: message.thread_id,
        at: message.at,
        author_kind: kind,
        author_name: name,
        snippet: snippet(files, message, terms),
        file: file_refs.first().cloned(),
        files: file_refs,
    }
}

/// Finds the first and last original character the folded words cover.
fn matched_characters(text: &str, terms: &[String]) -> Option<(usize, usize)> {
    if text.is_empty() || terms.is_empty() {
        return None;
    }
    let (folded, offsets) = neha::search::fold_search_text_with_offsets(text);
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
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    message: &MessageView,
) -> HistoryMessageEntry {
    let (kind, name) = author_fields(state, message.author);

    HistoryMessageEntry {
        seq: message.seq.as_i64(),
        message: message.id,
        thread: message.thread_id,
        at: message.at,
        author_kind: kind,
        author_name: name,
        text: message_text(files, message),
    }
}

/// Renders one Message as a Group Thread read shows it.
///
/// A Page save posts an empty-text Message whose Card names the Page version.
/// The Group read keeps that reference as a line, like the File line, so a
/// prerequisite's deliverable stays visible in its Thread.
fn group_history_message(
    state: &State,
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    page_titles: &HashMap<Id, String>,
    message: &MessageView,
) -> HistoryMessageEntry {
    let mut entry = history_message(state, files, message);
    if let Some(page) = page_reference(message) {
        if !entry.text.trim().is_empty() {
            entry.text.push_str("\n\n");
        }
        match page_titles
            .get(&page.page)
            .map(String::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
        {
            Some(title) => {
                let quoted =
                    serde_json::to_string(title).unwrap_or_else(|_| format!("\"{title}\""));
                entry.text.push_str(&format!(
                    "[Page id={} version={} title={quoted}]",
                    page.page, page.version
                ));
            }
            None => entry
                .text
                .push_str(&format!("[Page id={} version={}]", page.page, page.version)),
        }
    }

    entry
}

/// Reads one Message's Page Card reference, when the Card names a Page.
pub fn page_reference(message: &MessageView) -> Option<PageCardReference> {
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
    /// Every attachment in canonical order; `file` keeps the first for older
    /// callers that only know the single-File shape.
    files: Vec<FileRef>,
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
    /// That Task's live title, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    task_title: Option<String>,
    /// Live execution state (`waiting`, `running`, `failed`, or `idle`), in a
    /// Group read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    activity: Option<LiveActivity>,
    /// Which human input a `waiting` Thread is blocked on, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_kind: Option<WaitingKind>,
    /// Count of running Background processes in this Thread, when nonzero.
    #[serde(skip_serializing_if = "Option::is_none")]
    running_processes: Option<usize>,
    /// Author kind (`user` or `bot`) of the latest reply, when a reply exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_author_kind: Option<&'static str>,
    /// Bounded preview of the latest reply, when a reply exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_preview: Option<String>,
    /// When the earliest pending deferred wake fires, when one is scheduled.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_wake_at: Option<Timestamp>,
    /// Bounded reason of that pending deferred wake, when one is scheduled.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_wake_reason: Option<String>,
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
    use serde_json::json;

    fn message(seq: i64, text: &str) -> MessageView {
        MessageView {
            task_status: None,
            id: Id::new(),
            chat: Id::new(),
            author: Author::User(Id::new()),
            acting: None,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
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
            source_channel: None,
            app_context: Vec::new(),
        }
    }

    fn attachment(id: Id, name: &str) -> neha_record::state::FileView {
        neha_record::state::FileView {
            id,
            chat: Id::new(),
            name: name.to_owned(),
            media_type: "text/plain".to_owned(),
            sha256: String::new(),
            size: 12,
            author: Author::User(Id::new()),
            acting: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(2).unwrap(),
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
        let bot: neha_record::state::BotView = serde_json::from_value(serde_json::json!({
            "id": scope.bot,
            "owner": owner,
            "name": "Scout",
            "access": access,
            "computer": Id::new(),
            "chat": scope.chat,
        }))
        .unwrap();
        let chat: neha_record::state::ChatView = serde_json::from_value(serde_json::json!({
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
        assert!(access(&empty, &chat, None, true).is_err());
        assert!(access(&empty, &group, None, true).is_err());

        let open = chat_state(&chat, chat.acting, neha::record::BotAccess::OwnerOnly);
        assert!(access(&open, &chat, None, true).is_ok());
        assert_eq!(
            access(&open, &chat, Some(Id::new()), false).unwrap_err(),
            chat_thread_refusal(),
            "a one-to-one Chat holds no Threads"
        );

        let owner = Id::new();
        let shared = chat_state(&chat, owner, neha::record::BotAccess::Everyone);
        assert!(access(&shared, &chat, None, true).is_ok());
        let revoked = chat_state(&chat, owner, neha::record::BotAccess::OwnerOnly);
        assert_eq!(
            access(&revoked, &chat, None, true).unwrap_err(),
            chat_closed_refusal(),
            "revoking Bot sharing closes the non-owner Chat boundary"
        );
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
        let view: neha_record::state::GroupView = serde_json::from_value(serde_json::json!({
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
        let state = |view: &neha_record::state::GroupView| {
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
            access(&state(&view), &scope, None, true).is_ok(),
            "a member and its Bot read"
        );
        // The Bot alone loses its role.
        let mut without_bot = view.clone();
        without_bot
            .members
            .retain(|entry| entry.member != neha::record::GroupMemberRef::Bot { id: bot });
        assert!(
            access(&state(&without_bot), &scope, None, true).is_err(),
            "a removed Bot reads nothing"
        );
        // The acting User alone loses theirs.
        let mut without_user = view.clone();
        without_user
            .members
            .retain(|entry| entry.member != neha::record::GroupMemberRef::User { id: member });
        assert!(
            access(&state(&without_user), &scope, None, true).is_err(),
            "a removed User reads nothing"
        );
    }

    #[test]
    fn a_message_text_carries_its_file_line() {
        let file = attachment(Id::new(), "notes.md");
        let mut message = message(1, "see the note");
        message.file = Some(file.id);
        let files = HashMap::from([(file.id, file)]);
        let text = message_text(&files, &message);
        assert!(text.starts_with("see the note\n\n[File id="));
        assert!(text.contains("notes.md"));
    }

    #[test]
    fn a_message_snippet_history_and_search_keep_every_attachment_in_order() {
        let first = Id::new();
        let second = Id::new();
        let files = HashMap::from([
            (first, attachment(first, "first.txt")),
            (second, attachment(second, "second.txt")),
        ]);
        let mut entry = message(1, "see the attachments");
        entry.file = Some(first);
        entry.files = vec![first, second];
        let terms = ["attachments".to_owned()];

        let text = message_text(&files, &entry);
        let first_at = text
            .find(&format!("[File id={first} "))
            .expect("the first File");
        let second_at = text
            .find(&format!("[File id={second} "))
            .expect("the second File");
        assert!(
            first_at < second_at,
            "attachments keep canonical order: {text}"
        );
        let found = snippet(&files, &entry, &terms);
        assert!(found.contains(&format!("[File id={first} ")), "{found}");
        assert!(found.contains(&format!("[File id={second} ")), "{found}");

        let state = State::default();
        let history = history_message(&state, &files, &entry);
        assert_eq!(history.text, text, "history renders every attachment too");
        let mut group = scope();
        group.group = true;
        let no_pages = HashMap::new();
        let group_answer =
            group_window_output(&state, &files, &no_pages, &group, vec![entry.clone()]);
        let group: serde_json::Value = serde_json::from_str(&group_answer).unwrap();
        assert_eq!(group["messages"][0]["text"], json!(text));

        let matched = search_match(&state, &files, &entry, &terms);
        let value = serde_json::to_value(matched).unwrap();
        assert_eq!(
            value["file"]["id"],
            json!(first),
            "the legacy field stays first"
        );
        assert_eq!(value["files"][0]["id"], json!(first));
        assert_eq!(value["files"][1]["id"], json!(second));
        assert_eq!(value["snippet"], json!(found));
    }

    #[test]
    fn a_view_card_body_stays_readable_through_search_and_history_tools() {
        let files = HashMap::new();
        let mut entry = message(1, "");
        entry.card = Some(neha::record::CardData {
            kind: neha::record::VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(json!({
                "title": "Release Checklist",
                "subtitle": "v2.4",
                "body": [{"kind": "detail", "label": "Tests", "value": "Green"}]
            })),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        });
        let terms = ["green".to_owned()];

        let text = message_text(&files, &entry);
        assert!(text.contains("- Tests: Green"), "{text}");
        let found = snippet(&files, &entry, &terms);
        assert!(
            found.contains("- Tests: Green"),
            "search snippets find Card body text instead of only the title: {found}"
        );
        let state = State::default();
        let history = history_message(&state, &files, &entry);
        assert!(
            history.text.contains("- Tests: Green"),
            "read_history returns the full Card text: {}",
            history.text
        );
        let matched = search_match(&state, &files, &entry, &terms);
        let value = serde_json::to_value(matched).unwrap();
        assert_eq!(value["snippet"], json!(found));
        assert!(
            value["snippet"]
                .as_str()
                .unwrap()
                .contains("- Tests: Green")
        );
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
        let page_titles = HashMap::from([(page, "Plan \"Q3\"".to_owned())]);

        let group: serde_json::Value = serde_json::from_str(&group_window_output(
            &state,
            &files,
            &page_titles,
            &scope,
            vec![message.clone()],
        ))
        .unwrap();
        assert_eq!(
            group["messages"][0]["text"],
            serde_json::json!(format!(
                "[Page id={page} version=3 title=\"Plan \\\"Q3\\\"\"]"
            ))
        );
        let untitled: serde_json::Value = serde_json::from_str(&group_window_output(
            &state,
            &files,
            &HashMap::new(),
            &scope,
            vec![message.clone()],
        ))
        .unwrap();
        assert_eq!(
            untitled["messages"][0]["text"],
            serde_json::json!(format!("[Page id={page} version=3]")),
            "an unknown Page title leaves the reference compact"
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
            &HashMap::new(),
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
        let second: serde_json::Value = serde_json::from_str(&group_window_output(
            &state,
            &files,
            &HashMap::new(),
            &scope,
            older,
        ))
        .unwrap();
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
    use neha::record::Author;
    use neha::time::Timestamp;
    use serde_json::{Value, json};

    use super::*;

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
            revision: 3,
            updated_at: Timestamp::UNIX_EPOCH,
            updated_by: Author::User(Id::new()),
            snippet: "あ".repeat(100),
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
}

#[cfg(test)]
mod library_tests {
    use neha::id::Id;
    use neha::record::{Author, BotAccess, PageAccess};
    use neha::time::Timestamp;
    use neha_loop::tools::{LibraryKind, LibrarySearchCall};
    use neha_record::state::{BoardView, BotView, ChatView, FileView, GroupView, PageView};
    use serde_json::json;

    use super::*;

    /// An instant `seconds` after the Unix epoch.
    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_microseconds(seconds * 1_000_000).unwrap()
    }

    fn call(query: &str, kind: LibraryKind, limit: usize) -> LibrarySearchCall {
        LibrarySearchCall {
            group: None,
            query: query.to_owned(),
            kind,
            limit,
        }
    }

    fn page(
        id: Id,
        chat: Id,
        owner: Id,
        bot: Id,
        title: &str,
        access: PageAccess,
        updated: i64,
    ) -> PageView {
        PageView {
            id,
            chat,
            owner,
            bot,
            title: title.to_owned(),
            access,
            read_only: false,
            current_version: 2,
            media_type: "text/html".to_owned(),
            size: 996,
            sha256: "a".repeat(64),
            created: at(updated - 1),
            updated: at(updated),
            seq: Seq::from_i64(1).unwrap(),
            public_link: None,
        }
    }

    fn file(id: Id, chat: Id, name: &str, author: Author, seconds: i64) -> FileView {
        FileView {
            id,
            chat,
            name: name.to_owned(),
            media_type: "text/markdown".to_owned(),
            size: 12,
            sha256: "b".repeat(64),
            author,
            acting: None,
            at: at(seconds),
            seq: Seq::from_i64(2).unwrap(),
        }
    }

    /// A Space where Ada owns Scout, Mallory shares a Group with it, and Sam
    /// owns Rover, with every Library row either Bot may have left.
    struct Library {
        state: State,
        scout: Id,
        group: Id,
        board: Id,
        scout_chat: Id,
        owner: Id,
        member: Id,
        pages: Vec<PageView>,
        files: Vec<FileView>,
        /// The Group Page every member may read.
        shared: Id,
        /// The Group Page only Ada may read.
        private: Id,
        /// The Group Page only Mallory may read.
        memo: Id,
        /// The Group Page narrowed to Mallory, not the whole Group.
        group_people: Id,
        /// The Page in Ada's own Chat.
        chat_page: Id,
        /// The File Scout delivered to the Group.
        notes: Id,
        /// The File Scout delivered to Ada's Chat.
        harbor: Id,
        /// The Board Page only Ada may read.
        board_private: Id,
        /// The Board Page shared with Mallory only.
        board_people: Id,
        /// The Board Page every Board reader may read.
        board_shared: Id,
        /// The Board Page every Space member may read.
        board_space: Id,
        /// The reference File Mallory uploaded to the Board.
        board_reference: Id,
        /// The File Scout delivered to the Board.
        board_delivered: Id,
    }

    fn library() -> Library {
        let owner = Id::new();
        let member = Id::new();
        let stranger = Id::new();
        let scout = Id::new();
        let rover = Id::new();
        let scout_chat = Id::new();
        let rover_chat = Id::new();
        let group = Id::new();
        let board = Id::new();
        let deleted_group = Id::new();
        let mut state = State::default();
        for (bot, bot_owner, chat) in [(scout, owner, scout_chat), (rover, stranger, rover_chat)] {
            let view: BotView = serde_json::from_value(json!({
                "id": bot,
                "owner": bot_owner,
                "name": "Bot",
                "access": BotAccess::OwnerOnly,
                "computer": Id::new(),
                "chat": chat,
            }))
            .unwrap();
            state.bots.insert(bot, view);
            let view: ChatView =
                serde_json::from_value(json!({"id": chat, "owner": bot_owner, "bot": bot}))
                    .unwrap();
            state.chats.insert(chat, view);
        }
        let view: GroupView = serde_json::from_value(json!({
            "id": group,
            "owner": owner,
            "name": "Project",
            "members": [
                {"member": {"kind": "user", "id": member}, "role": "post"},
                {"member": {"kind": "bot", "id": scout}, "role": "post"},
            ],
        }))
        .unwrap();
        state.groups.insert(group, view);
        let view: BoardView = serde_json::from_value(json!({
            "board": board,
            "owner": owner,
            "name": "Launch Board",
            "claimants": [scout],
            "tags": [],
            "created": at(1),
            "standalone": true,
            "members": [
                {"member": {"kind": "user", "id": member}, "role": "post"},
                {"member": {"kind": "bot", "id": scout}, "role": "post"},
            ],
        }))
        .unwrap();
        state.boards.insert(board, view);

        let shared = Id::new();
        let private = Id::new();
        let memo = Id::new();
        let group_people = Id::new();
        let chat_page = Id::new();
        let notes = Id::new();
        let harbor = Id::new();
        let board_private = Id::new();
        let board_people = Id::new();
        let board_shared = Id::new();
        let board_space = Id::new();
        let board_reference = Id::new();
        let board_delivered = Id::new();
        let pages = vec![
            page(
                shared,
                group,
                owner,
                scout,
                "Quarterly Report",
                PageAccess::Group,
                30,
            ),
            page(
                private,
                group,
                owner,
                scout,
                "Private Plan",
                PageAccess::OwnerOnly,
                50,
            ),
            page(
                memo,
                group,
                member,
                scout,
                "Mallory Memo",
                PageAccess::OwnerOnly,
                20,
            ),
            page(
                group_people,
                group,
                owner,
                scout,
                "Group People",
                PageAccess::People {
                    users: vec![member],
                },
                35,
            ),
            page(
                chat_page,
                scout_chat,
                owner,
                scout,
                "Harbor Notes",
                PageAccess::OwnerOnly,
                10,
            ),
            // A deleted Group keeps its rows in the store but no boundary.
            page(
                Id::new(),
                deleted_group,
                owner,
                scout,
                "Lost Notes",
                PageAccess::Space,
                60,
            ),
            // Another Bot's Page, in a Chat nobody here reads with Scout.
            page(
                Id::new(),
                rover_chat,
                stranger,
                rover,
                "Rover Draft",
                PageAccess::Space,
                70,
            ),
            page(
                board_private,
                board,
                owner,
                scout,
                "Board Secret",
                PageAccess::OwnerOnly,
                48,
            ),
            page(
                board_people,
                board,
                owner,
                scout,
                "Board People",
                PageAccess::People {
                    users: vec![member],
                },
                47,
            ),
            page(
                board_shared,
                board,
                owner,
                scout,
                "Board Plan",
                PageAccess::Board,
                46,
            ),
            page(
                board_space,
                board,
                owner,
                scout,
                "Board Space Notes",
                PageAccess::Space,
                45,
            ),
        ];
        let files = vec![
            file(notes, group, "Notes.md", Author::Bot(scout), 25),
            file(harbor, scout_chat, "harbor.png", Author::Bot(scout), 15),
            // A member's own File is not the Bot's.
            file(Id::new(), group, "member.txt", Author::User(member), 5),
            file(Id::new(), deleted_group, "lost.csv", Author::Bot(scout), 65),
            file(Id::new(), rover_chat, "rover.txt", Author::Bot(rover), 75),
            // Scout delivered this one, but cannot read that Chat.
            file(
                Id::new(),
                rover_chat,
                "stranger.txt",
                Author::Bot(scout),
                45,
            ),
            file(
                board_delivered,
                board,
                "Delivered.csv",
                Author::Bot(scout),
                44,
            ),
            // A member's Board reference File is part of the Board Library.
            file(
                board_reference,
                board,
                "Reference.txt",
                Author::User(member),
                43,
            ),
        ];

        Library {
            state,
            scout,
            group,
            board,
            scout_chat,
            owner,
            member,
            pages,
            files,
            shared,
            private,
            memo,
            group_people,
            chat_page,
            notes,
            harbor,
            board_private,
            board_people,
            board_shared,
            board_space,
            board_reference,
            board_delivered,
        }
    }

    /// The scope of a Run working in `chat` for `acting`.
    fn scope_in(space: &Library, chat: Id, acting: Id) -> HistoryScope {
        HistoryScope {
            run: Id::new(),
            chat,
            bot: space.scout,
            acting,
            group: matches!(
                neha_record::state::StateAccess::container_kind(&space.state, chat),
                Some(
                    neha_record::state::ContainerKind::Group
                        | neha_record::state::ContainerKind::Board
                )
            ),
            cutoff: Seq::from_i64(100).unwrap(),
        }
    }

    fn ids(space: &Library, scope: &HistoryScope, call: &LibrarySearchCall) -> Vec<Id> {
        library_entries(&space.state, scope, call, &space.pages, &space.files)
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    #[test]
    fn a_library_search_answers_only_what_the_acting_user_and_the_bot_both_read() {
        let space = library();
        let list = call("", LibraryKind::All, 20);

        // A shared Group shows both members its container-wide Group Page and
        // Scout's File there. Narrowed OwnerOnly/People Pages never enter the
        // shared Run's answer, even when the acting User owns or reads them.
        let mallory_group = ids(&space, &scope_in(&space, space.group, space.member), &list);
        assert_eq!(
            mallory_group,
            vec![space.shared, space.notes],
            "Mallory's shared Group hides her own private Page and every other Conversation"
        );
        assert!(
            !mallory_group.contains(&space.memo),
            "her own OwnerOnly Page never enters the shared Group's answer"
        );
        let ada_group = ids(&space, &scope_in(&space, space.group, space.owner), &list);
        assert_eq!(
            ada_group,
            vec![space.shared, space.notes],
            "Ada's shared Group hides her own and Mallory's narrowed Pages"
        );
        assert!(
            !ada_group.contains(&space.private) && !ada_group.contains(&space.group_people),
            "Ada's OwnerOnly and People Pages never enter the shared Group's answer"
        );
        // Ada's private Chat keeps its OwnerOnly Page and Scout's File; nothing
        // from the shared Group or Board crosses in.
        assert_eq!(
            ids(
                &space,
                &scope_in(&space, space.scout_chat, space.owner),
                &list
            ),
            vec![space.harbor, space.chat_page],
            "a 1:1 Chat keeps its OwnerOnly Page and hides every other Conversation"
        );
        // Another User cannot read Ada's Chat at all.
        assert!(
            ids(
                &space,
                &scope_in(&space, space.scout_chat, space.member),
                &list
            )
            .is_empty()
        );
        // A shared Board shows its container-wide Pages and every File in its
        // scope, including a reference File another member uploaded. Its
        // narrowed OwnerOnly/People Pages stay hidden from both members.
        for acting in [space.owner, space.member] {
            assert_eq!(
                ids(&space, &scope_in(&space, space.board, acting), &list),
                vec![
                    space.board_shared,
                    space.board_space,
                    space.board_delivered,
                    space.board_reference,
                ],
                "a shared Board hides narrowed Pages and includes reference Files"
            );
        }
    }

    #[test]
    fn a_library_search_filters_by_name_kind_and_limit() {
        let space = library();
        let group = scope_in(&space, space.group, space.owner);
        let board = scope_in(&space, space.board, space.owner);
        let chat = scope_in(&space, space.scout_chat, space.owner);

        assert_eq!(
            ids(
                &space,
                &group,
                &call("quarterly report", LibraryKind::All, 10)
            ),
            vec![space.shared],
            "the folded query matches a title across case"
        );
        assert_eq!(
            ids(&space, &chat, &call("HARBOR", LibraryKind::All, 10)),
            vec![space.harbor, space.chat_page],
            "a File name and a Page title both match, newest first"
        );
        assert_eq!(
            ids(&space, &group, &call("HARBOR", LibraryKind::All, 10)),
            Vec::<Id>::new(),
            "a private Chat's Page and File never match in a shared Group"
        );
        assert_eq!(
            ids(&space, &group, &call("", LibraryKind::File, 10)),
            vec![space.notes]
        );
        assert_eq!(
            ids(&space, &group, &call("", LibraryKind::Page, 10)),
            vec![space.shared]
        );
        assert_eq!(
            ids(&space, &group, &call("", LibraryKind::All, 1)),
            vec![space.shared],
            "the limit keeps the newest items"
        );
        assert_eq!(
            ids(&space, &board, &call("", LibraryKind::File, 10)),
            vec![space.board_delivered, space.board_reference],
            "a Board searches its reference Files too"
        );
        assert_eq!(
            ids(&space, &board, &call("", LibraryKind::Page, 10)),
            vec![space.board_shared, space.board_space]
        );
        assert_eq!(
            ids(&space, &board, &call("reference", LibraryKind::All, 10)),
            vec![space.board_reference]
        );
        assert!(
            ids(&space, &board, &call("secret", LibraryKind::All, 10)).is_empty(),
            "a Board's OwnerOnly Page never matches"
        );
        assert_eq!(
            ids(&space, &chat, &call("", LibraryKind::Page, 10)),
            vec![space.chat_page]
        );
        assert!(ids(&space, &board, &call("rover", LibraryKind::All, 10)).is_empty());
    }

    #[test]
    fn a_library_search_entry_names_its_item_and_nothing_else() {
        let space = library();
        let entries = library_entries(
            &space.state,
            &scope_in(&space, space.group, space.owner),
            &call("", LibraryKind::All, 20),
            &space.pages,
            &space.files,
        );
        let value: serde_json::Value = serde_json::from_str(&serialize(&entries).unwrap()).unwrap();
        let rows = value.as_array().unwrap();
        let sorted_keys = |row: &serde_json::Value| -> Vec<String> {
            let mut keys: Vec<String> = row.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };

        assert_eq!(
            sorted_keys(&rows[0]),
            vec![
                "at",
                "chat_id",
                "id",
                "kind",
                "media_type",
                "size",
                "title",
                "version"
            ],
            "a Page row carries its version"
        );
        assert_eq!(rows[0]["kind"], "page");
        assert_eq!(rows[0]["title"], "Quarterly Report");
        assert_eq!(rows[0]["version"], 2);
        assert_eq!(rows[0]["chat_id"], json!(space.group));
        assert_eq!(rows[0]["media_type"], "text/html");
        assert_eq!(
            sorted_keys(&rows[1]),
            vec!["at", "chat_id", "id", "kind", "media_type", "size", "title"],
            "a File row carries no version"
        );
        assert_eq!(rows[1]["kind"], "file");
        assert_eq!(rows[1]["title"], "Notes.md");
        assert_eq!(rows[1]["at"], json!(at(25)));
    }

    #[test]
    fn a_library_search_keeps_a_solo_owners_private_pages_in_their_own_container() {
        let mut space = library();
        let list = call("", LibraryKind::All, 20);

        // Removing Mallory leaves the Group as Ada's solo container: no other
        // human reads it, so the owner's narrowed Pages remain in her answer.
        space
            .state
            .groups
            .get_mut(&space.group)
            .unwrap()
            .members
            .retain(|entry| {
                entry.member != neha::record::GroupMemberRef::User { id: space.member }
            });
        assert_eq!(
            ids(&space, &scope_in(&space, space.group, space.owner), &list),
            vec![space.private, space.group_people, space.shared, space.notes],
            "a solo Group keeps the owner's narrowed Pages"
        );
        assert!(
            ids(&space, &scope_in(&space, space.group, space.member), &list).is_empty(),
            "the removed member fails closed"
        );

        // A solo standalone Board is the owner's private container too.
        space
            .state
            .boards
            .get_mut(&space.board)
            .unwrap()
            .members
            .retain(|entry| {
                entry.member != neha::record::GroupMemberRef::User { id: space.member }
            });
        assert_eq!(
            ids(&space, &scope_in(&space, space.board, space.owner), &list),
            vec![
                space.board_private,
                space.board_people,
                space.board_shared,
                space.board_space,
                space.board_delivered,
                space.board_reference,
            ],
            "a solo Board keeps the owner's narrowed Pages and all its Files"
        );
    }

    #[test]
    fn a_library_search_subagent_inherits_the_runs_conversation_boundary() {
        let mut space = library();
        let run = Id::new();
        let mut view: neha_record::state::RunView = serde_json::from_value(json!({
            "id": run,
            "chat": space.group,
            "bot": space.scout,
            "acting": space.member,
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": neha_record::state::RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.subagent = Some(Id::new());
        view.origin = neha::record::RunOrigin::Subagent;
        space.state.runs.insert(run, view.clone());

        let scope = HistoryScope::for_run(&space.state, run).unwrap();
        assert!(scope.group);
        assert_eq!(scope.chat, space.group);
        assert_eq!(scope.acting, space.member);
        assert_eq!(
            ids(&space, &scope, &call("", LibraryKind::All, 20)),
            vec![space.shared, space.notes],
            "a Subagent in the shared Group stays inside the container boundary"
        );

        let board_run = Id::new();
        view.id = board_run;
        view.chat = space.board;
        view.acting = space.owner;
        view.subagent = Some(Id::new());
        space.state.runs.insert(board_run, view);
        let board_scope = HistoryScope::for_run(&space.state, board_run).unwrap();
        assert!(board_scope.group);
        assert_eq!(board_scope.chat, space.board);
        assert_eq!(
            ids(&space, &board_scope, &call("", LibraryKind::All, 20)),
            vec![
                space.board_shared,
                space.board_space,
                space.board_delivered,
                space.board_reference,
            ],
            "a Subagent in the shared Board sees its reference Files and no narrowed Page"
        );
    }

    #[test]
    fn a_closed_boundary_hides_the_group_items_from_both_sides() {
        let mut space = library();
        let list = call("", LibraryKind::All, 20);

        // The Bot alone loses its Grant: nobody reads the Group's items.
        let group = space.state.groups.get_mut(&space.group).unwrap();
        group
            .members
            .retain(|entry| entry.member != neha::record::GroupMemberRef::Bot { id: space.scout });
        assert!(
            ids(&space, &scope_in(&space, space.group, space.member), &list).is_empty(),
            "a removed Bot reads nothing"
        );
        assert_eq!(
            ids(
                &space,
                &scope_in(&space, space.scout_chat, space.owner),
                &list
            ),
            vec![space.harbor, space.chat_page],
            "Ada's own Chat stays readable without the Group"
        );

        // A deleted Group fails closed even where the acting User owns the
        // Bot's private Page and the Page is shared with the whole Space.
        let mut space = library();
        space.state.groups.remove(&space.group);
        assert!(ids(&space, &scope_in(&space, space.group, space.member), &list).is_empty());
        assert_eq!(
            ids(
                &space,
                &scope_in(&space, space.scout_chat, space.owner),
                &list
            ),
            vec![space.harbor, space.chat_page]
        );
    }
}
