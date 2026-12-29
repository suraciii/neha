//! Background-process visibility and control for clients.
//!
//! The Model reaches these processes through the `process_*` tools; a person
//! reaches the same rows through `process_session_*` commands. The privacy rule
//! is deliberately narrower than "who may use the Computer": only the User who
//! authorized a process (and still reads its Conversation) may inspect its
//! terminal. A Computer's owner sees the resource line of another User's
//! process, never its Conversation, label, command, or working directory, and
//! a Space Admin gets neither privilege from being an Admin.

use neha::coding_conversation::{
    CodingAgentKind, CodingConversationTurn, CodingTurnStatus, detect_coding_agent_command,
    is_safe_session_id,
};
use neha::id::Id;
use neha::surface::{
    BackgroundProcessConversation, BackgroundProcessConversationTurn, BackgroundProcessInspect,
    BackgroundProcessItem, BackgroundProcessList, BackgroundProcessListResult,
    BackgroundProcessScreen, BackgroundProcessSnapshot, BackgroundProcessStatus,
    BackgroundProcessStop, BackgroundProcessStopResult, BackgroundProcessStream,
    BackgroundProcessView,
};

use super::{ApiError, CommandContext, Outcome};
use neha::time::Timestamp;
use neha_bot::run::conversation::{
    clear_transient_live_fields, decode_snapshot, fit_turn, scrub_turn, snapshot_json,
};
use neha_bot::run::redaction::Scrubbed;
use neha_record::state::StateAccess as _;
use neha_record_sql::store::background::{
    BackgroundProcessRow, BackgroundProcessStatus as StoredBackgroundProcessStatus,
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

/// How long a person's stop waits to read the conversation it is ending.
///
/// The Computer answers a conversation peek from its own session record, so a
/// healthy one answers at once. A silent or wedged Computer must not hold the
/// stop: the snapshot is best-effort, while the stop is the action asked for.
const STOP_CONVERSATION_TIMEOUT: std::time::Duration = if cfg!(any(test, feature = "test-support"))
{
    std::time::Duration::from_millis(250)
} else {
    std::time::Duration::from_secs(3)
};

/// Lists the background processes one caller may see.
pub(crate) async fn background_process_list(
    context: &CommandContext<'_>,
    account: Id,
    filter: BackgroundProcessList,
) -> Result<Outcome, ApiError> {
    let summaries = context
        .store()
        .background_processes_all_summaries()
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let state = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if filter.thread.is_some() && filter.chat.is_none() {
        return Err(ApiError::invalid_argument(
            "a Thread filter also names its Group",
        ));
    }
    if let Some(chat) = filter.chat
        && !state.reads_container(chat, account)
    {
        return Err(ApiError::forbidden("you do not read this Conversation"));
    }
    let now_ms = Timestamp::now().as_microseconds() / 1_000;
    let mut selected: Vec<(i64, BackgroundProcessItem)> = Vec::new();
    for summary in summaries {
        let row = summary.row;
        if let Some(chat) = filter.chat
            && row.chat_id != chat
        {
            continue;
        }
        if let Some(thread) = filter.thread
            && row.thread_id != Some(thread)
        {
            continue;
        }
        if let Some(computer) = filter.computer
            && row.computer_id != computer
        {
            continue;
        }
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
    };
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Reads one process's rendered terminal or raw stream.
pub(crate) async fn background_process_inspect(
    context: &CommandContext<'_>,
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
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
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
    context: &CommandContext<'_>,
    account: Id,
    row: &BackgroundProcessRow,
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
        let mut turn = scrub_turn(&stored, &scrubber);
        clear_transient_live_fields(&mut turn);
        target = Some(fit_turn(turn));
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
        if exited {
            clear_transient_live_fields(&mut turn);
            // A person's stop is the reason the exit path recorded. The answer
            // the reader gets and the one kept for later must agree with it.
            if context
                .processes()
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
                .store()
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
    let target = target.expect("the conversation path resolved a target turn");
    let scrubber = target_scrubber.expect("the conversation path resolved a scrubber");
    let effective_agent_session_id = target
        .agent_session_id
        .clone()
        .or_else(|| {
            row.agent_session_id
                .as_deref()
                .map(|session_id| scrubber.text(session_id))
        })
        .filter(|session_id| is_safe_session_id(session_id));
    let mut truncated = target.truncated;
    let mut ordered: Vec<(i64, String, BackgroundProcessConversationTurn)> = vec![(
        row.created_at,
        row.session_id.clone(),
        conversation_turn(row, target.clone()),
    )];
    if let Some(session_id) = effective_agent_session_id.as_deref() {
        let rows = context
            .store()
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
        let (history, overflow) = stitched_history(row, kind, rows, MAX_HISTORY_TURNS + 2);
        truncated |= overflow;
        if !history.is_empty() {
            let history_scrubber = if used_snapshot {
                scrubber.clone()
            } else {
                resolve_snapshot_scrubber(context, row).await?
            };
            for candidate in history {
                let Some(stored) = candidate
                    .conversation_snapshot
                    .as_deref()
                    .and_then(decode_snapshot)
                else {
                    continue;
                };
                let mut turn = scrub_turn(&stored, &history_scrubber);
                clear_transient_live_fields(&mut turn);
                let turn = fit_turn(turn);
                truncated |= turn.truncated;
                ordered.push((
                    candidate.created_at,
                    candidate.session_id.clone(),
                    BackgroundProcessConversationTurn {
                        process_session_id: candidate.session_id.clone(),
                        started_at: millis_timestamp(candidate.created_at),
                        ended_at: candidate.exited_at.and_then(millis_timestamp),
                        status: turn.status,
                        exit_code: candidate.exit_code,
                        prompt: turn.prompt,
                        prompt_source: turn.prompt_source,
                        replies: turn.replies,
                        live_status: None,
                        activity_count: 0,
                        unstructured_output: false,
                        last_activity_at: None,
                        error: turn.error,
                    },
                ));
            }
        }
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
        cwd: non_empty(scrubber.text(&row.cwd)),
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
        cwd: non_empty(scrubber.text(&row.cwd)),
        started_at: Timestamp::from_microseconds(row.created_at.saturating_mul(1_000)),
        exit_code: row.exit_code,
        screen: None,
        stream: None,
        conversation: Some(conversation),
    };
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns the other turns of the target's sequential chain, in start order.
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
fn stitched_history(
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

    struct Stitch<'a> {
        created_at: i64,
        session_id: &'a str,
        row: &'a BackgroundProcessRow,
        is_target: bool,
    }
    let mut entries: Vec<Stitch<'_>> = candidates
        .iter()
        .map(|row| Stitch {
            created_at: row.created_at,
            session_id: row.session_id.as_str(),
            row,
            is_target: false,
        })
        .collect();
    entries.push(Stitch {
        created_at: target.created_at,
        session_id: target.session_id.as_str(),
        row: target,
        is_target: true,
    });
    entries.sort_by(|left, right| {
        (left.created_at, left.session_id).cmp(&(right.created_at, right.session_id))
    });
    let target_index = entries
        .iter()
        .position(|entry| entry.is_target)
        .expect("the target row is in the stitched sequence");
    let mut start = target_index;
    while start > 0 && chain_continues(entries[start - 1].row, entries[start].created_at) {
        start -= 1;
    }
    let mut end = target_index + 1;
    while end < entries.len() && chain_continues(entries[end - 1].row, entries[end].created_at) {
        end += 1;
    }
    let mut truncated = fetch_full && start == 0;
    let last_index = end - 1;
    let mut chain: Vec<BackgroundProcessRow> = entries[start..end]
        .iter()
        .enumerate()
        .filter(|(offset, entry)| {
            if entry.is_target {
                return false;
            }
            // Drop superseded failed retries that never produced an agent reply
            // (such as immediate CLI flag errors retried seconds later in the
            // same session), while keeping the target and the newest tail turn.
            let superseded = start + offset < last_index;
            !(superseded && is_empty_failed_snapshot(entry.row))
        })
        .map(|(_, entry)| entry.row.clone())
        .collect();
    if chain.len() > MAX_HISTORY_TURNS {
        truncated = true;
        chain.drain(..chain.len() - MAX_HISTORY_TURNS);
    }
    (chain, truncated)
}

/// Whether a stored snapshot records a failed attempt that never produced any
/// agent replies.
fn is_empty_failed_snapshot(row: &BackgroundProcessRow) -> bool {
    row.conversation_snapshot
        .as_deref()
        .and_then(decode_snapshot)
        .is_some_and(|turn| {
            turn.status == neha::coding_conversation::CodingTurnStatus::Failed
                && turn.replies.is_empty()
        })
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

/// Resolves the current-key scrubber one stored conversation snapshot needs.
async fn resolve_snapshot_scrubber(
    context: &CommandContext<'_>,
    row: &BackgroundProcessRow,
) -> Result<Scrubbed, ApiError> {
    neha_bot::run::redaction::snapshot_scrubber(
        context.state(),
        context.store().backend(),
        Some(context.secrets()),
        row.acting_user_id,
        row.bot_id,
        row.computer_id,
    )
    .await
    .ok_or_else(|| ApiError::redaction_unavailable(REDACTION_RULES_WITHHELD))
}

/// Reads one live coding conversation turn from the Computer that holds it.
async fn read_conversation_turn(
    context: &CommandContext<'_>,
    row: &BackgroundProcessRow,
) -> Result<Option<CodingConversationTurn>, String> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context.local_process_managers().get(row.computer_id) {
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
        .links()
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
        replies: turn.replies,
        live_status: turn.live_status,
        activity_count: turn.activity_count,
        unstructured_output: turn.unstructured_output,
        last_activity_at: turn.last_activity_at,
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
    context: &CommandContext<'_>,
    account: Id,
    row: &BackgroundProcessRow,
) -> Result<neha_bot::run::redaction::Scrubbed, ApiError> {
    let launch = match context
        .processes()
        .launch_secrets(row.computer_id, &row.session_id)
    {
        Some(launch) => launch,
        None => neha_bot::process_events::load_launch_secrets(
            context.secrets(),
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
        context.state(),
        context.store().backend(),
        Some(context.secrets()),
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
    context: &CommandContext<'_>,
    row: &BackgroundProcessRow,
) -> Option<String> {
    if row.conversation_snapshot.is_some() || row_agent_kind(row).is_none() {
        return None;
    }
    // Resolve the rules before reading: the Computer must never be asked for
    // text this Space cannot scrub.
    let scrubber = inspect_scrubber(context, row.acting_user_id, row)
        .await
        .ok()?;
    let turn = tokio::time::timeout(
        STOP_CONVERSATION_TIMEOUT,
        read_conversation_turn(context, row),
    )
    .await
    .ok()?
    .ok()??;
    neha_bot::process_events::captured_snapshot(&turn, Some(&scrubber), true, true)
}

/// Stops one process the caller may stop.
pub(crate) async fn background_process_stop(
    context: &CommandContext<'_>,
    account: Id,
    request: BackgroundProcessStop,
) -> Result<Outcome, ApiError> {
    // The per-session terminal gate orders this stop with a reconciled end's
    // transition and wake append: the mark cannot land after a generic wake
    // was already built, and re-reading the row under the gate cannot insert
    // a mark for an exit another path just recorded.
    let _gate = context
        .processes()
        .terminal_gate(request.computer, &request.session_id)
        .await;
    let row = context
        .store()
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
            .processes()
            .mark_user_stopped(row.computer_id, &row.session_id);
        if let Err(error) = stop_row(context, &row) {
            context
                .processes()
                .finish_user_stop(row.computer_id, &row.session_id, false);
            return Err(error);
        }
        context
            .processes()
            .finish_user_stop(row.computer_id, &row.session_id, true);
        if let Some(snapshot) = stopped_snapshot {
            let agent_session_id =
                decode_snapshot(&snapshot).and_then(|stored| stored.agent_session_id);
            if let Err(error) = context
                .store()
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
        .links()
        .notify_background_changed(row.computer_id, Some(row.acting_user_id));
    let result = BackgroundProcessStopResult {
        session_id: row.session_id,
        stopped: true,
    };
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Loads one row the caller may inspect.
async fn readable_row(
    context: &CommandContext<'_>,
    account: Id,
    computer: Id,
    session: &str,
) -> Result<BackgroundProcessRow, ApiError> {
    let row = context
        .store()
        .background_process(computer, session.to_owned())
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("this background process is not recorded"))?;
    let readable = {
        let state = context
            .state()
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
fn can_stop_row(context: &CommandContext<'_>, account: Id, row: &BackgroundProcessRow) -> bool {
    if row.acting_user_id == account {
        return true;
    }
    let Ok(state) = context.state().read() else {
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
    context: &CommandContext<'_>,
    row: &BackgroundProcessRow,
    view: BackgroundProcessView,
) -> Result<neha_computer::ProcessReply, InspectError> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context.local_process_managers().get(row.computer_id) {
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
    let id = context.links().next_id();
    let answer = link
        .request(
            id,
            neha_computer::HostFrame::ProcessPeek {
                id,
                bot,
                session: row.session_id.clone(),
                owner_key: row.owner_key.clone(),
                view: process_view(view),
            },
        )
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
fn stop_row(context: &CommandContext<'_>, row: &BackgroundProcessRow) -> Result<(), ApiError> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context.processes().manager_if_any(row.computer_id) {
        manager.stop_scope(&bot, Some(&row.owner_key), Some(&row.session_id));
        return Ok(());
    }
    let link = live_link(context, row.computer_id, "stop it")?;
    let sent = link.notify_reliably(neha_computer::HostFrame::ProcessStopScope {
        bot,
        owner_key: Some(row.owner_key.clone()),
        session: Some(row.session_id.clone()),
    });
    if !sent {
        return Err(ApiError::unavailable(
            "this Computer is disconnected; its process cannot be stopped right now",
        ));
    }
    Ok(())
}

fn live_link(
    context: &CommandContext<'_>,
    computer: Id,
    verb: &str,
) -> Result<std::sync::Arc<crate::computer_link::ComputerLink>, ApiError> {
    let Some(link) = context.links().link(computer) else {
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
        crate::computer_link::Answer::McpTools { .. }
        | crate::computer_link::Answer::McpResult { .. }
        | crate::computer_link::Answer::McpConfig { .. } => Err(ApiError::internal(
            "the Computer answered a process request with a Computer MCP answer",
        )),
    }
}
