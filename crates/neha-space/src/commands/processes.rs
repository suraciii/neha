//! Background-process visibility and control for clients.
//!
//! The Model reaches these processes through the `process_*` tools; a person
//! reaches the same rows through `process_session_*` commands. The privacy rule
//! is deliberately narrower than "who may use the Computer": only the User who
//! authorized a process (and still reads its Conversation) may inspect its
//! terminal. A Computer's owner sees the resource line of another User's
//! process, never its Conversation, label, command, or working directory, and
//! a Space Admin gets neither privilege from being an Admin.

use neha::id::Id;
use neha::surface::{
    ProcessSessionInspect, ProcessSessionItem, ProcessSessionList, ProcessSessionListResult,
    ProcessSessionScreen, ProcessSessionSnapshot, ProcessSessionStatus, ProcessSessionStop,
    ProcessSessionStopResult, ProcessSessionStream, ProcessSessionView,
};

use super::{ApiError, CommandContext, Outcome};
use neha::time::Timestamp;
use neha_record::state::StateAccess as _;
use neha_record_sql::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

/// The answer for an ended process whose Computer no longer holds its session.
const ENDED_OUTPUT_GONE: &str =
    "this background process has ended and its output is no longer retained";

/// Lists the background processes one caller may see.
pub(crate) async fn process_session_list(
    context: &CommandContext<'_>,
    account: Id,
    filter: ProcessSessionList,
) -> Result<Outcome, ApiError> {
    let rows = context
        .store
        .background_processes_all()
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let state = context
        .state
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
    let mut selected: Vec<(i64, ProcessSessionItem)> = Vec::new();
    for row in rows {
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
            Some(full_item(&row, account, &state))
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
        let left_exited = left.status == ProcessSessionStatus::Exited;
        let right_exited = right.status == ProcessSessionStatus::Exited;
        left_exited
            .cmp(&right_exited)
            .then_with(|| right_at.cmp(left_at))
    });
    let result = ProcessSessionListResult {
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
pub(crate) async fn process_session_inspect(
    context: &CommandContext<'_>,
    account: Id,
    request: ProcessSessionInspect,
) -> Result<Outcome, ApiError> {
    let row = readable_row(context, account, request.computer, &request.session_id).await?;
    // A pipe session has no terminal to render. Answering it as `Unavailable`
    // would look like a disconnected Computer; the caller named the wrong view
    // for this process, so the refusal names the view that works.
    if request.view == ProcessSessionView::Screen && !row.pty {
        return Err(ApiError::invalid_argument(
            "this background process has no terminal screen; pass --stream to read its output",
        ));
    }
    let scrubber = inspect_scrubber(context, account, &row).await?;
    let reply = match read_reply(context, &row, request.view).await {
        Ok(reply) => reply,
        Err(InspectError::MissingSession(unavailable)) => {
            // Only an ended row whose Computer no longer holds the session is
            // gone for good; a running row keeps its availability refusal, and
            // every other failure stays what it is.
            if row.status == BackgroundProcessStatus::Exited {
                return Err(ApiError::not_found(ENDED_OUTPUT_GONE));
            }
            return Err(unavailable);
        }
        Err(InspectError::Other(error)) => return Err(error),
    };
    let screen = reply.screen.map(|screen| ProcessSessionScreen {
        columns: screen.columns,
        rows: screen.rows,
        cursor_row: screen.cursor_row,
        cursor_col: screen.cursor_col,
        content: scrubber.text(&screen.content),
    });
    let stream = match request.view {
        ProcessSessionView::Screen => None,
        ProcessSessionView::Stream => Some(ProcessSessionStream {
            text: scrubber.text(&stream_text(&reply.stdout.text, &reply.stderr.text)),
            stdout_cursor: reply.stdout.cursor,
            next_stdout_cursor: reply.stdout.next_cursor,
            lost_bytes: reply.stdout.lost_bytes + reply.stderr.lost_bytes,
            at_end: reply.stdout.at_end && reply.stderr.at_end,
        }),
    };
    let result = ProcessSessionSnapshot {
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
    };
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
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
        .processes
        .launch_secrets(row.computer_id, &row.session_id)
    {
        Some(launch) => launch,
        None => neha_bot::process_events::load_launch_secrets(
            context.secrets,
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
        context.state,
        context.store,
        Some(context.secrets),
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

/// Stops one process the caller may stop.
pub(crate) async fn process_session_stop(
    context: &CommandContext<'_>,
    account: Id,
    request: ProcessSessionStop,
) -> Result<Outcome, ApiError> {
    // The per-session terminal gate orders this stop with a reconciled end's
    // transition and wake append: the mark cannot land after a generic wake
    // was already built, and re-reading the row under the gate cannot insert
    // a mark for an exit another path just recorded.
    let _gate = context
        .processes
        .terminal_gate(request.computer, &request.session_id)
        .await;
    let row = context
        .store
        .background_process(request.computer, request.session_id.clone())
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("this background process is not recorded"))?;
    if !can_stop_row(context, account, &row) {
        return Err(ApiError::forbidden(
            "you may not stop this background process",
        ));
    }
    if row.status == BackgroundProcessStatus::Running {
        // Mark the stop before the Computer hears it: an in-process Computer
        // reports the session's end synchronously, and that wake must already
        // see why the process ended. Concurrent stops share this mark; a
        // failure rolls it back only when no attempt remains or succeeded.
        context
            .processes
            .mark_user_stopped(row.computer_id, &row.session_id);
        if let Err(error) = stop_row(context, &row) {
            context
                .processes
                .finish_user_stop(row.computer_id, &row.session_id, false);
            return Err(error);
        }
        context
            .processes
            .finish_user_stop(row.computer_id, &row.session_id, true);
    }
    context
        .links
        .notify_background_changed(row.computer_id, Some(row.acting_user_id));
    let result = ProcessSessionStopResult {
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
        .store
        .background_process(computer, session.to_owned())
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("this background process is not recorded"))?;
    let readable = {
        let state = context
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
fn can_stop_row(context: &CommandContext<'_>, account: Id, row: &BackgroundProcessRow) -> bool {
    if row.acting_user_id == account {
        return true;
    }
    let Ok(state) = context.state.read() else {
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

/// Builds the full item for a row the caller may inspect.
fn full_item(
    row: &BackgroundProcessRow,
    account: Id,
    state: &neha_record::state::State,
) -> ProcessSessionItem {
    ProcessSessionItem {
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
    }
}

/// Builds the redacted resource item a Computer's owner sees for another
/// User's process.
fn resource_item(
    row: &BackgroundProcessRow,
    account: Id,
    state: &neha_record::state::State,
) -> ProcessSessionItem {
    ProcessSessionItem {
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

fn status(status: BackgroundProcessStatus) -> ProcessSessionStatus {
    match status {
        BackgroundProcessStatus::Running => ProcessSessionStatus::Running,
        BackgroundProcessStatus::Exited => ProcessSessionStatus::Exited,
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
    view: ProcessSessionView,
) -> Result<neha_computer::ProcessReply, InspectError> {
    let bot = row.bot_id.to_string();
    if let Some(manager) = context.local_process_managers.get(row.computer_id) {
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
    if link.channel_version() < neha_computer::PROCESS_PEEK_VERSION {
        return Err(InspectError::Other(ApiError::unavailable(format!(
            "this Computer is too old to inspect a background terminal; update it to channel version {} and reconnect it",
            neha_computer::PROCESS_PEEK_VERSION
        ))));
    }
    let id = context.links.next_id();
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
    if let Some(manager) = context.processes.manager_if_any(row.computer_id) {
        manager.stop_scope(&bot, Some(&row.owner_key), Some(&row.session_id));
        return Ok(());
    }
    let link = live_link(context, row.computer_id, "stop it")?;
    if link.channel_version() < neha_computer::PROCESS_BACKGROUND_VERSION {
        return Err(ApiError::unavailable(
            "this Computer is too old to stop a background process; update and reconnect it",
        ));
    }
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
    let Some(link) = context.links.link(computer) else {
        return Err(ApiError::unavailable(format!(
            "this Computer is disconnected; it cannot {verb} right now"
        )));
    };
    if link.channel_version() < neha_computer::PROCESS_BACKGROUND_VERSION {
        return Err(ApiError::unavailable(
            "this Computer does not speak the background-process protocol; update and reconnect it",
        ));
    }
    Ok(link)
}

fn process_view(view: ProcessSessionView) -> neha_computer::ProcessReadView {
    match view {
        ProcessSessionView::Stream => neha_computer::ProcessReadView::Stream,
        ProcessSessionView::Screen => neha_computer::ProcessReadView::Screen,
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
