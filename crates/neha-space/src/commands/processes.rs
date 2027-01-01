//! Background-process visibility and control for clients.
//!
//! The Model reaches these processes through the `process_*` tools; a person
//! reaches the same rows through `process_session_*` commands. The privacy rule
//! is deliberately narrower than "who may use the Computer": only the User who
//! authorized a process (and still reads its Conversation) may inspect its
//! terminal. A Computer's owner sees the resource line of another User's
//! process, never its Conversation, label, command, or working directory, and
//! a Space Admin gets neither privilege from being an Admin.

use futures_util::future::BoxFuture;
use neha::clock::ClockExt as _;
use neha::coding_conversation::{
    CodingAgentKind, CodingConversationTurn, CodingTurnStatus, detect_coding_agent_command,
    is_safe_session_id, sanitize_turn_prompt,
};
use neha::coding_transcript::CodingTranscriptSlice;
use neha::computer::CODING_TRANSCRIPT_CAPABILITY;
use neha::id::Id;
use neha::surface::{
    BACKGROUND_PROCESS_LIST_ENDED_LIMIT, BackgroundProcessConversation,
    BackgroundProcessConversationTurn, BackgroundProcessInspect, BackgroundProcessItem,
    BackgroundProcessList, BackgroundProcessListResult, BackgroundProcessScreen,
    BackgroundProcessSnapshot, BackgroundProcessStatus, BackgroundProcessStop,
    BackgroundProcessStopResult, BackgroundProcessStream, BackgroundProcessView,
};

use super::{ApiError, ComputersEnv, Outcome};
use neha::time::Timestamp;
use neha_bot::run::conversation::{
    clear_transient_live_fields, decode_snapshot, fit_turn, scrub_turn, snapshot_json,
};
use neha_bot::run::redaction::Scrubbed;
use neha_record::state::StateAccess as _;
use neha_record_sql::store::background::{
    BackgroundProcessListQuery, BackgroundProcessRow,
    BackgroundProcessStatus as StoredBackgroundProcessStatus,
};

/// The answer for an ended process whose Computer no longer holds its session.
const ENDED_OUTPUT_GONE: &str =
    "this background process has ended and its output is no longer retained";

/// The answer for a Computer that cannot reduce a coding conversation.
const CONVERSATION_UNAVAILABLE: &str =
    "this Computer cannot show this conversation; update its software";

/// Why a running conversation is withheld when its launch rules cannot be named.
const LAUNCH_RULES_WITHHELD: &str =
    "this background process's launch rules are unavailable, so its conversation is withheld";

/// Why a conversation is withheld when its redaction rules cannot be verified.
const REDACTION_RULES_WITHHELD: &str =
    "this background process's redaction rules cannot be verified, so its conversation is withheld";

/// The most earlier turns one stitched conversation carries.
const MAX_HISTORY_TURNS: usize = 20;

/// How far before a turn's start and after its exit a historical slice may
/// reach, absorbing clock and transcript-write skew around the process edges.
const BACKFILL_WINDOW_BEFORE_MS: i64 = 5_000;
const BACKFILL_WINDOW_AFTER_MS: i64 = 10_000;

/// A superseded attempt that ran at most this long and was retried within the
/// next two minutes with the same title or input is a quick failed retry.
const QUICK_RETRY_MAX_DURATION_MS: i64 = 15_000;
const QUICK_RETRY_MAX_GAP_MS: i64 = 120_000;

/// How long a person's stop waits to read the conversation it is ending.
///
/// The Computer answers a conversation peek from its own session record, so a
/// healthy one answers at once. A silent or wedged Computer must not hold the
/// stop: the snapshot is best-effort, while the stop is the action asked for.
const STOP_CONVERSATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Lists the background processes one caller may see.
pub(crate) async fn background_process_list(
    context: &ComputersEnv<'_>,
    account: Id,
    filter: BackgroundProcessList,
) -> Result<Outcome, ApiError> {
    if filter.thread.is_some() && filter.chat.is_none() {
        return Err(ApiError::invalid_argument(
            "a Thread filter also names its Group",
        ));
    }
    if filter.before_started_at.is_some() != filter.before_session.is_some() {
        return Err(ApiError::invalid_argument(
            "before_started_at and before_session travel together",
        ));
    }
    if filter.session.is_some() && filter.before_started_at.is_some() {
        return Err(ApiError::invalid_argument(
            "a session lookup and a history cursor are mutually exclusive",
        ));
    }
    // The window query applies the caller's visibility predicate, so it needs
    // the Computers the caller owns before it runs. A Chat- or Thread-scoped
    // list shows only the caller's own rows, so it names no resource Computer.
    let resource_computers: Vec<Id> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(chat) = filter.chat
            && !state.reads_container(chat, account)
        {
            return Err(ApiError::forbidden("you do not read this Conversation"));
        }
        if filter.chat.is_some() {
            Vec::new()
        } else {
            state
                .computers
                .iter()
                .filter(|(_, computer)| computer.owner == account)
                .map(|(id, _)| *id)
                .collect()
        }
    };
    let window = context
        .core
        .store
        .processes()
        .background_processes_list_window(BackgroundProcessListQuery {
            chat: filter.chat,
            thread: filter.thread,
            computer: filter.computer,
            acting_user: account,
            resource_computers,
            session: filter.session.clone(),
            before: filter
                .before_started_at
                .zip(filter.before_session.clone())
                .map(|(started_at, session)| (started_at.as_microseconds() / 1_000, session)),
            ended_limit: BACKGROUND_PROCESS_LIST_ENDED_LIMIT,
        })
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let has_more_ended = window.has_more_ended;
    let summaries = window.summaries;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let now_ms = Timestamp::now().as_microseconds() / 1_000;
    let mut selected: Vec<(i64, BackgroundProcessItem)> = Vec::new();
    for summary in summaries {
        let row = summary.row;
        let full = row.acting_user_id == account && state.reads_container(row.chat_id, account);
        let computer_owner = state
            .computers
            .get(&row.computer_id)
            .is_some_and(|computer| computer.owner == account);
        let item = if full {
            Some(full_item(
                &row,
                summary.has_conversation_snapshot,
                now_ms,
                account,
                &state,
            ))
        } else if filter.thread.is_none() && filter.chat.is_none() && computer_owner {
            Some(resource_item(&row, account, &state))
        } else {
            None
        };
        if let Some(item) = item {
            selected.push((row.created_at, item));
        }
    }
    selected.sort_by(|(left_at, left), (right_at, right)| {
        let left_exited = left.status == BackgroundProcessStatus::Exited;
        let right_exited = right.status == BackgroundProcessStatus::Exited;
        left_exited
            .cmp(&right_exited)
            .then_with(|| right_at.cmp(left_at))
    });
    let result = BackgroundProcessListResult {
        sessions: selected.into_iter().map(|(_, item)| item).collect(),
        has_more_ended,
        computer_background_limit: filter.computer.and_then(|computer| {
            context
                .computers
                .local_process_managers
                .get(computer)
                .map(|manager| manager.max_background_per_computer())
                .or_else(|| context.computers.links.max_background_processes(computer))
                .or_else(|| {
                    // A process-local Hosted Computer has no daemon link, but
                    // its runtime still uses the default Computer limit.
                    state
                        .computers
                        .get(&computer)
                        .filter(|view| view.kind == "hosted")
                        .and_then(|_| {
                            (!context.computers.links.hosted_workers()).then_some(
                                neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
                            )
                        })
                })
                .and_then(|limit| u32::try_from(limit).ok())
        }),
    };
    Outcome::read(result)
}

/// Reads one process's rendered terminal or raw stream.
pub(crate) async fn background_process_inspect(
    context: &ComputersEnv<'_>,
    account: Id,
    request: BackgroundProcessInspect,
) -> Result<Outcome, ApiError> {
    let row = readable_row(context, account, request.computer, &request.session_id).await?;
    // A pipe session has no terminal to render. Answering it as `Unavailable`
    // would look like a disconnected Computer; the caller named the wrong view
    // for this process, so the refusal names the view that works.
    if request.view == BackgroundProcessView::Screen && !row.pty {
        return Err(ApiError::invalid_argument(
            "this background process has no terminal screen; pass --stream to read its output",
        ));
    }
    if request.view == BackgroundProcessView::Conversation {
        return inspect_conversation(context, account, &row).await;
    }
    let scrubber = inspect_scrubber(context, account, &row).await?;
    let reply = match read_reply(context, &row, request.view).await {
        Ok(reply) => reply,
        Err(InspectError::MissingSession(unavailable)) => {
            // Only an ended row whose Computer no longer holds the session is
            // gone for good; a running row keeps its availability refusal, and
            // every other failure stays what it is.
            if row.status == StoredBackgroundProcessStatus::Exited {
                return Err(ApiError::not_found(ENDED_OUTPUT_GONE));
            }
            return Err(unavailable);
        }
        Err(InspectError::Other(error)) => return Err(error),
    };
    let screen = reply.screen.map(|screen| BackgroundProcessScreen {
        columns: screen.columns,
        rows: screen.rows,
        cursor_row: screen.cursor_row,
        cursor_col: screen.cursor_col,
        content: scrubber.text(&screen.content),
    });
    let stream = match request.view {
        BackgroundProcessView::Screen => None,
        BackgroundProcessView::Stream => Some(BackgroundProcessStream {
            text: scrubber.text(&stream_text(&reply.stdout.text, &reply.stderr.text)),
            stdout_cursor: reply.stdout.cursor,
            next_stdout_cursor: reply.stdout.next_cursor,
            lost_bytes: reply.stdout.lost_bytes + reply.stderr.lost_bytes,
            at_end: reply.stdout.at_end && reply.stderr.at_end,
        }),
        // A conversation read answered above; this arm only keeps the match
        // exhaustive for the compiler.
        BackgroundProcessView::Conversation => None,
    };
    let result = BackgroundProcessSnapshot {
        session_id: row.session_id.clone(),
        computer: row.computer_id,
        bot: row.bot_id,
        status: status(row.status),
        pty: row.pty,
        can_stop: can_stop_row(context, account, &row),
        label: non_empty(row.label.clone()),
        command: non_empty(row.command_summary.clone()),
        cwd: non_empty(row.cwd.clone()),
        started_at: Timestamp::from_microseconds(row.created_at.saturating_mul(1_000)),
        exit_code: row.exit_code,
        screen,
        stream,
        conversation: None,
    };
    Outcome::read(result)
}

/// Reads one coding agent's natural-language conversation.
///
/// The caller already passed `readable_row`, so another User, a Computer's
/// owner, and a Space Admin are refused before any text is read. An ended row
/// answers its stored scrubbed snapshot first and only falls back to its
/// Computer while that Computer still holds the session; a running row reads
/// its Computer live. Every path re-scrubs the text, withholds it when the
/// scrubber cannot be verified, and stitches earlier turns that share the same
/// safe session id inside the caller's own Computer, acting User, Conversation,
/// Bot, and Thread permission domain, and only when each earlier turn ended
/// before the next one started.
async fn inspect_conversation(
    context: &ComputersEnv<'_>,
    account: Id,
    row: &BackgroundProcessRow,
) -> Result<Outcome, ApiError> {
    inspect_conversation_with_source(context, account, row, &ComputerTranscriptSource).await
}

/// Reads one coding agent's natural-language conversation through one
/// transcript-slice source.
///
/// Tests substitute a scripted source to drive the backfill orchestration
/// without a live Computer; production uses [`ComputerTranscriptSource`].
pub(crate) async fn inspect_conversation_with_source(
    context: &ComputersEnv<'_>,
    account: Id,
    row: &BackgroundProcessRow,
    source: &dyn TranscriptSliceSource,
) -> Result<Outcome, ApiError> {
    let kind = row_agent_kind(row).ok_or_else(|| {
        ApiError::invalid_argument("this background process does not run a recognized coding agent")
    })?;
    let exited = row.status == StoredBackgroundProcessStatus::Exited;
    let mut target: Option<CodingConversationTurn> = None;
    let mut target_scrubber: Option<Scrubbed> = None;
    let mut used_snapshot = false;
    if exited
        && let Some(stored) = row
            .conversation_snapshot
            .as_deref()
            .and_then(decode_snapshot)
    {
        let scrubber = resolve_snapshot_scrubber(context, row).await?;
        target = Some(sanitized_snapshot_turn(kind, row, &stored, &scrubber));
        target_scrubber = Some(scrubber);
        used_snapshot = true;
    }
    if target.is_none() {
        let withheld = if exited {
            REDACTION_RULES_WITHHELD
        } else {
            LAUNCH_RULES_WITHHELD
        };
        // A running row withholds before it reads: the Computer must never be
        // asked for text this Space cannot scrub. An ended row asks its
        // Computer first, so "the session is gone" keeps its own answer; the
        // scrubber is still required before one byte reaches the client.
        let scrubber = if exited {
            None
        } else {
            Some(
                inspect_scrubber(context, account, row)
                    .await
                    .map_err(|_| ApiError::redaction_unavailable(withheld))?,
            )
        };
        let turn = match read_conversation_turn(context, row).await {
            Ok(Some(turn)) => turn,
            Ok(None) => return Err(ApiError::unsupported_version(CONVERSATION_UNAVAILABLE)),
            Err(message) if exited && session_no_longer_held(&message) => {
                return Err(ApiError::not_found(ENDED_OUTPUT_GONE));
            }
            Err(message) => return Err(ApiError::unavailable(message)),
        };
        let scrubber = match scrubber {
            Some(scrubber) => scrubber,
            None => inspect_scrubber(context, account, row)
                .await
                .map_err(|_| ApiError::redaction_unavailable(withheld))?,
        };
        let mut turn = scrub_turn(&turn, &scrubber);
        sanitize_turn_prompt(kind, &mut turn, &row.command_summary);
        if exited {
            clear_transient_live_fields(&mut turn);
            // A person's stop is the reason the exit path recorded. The answer
            // the reader gets and the one kept for later must agree with it.
            if context
                .computers
                .processes
                .peek_user_stopped(row.computer_id, &row.session_id)
            {
                turn.status = CodingTurnStatus::Stopped;
                turn.error = None;
            }
        } else {
            turn.status = CodingTurnStatus::Running;
        }
        let turn = fit_turn(turn);
        // Only a finished turn is durable: a turn the Computer still calls
        // running would otherwise answer every later read as running.
        if exited
            && turn.status != CodingTurnStatus::Running
            && let Some(snapshot) = snapshot_json(&turn)
        {
            // The Computer still held the session; keep the scrubbed turn for
            // the reader that arrives after the session is released.
            let _ = context
                .core
                .store
                .processes()
                .set_background_conversation(
                    row.computer_id,
                    row.session_id.clone(),
                    turn.agent_session_id.clone(),
                    Some(snapshot),
                )
                .await;
        }
        target = Some(turn);
        target_scrubber = Some(scrubber);
    }
    let mut target = target.expect("the conversation path resolved a target turn");
    let target_scrubber = target_scrubber.expect("the conversation path resolved a scrubber");
    let effective_agent_session_id = target
        .agent_session_id
        .clone()
        .or_else(|| {
            row.agent_session_id
                .as_deref()
                .map(|session_id| target_scrubber.text(session_id))
        })
        .filter(|session_id| is_safe_session_id(session_id));
    let mut truncated = target.truncated;
    let mut target_row = row.clone();
    let mut history_turns: Vec<(BackgroundProcessRow, CodingConversationTurn)> = Vec::new();
    if let Some(session_id) = effective_agent_session_id.as_deref() {
        let rows = context
            .core
            .store
            .processes()
            .background_processes_for_conversation(
                row.computer_id,
                row.acting_user_id,
                row.chat_id,
                row.bot_id,
                row.thread_id,
                kind.as_str().to_owned(),
                session_id.to_owned(),
                MAX_HISTORY_TURNS + 2,
            )
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?;
        // Two extra rows past the history budget let the chain walk see past
        // the turns it keeps, so a chain that reaches the window's old edge
        // can still tell that an earlier turn was omitted.
        let (mut chain, chain_truncated) =
            stitched_chain(&target_row, kind, rows, MAX_HISTORY_TURNS + 2);
        truncated |= chain_truncated;
        let mut history_scrubber: Option<Scrubbed> = used_snapshot.then(|| target_scrubber.clone());
        if exited {
            let target_needs = used_snapshot && snapshot_needs_backfill(&target);
            let chain_needs = chain.iter().any(|candidate| {
                candidate.session_id != target_row.session_id
                    && candidate
                        .conversation_snapshot
                        .as_deref()
                        .and_then(decode_snapshot)
                        .is_some_and(|mut stored| {
                            sanitize_turn_prompt(kind, &mut stored, &candidate.command_summary);
                            snapshot_needs_backfill(&stored)
                        })
            });
            if (target_needs || chain_needs) && source.available(context, row.computer_id) {
                let snapshot_scrubber = match history_scrubber.as_ref() {
                    Some(scrubber) => scrubber.clone(),
                    None => {
                        let scrubber = resolve_snapshot_scrubber(context, row).await?;
                        history_scrubber = Some(scrubber.clone());
                        scrubber
                    }
                };
                let boundaries = context
                    .core
                    .store
                    .processes()
                    .background_processes_for_chat(row.chat_id)
                    .await
                    .unwrap_or_default();
                let mut source_available = true;
                if target_needs {
                    match backfill_stored_turn(
                        context,
                        account,
                        &target_row,
                        kind,
                        session_id,
                        &target,
                        &boundaries,
                        &snapshot_scrubber,
                        source,
                    )
                    .await
                    {
                        BackfillOutcome::Updated(updated, snapshot) => {
                            target_row.conversation_snapshot = Some(snapshot);
                            target = sanitized_snapshot_turn(
                                kind,
                                &target_row,
                                &updated,
                                &target_scrubber,
                            );
                            truncated |= target.truncated;
                            if let Some(entry) = chain
                                .iter_mut()
                                .find(|candidate| candidate.session_id == target_row.session_id)
                            {
                                *entry = target_row.clone();
                            }
                        }
                        BackfillOutcome::Skipped => {}
                        BackfillOutcome::SourceUnavailable => {
                            source_available = false;
                        }
                    }
                }
                if source_available && chain_needs {
                    for candidate in chain
                        .iter_mut()
                        .filter(|candidate| candidate.session_id != target_row.session_id)
                    {
                        let Some(stored) = candidate
                            .conversation_snapshot
                            .as_deref()
                            .and_then(decode_snapshot)
                        else {
                            continue;
                        };
                        let mut sanitized = scrub_turn(&stored, &snapshot_scrubber);
                        sanitize_turn_prompt(kind, &mut sanitized, &candidate.command_summary);
                        clear_transient_live_fields(&mut sanitized);
                        if !snapshot_needs_backfill(&sanitized) {
                            continue;
                        }
                        match backfill_stored_turn(
                            context,
                            account,
                            candidate,
                            kind,
                            session_id,
                            &sanitized,
                            &boundaries,
                            &snapshot_scrubber,
                            source,
                        )
                        .await
                        {
                            BackfillOutcome::Updated(_updated, snapshot) => {
                                candidate.conversation_snapshot = Some(snapshot);
                            }
                            BackfillOutcome::Skipped => {}
                            BackfillOutcome::SourceUnavailable => break,
                        }
                    }
                }
            }
        }
        let (history, history_truncated) =
            visible_history(&target_row, kind, chain, MAX_HISTORY_TURNS);
        truncated |= history_truncated;
        if !history.is_empty() {
            let history_scrubber = match history_scrubber {
                Some(scrubber) => scrubber,
                None => resolve_snapshot_scrubber(context, row).await?,
            };
            for candidate in history {
                let Some(stored) = candidate
                    .conversation_snapshot
                    .as_deref()
                    .and_then(decode_snapshot)
                else {
                    continue;
                };
                let turn = sanitized_snapshot_turn(kind, &candidate, &stored, &history_scrubber);
                truncated |= turn.truncated;
                history_turns.push((candidate, turn));
            }
        }
    }
    let mut ordered: Vec<(i64, String, BackgroundProcessConversationTurn)> = vec![(
        row.created_at,
        row.session_id.clone(),
        conversation_turn(row, target.clone()),
    )];
    for (candidate, turn) in history_turns {
        ordered.push((
            candidate.created_at,
            candidate.session_id.clone(),
            conversation_turn(&candidate, turn),
        ));
    }
    ordered.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
    let turns: Vec<BackgroundProcessConversationTurn> =
        ordered.into_iter().map(|(_, _, turn)| turn).collect();
    let resume_cmd = effective_agent_session_id
        .as_deref()
        .and_then(|session_id| kind.resume_command(session_id));
    let conversation = BackgroundProcessConversation {
        tool: kind,
        agent_session_id: effective_agent_session_id,
        cwd: non_empty(target_scrubber.text(&row.cwd)),
        // The header names the newest turn's state: opening an earlier turn of
        // a session that has since finished must not report it as running.
        status: turns.last().map_or(target.status, |turn| turn.status),
        resume_cmd,
        truncated,
        turns,
    };
    let result = BackgroundProcessSnapshot {
        session_id: row.session_id.clone(),
        computer: row.computer_id,
        bot: row.bot_id,
        status: status(row.status),
        pty: row.pty,
        can_stop: can_stop_row(context, account, row),
        label: non_empty(row.label.clone()),
        command: non_empty(row.command_summary.clone()),
        cwd: non_empty(target_scrubber.text(&row.cwd)),
        started_at: Timestamp::from_microseconds(row.created_at.saturating_mul(1_000)),
        exit_code: row.exit_code,
        screen: None,
        stream: None,
        conversation: Some(conversation),
    };
    Outcome::read(result)
}

/// Returns the contiguous sequential chain containing the target, in start
/// order, together with whether an older chain turn may sit past the fetched
/// window.
///
/// The store already narrowed the rows to one Computer, acting User,
/// Conversation, Bot, Thread, coding agent, and business session id. The
/// filters here repeat that domain defensively. Rows are ordered by start time
/// and session id, and a row continues the previous one only when the previous
/// row exited with a recorded exit time no later than this row's start:
/// overlapping or unordered rows with the same business session id stay in
/// separate chains instead of being spliced together. Only the contiguous run
/// containing the target is kept; a run that reaches the fetched window's old
/// edge may have more turns beyond it, so it reports truncation even before the
/// history budget cuts it.
fn stitched_chain(
    target: &BackgroundProcessRow,
    kind: CodingAgentKind,
    fetched: Vec<BackgroundProcessRow>,
    window_limit: usize,
) -> (Vec<BackgroundProcessRow>, bool) {
    let fetch_full = fetched.len() >= window_limit;
    let mut candidates: Vec<BackgroundProcessRow> = fetched
        .into_iter()
        .filter(|candidate| candidate.computer_id == target.computer_id)
        .filter(|candidate| candidate.acting_user_id == target.acting_user_id)
        .filter(|candidate| candidate.chat_id == target.chat_id)
        .filter(|candidate| candidate.bot_id == target.bot_id)
        .filter(|candidate| candidate.thread_id == target.thread_id)
        .filter(|candidate| candidate.session_id != target.session_id)
        .filter(|candidate| row_agent_kind(candidate) == Some(kind))
        .filter(|candidate| candidate.conversation_snapshot.is_some())
        .collect();
    candidates.sort_by(|left, right| {
        (left.created_at, &left.session_id).cmp(&(right.created_at, &right.session_id))
    });

    let mut entries: Vec<(BackgroundProcessRow, bool)> =
        candidates.into_iter().map(|row| (row, false)).collect();
    entries.push((target.clone(), true));
    entries.sort_by(|left, right| {
        (left.0.created_at, &left.0.session_id).cmp(&(right.0.created_at, &right.0.session_id))
    });
    let target_index = entries
        .iter()
        .position(|(_, is_target)| *is_target)
        .expect("the target row is in the stitched sequence");
    let mut start = target_index;
    while start > 0 && chain_continues(&entries[start - 1].0, entries[start].0.created_at) {
        start -= 1;
    }
    let mut end = target_index + 1;
    while end < entries.len() && chain_continues(&entries[end - 1].0, entries[end].0.created_at) {
        end += 1;
    }
    let truncated = fetch_full && start == 0;
    let chain = entries
        .into_iter()
        .skip(start)
        .take(end - start)
        .map(|(row, _)| row)
        .collect();
    (chain, truncated)
}

/// Returns the visible earlier turns of one stitched chain in start order.
///
/// Deterministic new records drop superseded turns that proved the transcript
/// recorded no turn. Older Computers keep a fallback for quick superseded
/// retries that produced no reply: a turn that ran at most fifteen seconds and
/// was retried within two minutes with the same title or input is folded out of
/// the stitched history without deleting its row. The target and the newest
/// tail turn stay visible.
fn visible_history(
    target: &BackgroundProcessRow,
    kind: CodingAgentKind,
    chain: Vec<BackgroundProcessRow>,
    window_limit: usize,
) -> (Vec<BackgroundProcessRow>, bool) {
    let last_index = chain.len().saturating_sub(1);
    let mut visible: Vec<BackgroundProcessRow> = Vec::new();
    for (index, candidate) in chain.iter().enumerate() {
        if candidate.session_id == target.session_id {
            continue;
        }
        let Some(stored) = candidate
            .conversation_snapshot
            .as_deref()
            .and_then(decode_snapshot)
        else {
            continue;
        };
        let mut turn = stored;
        sanitize_turn_prompt(kind, &mut turn, &candidate.command_summary);
        let superseded = index < last_index;
        if superseded && turn.no_turn_recorded {
            continue;
        }
        if superseded && is_quick_superseded_retry(candidate, &turn, kind, chain.get(index + 1)) {
            continue;
        }
        visible.push(candidate.clone());
    }
    let mut truncated = false;
    if visible.len() > window_limit {
        truncated = true;
        visible.drain(..visible.len() - window_limit);
    }
    (visible, truncated)
}

/// Whether an older superseded attempt is a quick failed retry that produced
/// no reply and was followed within two minutes by a turn with the same title
/// or input.
fn is_quick_superseded_retry(
    candidate: &BackgroundProcessRow,
    turn: &CodingConversationTurn,
    kind: CodingAgentKind,
    next: Option<&BackgroundProcessRow>,
) -> bool {
    let Some(next) = next else {
        return false;
    };
    let Some(exited_at) = candidate.exited_at else {
        return false;
    };
    if !turn.replies.is_empty() {
        return false;
    }
    let duration = exited_at.saturating_sub(candidate.created_at);
    if !(0..=QUICK_RETRY_MAX_DURATION_MS).contains(&duration) {
        return false;
    }
    let gap = next.created_at.saturating_sub(exited_at);
    if !(0..=QUICK_RETRY_MAX_GAP_MS).contains(&gap) {
        return false;
    }
    let left_label = candidate.label.trim();
    let right_label = next.label.trim();
    if !left_label.is_empty() && left_label == right_label {
        return true;
    }
    let next_turn = next
        .conversation_snapshot
        .as_deref()
        .and_then(decode_snapshot)
        .map(|mut turn| {
            sanitize_turn_prompt(kind, &mut turn, &next.command_summary);
            turn
        });
    let same_text = |left: Option<&str>, right: Option<&str>| matches!((left, right), (Some(a), Some(b)) if !a.trim().is_empty() && a.trim() == b.trim());
    same_text(
        turn.prompt.as_deref(),
        next_turn.as_ref().and_then(|turn| turn.prompt.as_deref()),
    ) || same_text(
        turn.prompt_source.as_deref(),
        next_turn
            .as_ref()
            .and_then(|turn| turn.prompt_source.as_deref()),
    )
}

/// Scrubs one stored snapshot with the current keys, clears any shell
/// expression prompt, drops transient live fields, and fits the budget.
fn sanitized_snapshot_turn(
    kind: CodingAgentKind,
    row: &BackgroundProcessRow,
    stored: &CodingConversationTurn,
    scrubber: &Scrubbed,
) -> CodingConversationTurn {
    let mut turn = scrub_turn(stored, scrubber);
    sanitize_turn_prompt(kind, &mut turn, &row.command_summary);
    clear_transient_live_fields(&mut turn);
    fit_turn(turn)
}

/// Whether one recorded turn can precede the next in a sequential chain.
///
/// The earlier turn must have really exited and must carry the exit instant
/// the Space first observed, and that instant must not be later than the next
/// turn's start.
fn chain_continues(previous: &BackgroundProcessRow, next_created_at: i64) -> bool {
    previous.status == StoredBackgroundProcessStatus::Exited
        && previous
            .exited_at
            .is_some_and(|exited_at| exited_at <= next_created_at)
}

/// Returns the coding agent one background row drives, when any.
fn row_agent_kind(row: &BackgroundProcessRow) -> Option<CodingAgentKind> {
    row.agent_tool
        .as_deref()
        .and_then(CodingAgentKind::parse)
        .or_else(|| detect_coding_agent_command(&row.command_summary))
}

/// One historical transcript slice request for a Space history backfill.
pub(crate) struct BackfillRequest<'a> {
    pub(crate) row: &'a BackgroundProcessRow,
    pub(crate) kind: CodingAgentKind,
    pub(crate) agent_session_id: &'a str,
    pub(crate) started_at: Timestamp,
    pub(crate) ended_at: Timestamp,
}

/// Reads one historical transcript slice for a Space history backfill.
///
/// Production routes a remote daemon over its channel and an in-process
/// Computer through its local runtime; tests substitute a scripted source to
/// drive the orchestration seam without a live Computer.
pub(crate) trait TranscriptSliceSource: Send + Sync {
    fn available(&self, context: &ComputersEnv<'_>, computer: Id) -> bool;
    fn read_slice<'a>(
        &'a self,
        context: &'a ComputersEnv<'_>,
        request: BackfillRequest<'a>,
    ) -> BoxFuture<'a, Option<CodingTranscriptSlice>>;
}

/// The production slice source for one Space context.
pub(crate) struct ComputerTranscriptSource;

impl TranscriptSliceSource for ComputerTranscriptSource {
    fn available(&self, context: &ComputersEnv<'_>, computer: Id) -> bool {
        if in_process_computer(context, computer) {
            return context.computers.local_hosted.is_some();
        }
        context
            .computers
            .links
            .has_capability(computer, CODING_TRANSCRIPT_CAPABILITY)
    }

    fn read_slice<'a>(
        &'a self,
        context: &'a ComputersEnv<'_>,
        request: BackfillRequest<'a>,
    ) -> BoxFuture<'a, Option<CodingTranscriptSlice>> {
        Box::pin(async move {
            let row = request.row;
            if in_process_computer(context, row.computer_id) {
                return read_in_process_transcript_slice(
                    context,
                    row,
                    request.kind,
                    request.agent_session_id,
                    request.started_at,
                    request.ended_at,
                )
                .await;
            }
            let channel = context.computers.links.channel(row.computer_id)?;
            let bot_folder = context.core.state.read().ok().and_then(|state| {
                state
                    .bots
                    .get(&row.bot_id)
                    .and_then(|bot| bot.working_dir.clone())
            });
            channel
                .coding_transcript_slice(
                    &row.bot_id.to_string(),
                    bot_folder,
                    request.kind,
                    request.agent_session_id,
                    request.started_at,
                    request.ended_at,
                )
                .await
        })
    }
}

/// Whether one Computer runs its sandbox in this Space process.
fn in_process_computer(context: &ComputersEnv<'_>, computer: Id) -> bool {
    if context
        .computers
        .local_process_managers
        .get(computer)
        .is_some()
    {
        return true;
    }
    if context.computers.links.hosted_workers() || context.computers.local_hosted.is_none() {
        return false;
    }
    context
        .core
        .state
        .read()
        .ok()
        .and_then(|state| {
            state
                .computers
                .get(&computer)
                .map(|view| view.kind == "hosted")
        })
        .unwrap_or(false)
}

/// Reads one historical slice from an in-process Hosted Computer's runtime.
async fn read_in_process_transcript_slice(
    context: &ComputersEnv<'_>,
    row: &BackgroundProcessRow,
    kind: CodingAgentKind,
    agent_session_id: &str,
    started_at: Timestamp,
    ended_at: Timestamp,
) -> Option<CodingTranscriptSlice> {
    let local = context.computers.local_hosted?;
    let bot = {
        let state = context.core.state.read().ok()?;
        state.bots.get(&row.bot_id).cloned()?
    };
    let workspace = context
        .computers
        .runtime
        .lock()
        .ok()
        .and_then(|runtime| runtime.hosted_workspace(row.computer_id).cloned())
        .unwrap_or_else(|| local.workspace_dir(row.computer_id));
    let bot_dir = local.bot_workspace_dir(row.computer_id, &bot);
    std::fs::create_dir_all(&bot_dir).ok()?;
    let bot_path = bot_dir.to_string_lossy().into_owned();
    let runtime = neha_computer::LocalRuntime::hosted_with_hidden(
        &workspace,
        vec![local.root().to_path_buf()],
    )
    .and_then(|runtime| runtime.with_working_dir(&bot_path))
    .ok()?;
    runtime
        .coding_transcript_slice(kind, agent_session_id, started_at, ended_at)
        .await
        .ok()
}

/// Whether a stored snapshot is an empty or dirty shell that online history
/// backfill may heal.
fn snapshot_needs_backfill(turn: &CodingConversationTurn) -> bool {
    !turn.backfill_attempted
        && !turn.no_turn_recorded
        && (turn.prompt.is_none() || turn.replies.is_empty())
}

/// Computes the bounded historical slice window for one ended row, clipped by
/// the nearest turns of the same business session in the same permission
/// domain and guaranteed never to run backwards.
fn backfill_window(
    row: &BackgroundProcessRow,
    kind: CodingAgentKind,
    session_id: &str,
    boundaries: &[BackgroundProcessRow],
) -> Option<(Timestamp, Timestamp)> {
    let mut same: Vec<&BackgroundProcessRow> = boundaries
        .iter()
        .filter(|candidate| candidate.computer_id == row.computer_id)
        .filter(|candidate| candidate.acting_user_id == row.acting_user_id)
        .filter(|candidate| candidate.chat_id == row.chat_id)
        .filter(|candidate| candidate.bot_id == row.bot_id)
        .filter(|candidate| candidate.thread_id == row.thread_id)
        .filter(|candidate| row_agent_kind(candidate) == Some(kind))
        .filter(|candidate| candidate.agent_session_id.as_deref() == Some(session_id))
        .collect();
    if !same
        .iter()
        .any(|candidate| candidate.session_id == row.session_id)
    {
        same.push(row);
    }
    same.sort_by(|left, right| {
        (left.created_at, &left.session_id).cmp(&(right.created_at, &right.session_id))
    });
    let index = same
        .iter()
        .position(|candidate| candidate.session_id == row.session_id)?;
    let previous = index.checked_sub(1).map(|index| same[index]);
    let next = same.get(index + 1).copied();
    let ended = row.exited_at.unwrap_or(row.updated_at).max(row.created_at);
    let mut start = row.created_at.saturating_sub(BACKFILL_WINDOW_BEFORE_MS);
    let mut end = ended.saturating_add(BACKFILL_WINDOW_AFTER_MS);
    if let Some(previous) = previous
        && let Some(previous_exit) = previous.exited_at
        && previous_exit <= row.created_at
    {
        start = start.max(midpoint_millis(previous_exit, row.created_at));
    }
    if let Some(next) = next
        && ended <= next.created_at
    {
        end = end.min(midpoint_millis(ended, next.created_at));
    }
    if end < start {
        end = start;
    }
    Some((millis_timestamp(start)?, millis_timestamp(end)?))
}

/// Returns the midpoint between two ordered instants, rounding toward the
/// earlier one so adjacent slice windows split without overlapping.
fn midpoint_millis(earlier: i64, later: i64) -> i64 {
    earlier + (later - earlier) / 2
}

/// Which launch-rule scrubber one historical backfill must pass through.
enum BackfillInspect {
    /// The session's launch rules are present and verified: the slice passes
    /// through both this scrubber and the snapshot scrubber.
    Verified(Scrubbed),
    /// The process ended past the output-retention window, so the Space's
    /// normal lifecycle already swept its sealed launch rules: the snapshot
    /// scrubber alone guards the persisted slice.
    Swept,
    /// Launch rules are missing inside their retention window or cannot be
    /// verified: the backfill fails closed without reading or persisting.
    Withheld,
}

/// Resolves the launch-rule scrubber one historical backfill uses.
///
/// Inside `EXITED_BACKGROUND_RETENTION` the sealed launch rules must load and
/// verify exactly as a live read requires. Once a process has been ended for
/// longer than that window the Space has normally deleted the sealed rules;
/// the backfill then falls back to the current-and-historical Vault scrubber
/// alone, which still fails closed when any key cannot be read.
async fn backfill_inspect_scrubber(
    context: &ComputersEnv<'_>,
    account: Id,
    row: &BackgroundProcessRow,
) -> BackfillInspect {
    let launch = match context
        .computers
        .processes
        .launch_secrets(row.computer_id, &row.session_id)
    {
        Some(launch) => Some(launch),
        None => {
            neha_bot::process_events::load_launch_secrets(
                context.secrets.provider_keys,
                row.computer_id,
                &row.session_id,
            )
            .await
        }
    };
    let Some(launch) = launch else {
        let retention = i64::try_from(neha::computer::EXITED_BACKGROUND_RETENTION.as_millis())
            .unwrap_or(i64::MAX);
        let now_ms = Timestamp::now().as_microseconds() / 1_000;
        let swept = row
            .exited_at
            .unwrap_or(row.updated_at)
            .saturating_add(retention)
            <= now_ms;
        return if swept {
            BackfillInspect::Swept
        } else {
            BackfillInspect::Withheld
        };
    };
    match neha_bot::run::redaction::inspect_scrubber(
        context.core.state,
        context.core.store.backend(),
        Some(context.secrets.provider_keys),
        account,
        row.computer_id,
        &launch,
    )
    .await
    {
        Some(scrubber) => BackfillInspect::Verified(scrubber),
        None => BackfillInspect::Withheld,
    }
}

/// What one historical transcript backfill attempt produced.
enum BackfillOutcome {
    /// An authoritative slice was processed and persisted with `backfill_attempted`.
    Updated(CodingConversationTurn, String),
    /// This row was skipped (not a candidate, launch rules withheld, missing
    /// window, or snapshot could not be encoded); the source itself stayed up.
    Skipped,
    /// The Computer is unavailable or failed to answer the slice transport call;
    /// callers should stop issuing further backfill requests for this chain.
    SourceUnavailable,
}

/// Attempts one fail-closed historical transcript backfill for an empty or
/// dirty stored snapshot and persists the scrubbed result with its marker.
///
/// The caller supplies the verified `snapshot_scrubber` for this chain's
/// permission domain so it is resolved once per inspect. A process ended past
/// `EXITED_BACKGROUND_RETENTION` may have lost its sealed launch rules; it
/// falls back to the snapshot scrubber alone, which still fails closed.
#[allow(clippy::too_many_arguments)]
async fn backfill_stored_turn(
    context: &ComputersEnv<'_>,
    account: Id,
    row: &BackgroundProcessRow,
    kind: CodingAgentKind,
    session_id: &str,
    stored: &CodingConversationTurn,
    boundaries: &[BackgroundProcessRow],
    snapshot_scrubber: &Scrubbed,
    source: &dyn TranscriptSliceSource,
) -> BackfillOutcome {
    if row.status != StoredBackgroundProcessStatus::Exited
        || !is_safe_session_id(session_id)
        || !snapshot_needs_backfill(stored)
    {
        return BackfillOutcome::Skipped;
    }
    if !source.available(context, row.computer_id) {
        return BackfillOutcome::SourceUnavailable;
    }
    // Resolve the launch scrubber before asking the Computer for any text: the
    // Computer must never return text this Space cannot scrub. A missing launch
    // rule inside its retention window fails closed without reading.
    let inspect = match backfill_inspect_scrubber(context, account, row).await {
        BackfillInspect::Verified(scrubber) => Some(scrubber),
        BackfillInspect::Swept => None,
        BackfillInspect::Withheld => return BackfillOutcome::Skipped,
    };
    let Some((started_at, ended_at)) = backfill_window(row, kind, session_id, boundaries) else {
        return BackfillOutcome::Skipped;
    };
    let Some(slice) = source
        .read_slice(
            context,
            BackfillRequest {
                row,
                kind,
                agent_session_id: session_id,
                started_at,
                ended_at,
            },
        )
        .await
    else {
        return BackfillOutcome::SourceUnavailable;
    };
    let mut updated = stored.clone();
    updated.agent_session_id = Some(session_id.to_owned());
    updated.backfill_attempted = true;
    if slice.readable {
        if let Some(prompt) = slice.prompt.filter(|prompt| !prompt.trim().is_empty()) {
            updated.prompt = Some(prompt);
            updated.prompt_source = None;
        }
        if !slice.replies.is_empty() {
            updated.replies = slice.replies;
            updated.reply_times = if slice.reply_times.len() == updated.replies.len() {
                slice.reply_times
            } else {
                Vec::new()
            };
        }
        updated.no_turn_recorded =
            slice.no_turn_recorded && updated.prompt.is_none() && updated.replies.is_empty();
        if updated.status == CodingTurnStatus::Completed
            && updated.error.is_none()
            && slice.status == Some(CodingTurnStatus::Failed)
        {
            updated.status = CodingTurnStatus::Failed;
            updated.error = slice.error;
        }
    }
    updated.truncated |= slice.truncated;
    let mut updated = match inspect.as_ref() {
        Some(scrubber) => scrub_turn(&updated, scrubber),
        None => updated,
    };
    sanitize_turn_prompt(kind, &mut updated, &row.command_summary);
    let mut updated = scrub_turn(&updated, snapshot_scrubber);
    clear_transient_live_fields(&mut updated);
    let updated = fit_turn(updated);
    let Some(snapshot) = snapshot_json(&updated) else {
        return BackfillOutcome::Skipped;
    };
    if let Err(error) = context
        .core
        .store
        .processes()
        .set_background_conversation(
            row.computer_id,
            row.session_id.clone(),
            Some(session_id.to_owned()),
            Some(snapshot.clone()),
        )
        .await
    {
        tracing::warn!(
            target: "neha::process",
            event = "process.conversation_write_failed",
            computer = %row.computer_id,
            error = %error,
            "a backfilled coding conversation snapshot could not be recorded"
        );
    }
    BackfillOutcome::Updated(updated, snapshot)
}

/// Resolves the current-key scrubber one stored conversation snapshot needs.
async fn resolve_snapshot_scrubber(
    context: &ComputersEnv<'_>,
    row: &BackgroundProcessRow,
) -> Result<Scrubbed, ApiError> {
    neha_bot::run::redaction::snapshot_scrubber(
        context.core.state,
        context.core.store.backend(),
        Some(context.secrets.provider_keys),
        row.acting_user_id,
        row.bot_id,
        row.computer_id,
    )
    .await
    .ok_or_else(|| ApiError::redaction_unavailable(REDACTION_RULES_WITHHELD))
}

/// Reads one live coding conversation turn from the Computer that holds it.
async fn read_conversation_turn(
    context: &ComputersEnv<'_>,
    row: &BackgroundProcessRow,
) -> Result<Option<CodingConversationTurn>, String> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context
        .computers
        .local_process_managers
        .get(row.computer_id)
    {
        return manager
            .conversation(
                neha_computer::SessionOwner::Background {
                    bot: &bot,
                    owner_key: &row.owner_key,
                },
                &row.session_id,
            )
            .await;
    }
    context
        .computers
        .links
        .conversation(row.computer_id, &bot, &row.owner_key, &row.session_id)
        .await
}

/// Shapes one resolved target turn as the wire turn the snapshot lists.
fn conversation_turn(
    row: &BackgroundProcessRow,
    turn: CodingConversationTurn,
) -> BackgroundProcessConversationTurn {
    BackgroundProcessConversationTurn {
        process_session_id: row.session_id.clone(),
        started_at: millis_timestamp(row.created_at),
        ended_at: row.exited_at.and_then(millis_timestamp),
        status: turn.status,
        exit_code: row.exit_code,
        prompt: turn.prompt,
        prompt_source: turn.prompt_source,
        label: non_empty(row.label.clone()),
        replies: turn.replies,
        reply_times: turn.reply_times,
        live_replies_unavailable: turn.live_replies_unavailable,
        error: turn.error,
    }
}

/// Converts a stored millisecond column into the wire timestamp.
fn millis_timestamp(millis: i64) -> Option<Timestamp> {
    Timestamp::from_microseconds(millis.saturating_mul(1_000))
}

/// Renders one stream answer, keeping stdout and stderr distinguishable.
///
/// Both streams share one budget and one answer, so concatenating them would
/// run a program's last stdout line into its error text. Each stream gets a
/// header when both carry output; a single stream is answered as itself.
fn stream_text(stdout: &str, stderr: &str) -> String {
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("[stdout]\n{stdout}\n[stderr]\n{stderr}"),
        (false, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (true, true) => String::new(),
    }
}

/// Resolves the scrubber one terminal read must pass through.
///
/// The launch rules are the session's own, loaded from this Space's cache or,
/// after a restart, unsealed from its named secret. A session whose rules
/// cannot be named is withheld: the Space cannot prove the output is free of
/// a value the process still holds, so it must not answer the raw text.
async fn inspect_scrubber(
    context: &ComputersEnv<'_>,
    account: Id,
    row: &BackgroundProcessRow,
) -> Result<neha_bot::run::redaction::Scrubbed, ApiError> {
    let launch = match context
        .computers
        .processes
        .launch_secrets(row.computer_id, &row.session_id)
    {
        Some(launch) => launch,
        None => neha_bot::process_events::load_launch_secrets(
            context.secrets.provider_keys,
            row.computer_id,
            &row.session_id,
        )
        .await
        .ok_or_else(|| {
            ApiError::unavailable(
                "this background process's launch rules are unavailable, so its output is withheld",
            )
        })?,
    };
    neha_bot::run::redaction::inspect_scrubber(
        context.core.state,
        context.core.store.backend(),
        Some(context.secrets.provider_keys),
        account,
        row.computer_id,
        &launch,
    )
    .await
    .ok_or_else(|| {
        ApiError::unavailable(
            "this background process's redaction rules cannot be verified, so its output is withheld",
        )
    })
}

/// Reads the live coding conversation one stop is about to end.
///
/// A stop forgets the Computer's session at once, so the exit notice that
/// follows can no longer read a coding agent's conversation. The live turn is
/// therefore read and scrubbed before the stop reaches the Computer, and kept
/// only once the stop was accepted. The read is bounded: a Computer that does
/// not answer loses its snapshot, never the stop.
async fn capture_stopping_conversation(
    context: &ComputersEnv<'_>,
    row: &BackgroundProcessRow,
) -> Option<String> {
    if row.conversation_snapshot.is_some() {
        return None;
    }
    let kind = row_agent_kind(row)?;
    // Resolve the rules before reading: the Computer must never be asked for
    // text this Space cannot scrub.
    let scrubber = inspect_scrubber(context, row.acting_user_id, row)
        .await
        .ok()?;
    let mut turn = context
        .core
        .expiry
        .clock_ref()
        .timeout(
            STOP_CONVERSATION_TIMEOUT,
            read_conversation_turn(context, row),
        )
        .await
        .ok()?
        .ok()??;
    sanitize_turn_prompt(kind, &mut turn, &row.command_summary);
    neha_bot::process_events::captured_snapshot(&turn, Some(&scrubber), true, true)
}

/// Stops one process the caller may stop.
pub(crate) async fn background_process_stop(
    context: &ComputersEnv<'_>,
    account: Id,
    request: BackgroundProcessStop,
) -> Result<Outcome, ApiError> {
    // The per-session terminal gate orders this stop with a reconciled end's
    // transition and wake append: the mark cannot land after a generic wake
    // was already built, and re-reading the row under the gate cannot insert
    // a mark for an exit another path just recorded.
    let _gate = context
        .computers
        .processes
        .terminal_gate(request.computer, &request.session_id)
        .await;
    let row = context
        .core
        .store
        .processes()
        .background_process(request.computer, request.session_id.clone())
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("this background process is not recorded"))?;
    if !can_stop_row(context, account, &row) {
        return Err(ApiError::forbidden(
            "you may not stop this background process",
        ));
    }
    if row.status == StoredBackgroundProcessStatus::Running {
        // The Computer forgets a stopped session immediately, so the exit
        // path's capture finds nothing left to read. Keep the live turn here,
        // and store it only when the stop was accepted.
        let stopped_snapshot = capture_stopping_conversation(context, &row).await;
        // Mark the stop before the Computer hears it: an in-process Computer
        // reports the session's end synchronously, and that wake must already
        // see why the process ended. Concurrent stops share this mark; a
        // failure rolls it back only when no attempt remains or succeeded.
        context
            .computers
            .processes
            .mark_user_stopped(row.computer_id, &row.session_id);
        if let Err(error) = stop_row(context, &row) {
            context
                .computers
                .processes
                .finish_user_stop(row.computer_id, &row.session_id, false);
            return Err(error);
        }
        context
            .computers
            .processes
            .finish_user_stop(row.computer_id, &row.session_id, true);
        if let Some(snapshot) = stopped_snapshot {
            let agent_session_id =
                decode_snapshot(&snapshot).and_then(|stored| stored.agent_session_id);
            if let Err(error) = context
                .core
                .store
                .processes()
                .set_background_conversation(
                    row.computer_id,
                    row.session_id.clone(),
                    agent_session_id,
                    Some(snapshot),
                )
                .await
            {
                tracing::warn!(
                    target: "neha::process",
                    event = "process.conversation_write_failed",
                    computer = %row.computer_id,
                    error = %error,
                    "a stopped coding agent's conversation snapshot could not be recorded"
                );
            }
        }
    }
    context
        .computers
        .links
        .notify_background_changed(row.computer_id, Some(row.acting_user_id));
    let result = BackgroundProcessStopResult {
        session_id: row.session_id,
        stopped: true,
    };
    Outcome::read(result)
}

/// Loads one row the caller may inspect.
async fn readable_row(
    context: &ComputersEnv<'_>,
    account: Id,
    computer: Id,
    session: &str,
) -> Result<BackgroundProcessRow, ApiError> {
    let row = context
        .core
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("this background process is not recorded"))?;
    let readable = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        row.acting_user_id == account && state.reads_container(row.chat_id, account)
    };
    if !readable {
        return Err(ApiError::forbidden(
            "only the User who authorized this process may read its output",
        ));
    }
    Ok(row)
}

/// Whether the caller may inspect a listed row.
fn can_inspect_row(
    row: &BackgroundProcessRow,
    account: Id,
    state: &neha_record::state::State,
) -> bool {
    row.acting_user_id == account && state.reads_container(row.chat_id, account)
}

/// Whether the caller may stop a row.
///
/// The authorization follows the same three paths the plan names: the User who
/// authorized it keeps control even after their Bot access is withdrawn, the
/// Computer's owner controls its resources, and a Bot's owner may clean up a
/// process whose author no longer has access. A Space Admin gets no path.
fn can_stop_row(context: &ComputersEnv<'_>, account: Id, row: &BackgroundProcessRow) -> bool {
    if row.acting_user_id == account {
        return true;
    }
    let Ok(state) = context.core.state.read() else {
        return false;
    };
    if state
        .computers
        .get(&row.computer_id)
        .is_some_and(|computer| computer.owner == account)
    {
        return true;
    }
    state.bots.get(&row.bot_id).is_some_and(|bot| {
        bot.owner == account && !bot.access.allows(bot.owner, row.acting_user_id)
    })
}

/// Whether a coding process row currently has a readable conversation.
///
/// Running coding processes and exited processes that already captured a
/// scrubbed snapshot are always readable. An exited process without a snapshot
/// stays readable only during the Computer's post-exit output retention window
/// (when a live read or reconnect backfill can still capture it); once that
/// window passes, `Some(false)` tells clients not to advertise a dead entry.
fn conversation_available_for(
    row: &BackgroundProcessRow,
    agent_tool: Option<CodingAgentKind>,
    has_conversation_snapshot: bool,
    now_ms: i64,
) -> Option<bool> {
    agent_tool?;
    if row.status == StoredBackgroundProcessStatus::Running || has_conversation_snapshot {
        return Some(true);
    }
    let output_retention =
        i64::try_from(neha::computer::EXITED_BACKGROUND_RETENTION.as_millis()).unwrap_or(i64::MAX);
    let within_retention = row
        .exited_at
        .or(Some(row.updated_at))
        .is_some_and(|exited| exited.saturating_add(output_retention) > now_ms);
    Some(within_retention)
}

/// Builds the full item for a row the caller may inspect.
fn full_item(
    row: &BackgroundProcessRow,
    has_conversation_snapshot: bool,
    now_ms: i64,
    account: Id,
    state: &neha_record::state::State,
) -> BackgroundProcessItem {
    let agent_tool = row_agent_kind(row);
    let agent_session_id = row
        .agent_session_id
        .as_deref()
        .filter(|session_id| is_safe_session_id(session_id))
        .map(str::to_owned);
    let conversation_available =
        conversation_available_for(row, agent_tool, has_conversation_snapshot, now_ms);
    BackgroundProcessItem {
        session_id: row.session_id.clone(),
        computer: row.computer_id,
        bot: row.bot_id,
        bot_name: state.bots.get(&row.bot_id).map(|bot| bot.name.clone()),
        conversation_name: state.conversation_name(row.chat_id),
        status: status(row.status),
        started_at: Timestamp::from_microseconds(row.created_at.saturating_mul(1_000)),
        exit_code: row.exit_code,
        can_inspect: true,
        can_stop: can_inspect_row(row, account, state) || stop_by_ownership(state, account, row),
        chat: Some(row.chat_id),
        thread: row.thread_id,
        label: non_empty(row.label.clone()),
        command: non_empty(row.command_summary.clone()),
        cwd: non_empty(row.cwd.clone()),
        pty: Some(row.pty),
        watch_armed: Some(row.watch_id.is_some()),
        notify_on_exit: Some(row.notify_on_exit),
        agent_tool,
        agent_session_id,
        origin_message: Some(row.origin_message_id),
        ended_at: row
            .exited_at
            .filter(|_| row.status == StoredBackgroundProcessStatus::Exited)
            .and_then(millis_timestamp),
        conversation_available,
    }
}

/// Builds the redacted resource item a Computer's owner sees for another
/// User's process.
fn resource_item(
    row: &BackgroundProcessRow,
    account: Id,
    state: &neha_record::state::State,
) -> BackgroundProcessItem {
    BackgroundProcessItem {
        session_id: row.session_id.clone(),
        computer: row.computer_id,
        bot: row.bot_id,
        bot_name: state.bots.get(&row.bot_id).map(|bot| bot.name.clone()),
        conversation_name: None,
        status: status(row.status),
        started_at: Timestamp::from_microseconds(row.created_at.saturating_mul(1_000)),
        exit_code: row.exit_code,
        can_inspect: false,
        can_stop: stop_by_ownership(state, account, row),
        chat: None,
        thread: None,
        label: None,
        command: None,
        cwd: None,
        pty: None,
        watch_armed: None,
        notify_on_exit: None,
        agent_tool: None,
        agent_session_id: None,
        origin_message: None,
        ended_at: None,
        conversation_available: None,
    }
}

/// Computer ownership and withdrawn Bot-access stop authority, without the
/// inspect rule.
fn stop_by_ownership(
    state: &neha_record::state::State,
    account: Id,
    row: &BackgroundProcessRow,
) -> bool {
    state
        .computers
        .get(&row.computer_id)
        .is_some_and(|computer| computer.owner == account)
        || state.bots.get(&row.bot_id).is_some_and(|bot| {
            bot.owner == account && !bot.access.allows(bot.owner, row.acting_user_id)
        })
}

fn status(status: StoredBackgroundProcessStatus) -> BackgroundProcessStatus {
    match status {
        StoredBackgroundProcessStatus::Running => BackgroundProcessStatus::Running,
        StoredBackgroundProcessStatus::Exited => BackgroundProcessStatus::Exited,
    }
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// Why one inspect could not read a row from its Computer.
enum InspectError {
    /// The Computer said it does not hold the session: the manager refused a
    /// `peek` with its no-session message, or a remote Computer answered
    /// `Answer::Failed` with it. Carries the ordinary availability refusal so
    /// a running row keeps its existing answer.
    MissingSession(ApiError),
    /// Any other refusal, already shaped for the client.
    Other(ApiError),
}

/// Whether one Computer refusal says it does not hold the session any more.
///
/// Only the manager's two no-session messages mean the session is gone. An
/// owner mismatch, a disconnected link, a stale protocol version, and
/// unreadable launch rules are availability or authority problems instead.
fn session_no_longer_held(message: &str) -> bool {
    message.contains("this Computer has no session ")
        || message.contains("this Computer has no such session")
}

/// Reads one row from its Computer and parses the process answer.
async fn read_reply(
    context: &ComputersEnv<'_>,
    row: &BackgroundProcessRow,
    view: BackgroundProcessView,
) -> Result<neha_computer::ProcessReply, InspectError> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context
        .computers
        .local_process_managers
        .get(row.computer_id)
    {
        return manager
            .peek(
                neha_computer::SessionOwner::Background {
                    bot: &bot,
                    owner_key: &row.owner_key,
                },
                &row.session_id,
                process_view(view),
            )
            .await
            .map_err(|message| {
                let missing = session_no_longer_held(&message);
                let unavailable = ApiError::unavailable(message);
                if missing {
                    InspectError::MissingSession(unavailable)
                } else {
                    InspectError::Other(unavailable)
                }
            });
    }
    let link =
        live_link(context, row.computer_id, "read its output").map_err(InspectError::Other)?;
    let answer = link
        .peek_process(&bot, &row.session_id, &row.owner_key, process_view(view))
        .await;
    let reply = match answer {
        crate::computer_link::Answer::Failed(message) if session_no_longer_held(&message) => {
            return Err(InspectError::MissingSession(computer_refused(
                "read the process output",
                &message,
            )));
        }
        answer => answer_result(answer, "read the process output").map_err(InspectError::Other)?,
    };
    serde_json::from_str(&reply.output.text).map_err(|error| {
        InspectError::Other(ApiError::internal(format!(
            "the Computer answered an invalid process: {error}"
        )))
    })
}

/// Stops one row on its Computer.
fn stop_row(context: &ComputersEnv<'_>, row: &BackgroundProcessRow) -> Result<(), ApiError> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context.computers.processes.manager_if_any(row.computer_id) {
        manager.stop_scope(&bot, Some(&row.owner_key), Some(&row.session_id));
        return Ok(());
    }
    let link = live_link(context, row.computer_id, "stop it")?;
    if !link.stop_process_scope(&bot, Some(&row.owner_key), Some(&row.session_id)) {
        return Err(ApiError::unavailable(
            "this Computer is disconnected; its process cannot be stopped right now",
        ));
    }
    Ok(())
}

fn live_link<'a>(
    context: &'a ComputersEnv<'_>,
    computer: Id,
    verb: &str,
) -> Result<crate::computer_channel::ComputerChannel<'a>, ApiError> {
    let Some(link) = context.computers.links.channel(computer) else {
        return Err(ApiError::unavailable(format!(
            "this Computer is disconnected; it cannot {verb} right now"
        )));
    };
    Ok(link)
}

fn process_view(view: BackgroundProcessView) -> neha_computer::ProcessReadView {
    match view {
        BackgroundProcessView::Stream => neha_computer::ProcessReadView::Stream,
        BackgroundProcessView::Screen => neha_computer::ProcessReadView::Screen,
        BackgroundProcessView::Conversation => neha_computer::ProcessReadView::Conversation,
    }
}

/// Shapes one Computer's own refusal as an availability answer.
fn computer_refused(verb: &str, message: &str) -> ApiError {
    ApiError::unavailable(format!("the Computer could not {verb}: {message}"))
}

/// Turns a channel answer into a successful action result.
fn answer_result(
    answer: crate::computer_link::Answer,
    verb: &str,
) -> Result<neha_computer::ActionResult, ApiError> {
    match answer {
        crate::computer_link::Answer::ActionResult { result, .. }
            if result.status == neha_computer::ActionStatus::Succeeded =>
        {
            Ok(result)
        }
        crate::computer_link::Answer::ActionResult { result, .. } => Err(ApiError::unavailable(
            format!("the Computer could not {verb}: {}", result.output.text),
        )),
        crate::computer_link::Answer::Failed(message) => Err(computer_refused(verb, &message)),
        crate::computer_link::Answer::Gone(message) => Err(ApiError::unavailable(format!(
            "the Computer disconnected before it could {verb}: {message}"
        ))),
        crate::computer_link::Answer::Bytes(_) => Err(ApiError::internal(
            "the Computer answered a process request with file bytes",
        )),
        crate::computer_link::Answer::DocumentResult { .. } => Err(ApiError::internal(
            "the Computer answered a process request with a document result",
        )),
        crate::computer_link::Answer::ScreenGeometryApplied { .. } => Err(ApiError::internal(
            "the Computer answered a process request with a screen size answer",
        )),
        crate::computer_link::Answer::WorkspaceUpdated { .. } => Err(ApiError::internal(
            "the Computer answered a process request with a working directory answer",
        )),
        crate::computer_link::Answer::MaxBackgroundProcessesUpdated { .. } => {
            Err(ApiError::internal(
                "the Computer answered a process request with a background process limit answer",
            ))
        }
        crate::computer_link::Answer::McpTools { .. }
        | crate::computer_link::Answer::McpResult { .. }
        | crate::computer_link::Answer::McpConfig { .. } => Err(ApiError::internal(
            "the Computer answered a process request with a Computer MCP answer",
        )),
    }
}
