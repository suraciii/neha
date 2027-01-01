//! Terminal Board Task notices: queued task outcomes, merged summaries,
//! and the deterministic fallback text they send.

use super::*;

/// How one Board Task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalOutcome {
    // Retained for the text and summary helpers and tests; enqueue_terminal
    // no longer produces a completed notice because Board/Group Task
    // completion is T3a silent on external channels.
    #[cfg_attr(not(test), allow(dead_code))]
    Completed,
    Failed,
}

impl TerminalOutcome {
    fn state(self) -> TaskState {
        match self {
            Self::Completed => TaskState::Completed,
            Self::Failed => TaskState::Failed,
        }
    }
}

/// One Board Task terminal result buffered for its owner's connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TerminalEntry {
    pub(super) board: Id,
    pub(super) board_name: String,
    pub(super) task: Id,
    pub(super) title: String,
    pub(super) outcome: TerminalOutcome,
    pub(super) reason: Option<String>,
    pub(super) bot: Option<Id>,
    /// The Record position of the terminal transition this entry reports.
    pub(super) transition_seq: i64,
}

/// Buffers one Board Task terminal event for its owner's connection.
pub(super) async fn enqueue_terminal(
    server: &Arc<SpaceServer>,
    event: &Event,
    batch: &mut TerminalBatch<TerminalEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Ok(data) = serde_json::from_value::<TaskStateChanged>(event.data.clone()) else {
        return;
    };
    let Some(outcome) = terminal_outcome(data.state) else {
        return;
    };
    let Some(task) = server
        .store
        .reader()
        .task_by_id(data.task)
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let snapshot = {
        let Ok(state) = server.state.read() else {
            return;
        };
        // A later transition (for example the Task reopened to Ready) may have
        // already been applied to Hot state before this Event is delivered.
        if task.state != outcome.state() {
            return;
        }
        if !state.reads_conversation(task.group, task.owner) {
            return;
        }
        let Some(board) = state.boards.get(&task.group) else {
            return;
        };
        let board_name =
            short_field(&board.name, TASK_TITLE_LIMIT).unwrap_or_else(|| "看板".to_owned());
        let event_bot = match event.author {
            Author::Bot(bot) => Some(bot),
            Author::User(_) => None,
        };
        let run_bot = data
            .run
            .and_then(|run| state.runs.get(&run))
            .map(|run| run.bot);
        let bot = data
            .bot
            .or(event_bot)
            .or(run_bot)
            .or(task.claimed_by)
            .or(task.assignee);
        let muted = state.notification_muted(
            task.owner,
            NotificationScope::Board { board: task.group },
            bot,
        );
        (
            task.owner,
            task.group,
            board_name,
            task.root_message,
            bot,
            muted,
        )
    };
    let (owner, board, board_name, root, bot, muted) = snapshot;
    if muted || server.presence.viewing(owner, board) {
        return;
    }
    let now = now_micros();
    let connections = server.channels.connections_for(owner);
    let mut eligible: Vec<Id> = Vec::new();
    let mut missed_weixin = Vec::new();
    for connection in connections {
        if connection.status != ChannelStatus::Active || connection.sync_mode != SyncMode::Smart {
            continue;
        }
        if connection.proactive_window_open(now) {
            eligible.push(connection.id);
        } else if connection.kind == ChannelKind::Weixin {
            missed_weixin.push(connection);
        }
    }
    if eligible.is_empty() && missed_weixin.is_empty() {
        return;
    }
    let title = {
        let text = server
            .store
            .reader()
            .message_by_id(root)
            .await
            .ok()
            .flatten()
            .map(|message| message.text);
        text.and_then(|text| short_field(&text, TASK_TITLE_LIMIT))
            .unwrap_or_else(|| "Task".to_owned())
    };
    for connection in missed_weixin {
        let locale = server.channels.resolve_locale(&connection, None).await;
        let summary = match (locale, outcome) {
            (ChannelLocale::Zh, TerminalOutcome::Completed) => {
                format!("[{board_name}] 任务完成：{title}")
            }
            (ChannelLocale::Zh, TerminalOutcome::Failed) => {
                format!("[{board_name}] 任务失败：{title}")
            }
            (ChannelLocale::En, TerminalOutcome::Completed) => {
                format!("[{board_name}] Task completed: {title}")
            }
            (ChannelLocale::En, TerminalOutcome::Failed) => {
                format!("[{board_name}] Task failed: {title}")
            }
        };
        server
            .channels
            .record_missed_notice(connection.id, "task", summary)
            .await;
    }
    if eligible.is_empty() {
        return;
    }
    let reason = match outcome {
        TerminalOutcome::Failed => data
            .reason
            .as_deref()
            .and_then(|reason| short_field(reason, TASK_REASON_LIMIT)),
        TerminalOutcome::Completed => None,
    };
    let entry = TerminalEntry {
        board,
        board_name,
        task: data.task,
        title,
        outcome,
        reason,
        bot,
        transition_seq: event.seq.as_i64(),
    };
    for connection_id in eligible {
        batch.push(connection_id, event.seq.as_i64(), entry.clone(), now);
    }
}

/// Maps one Board Task terminal transition to the external-channel notice it
/// may send. Completed and canceled Tasks stay silent (T3a); a failed Task is
/// T1 and still reaches the phone.
pub(super) fn terminal_outcome(state: TaskState) -> Option<TerminalOutcome> {
    match state {
        TaskState::Failed => Some(TerminalOutcome::Failed),
        _ => None,
    }
}

/// Flushes every connection's Board Task window whose sliding deadline passed.
pub(super) async fn flush_terminal(
    server: &Arc<SpaceServer>,
    batch: &mut TerminalBatch<TerminalEntry>,
    now: i64,
    deliveries: &mut DeliveryPool,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_terminal_connection(server, connection_id, entries, now, deliveries).await;
    }
}

/// Re-checks delivery conditions and sends one connection's Board Task results
/// as a single message.
async fn deliver_terminal_connection(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
    deliveries: &mut DeliveryPool,
) {
    deliver_terminal_connection_mode(server, connection_id, entries, now, Some(deliveries)).await;
}

/// Graceful-stop variant: awaits the summary and send inside the outbound task.
pub(super) async fn deliver_terminal_connection_waited(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
) {
    deliver_terminal_connection_mode(server, connection_id, entries, now, None).await;
}

async fn deliver_terminal_connection_mode(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<TerminalEntry>,
    now: i64,
    deliveries: Option<&mut DeliveryPool>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    if server
        .channels
        .refresh_connection(connection_id)
        .await
        .is_err()
    {
        return;
    }
    let Some(connection) = server.channels.connection(connection_id) else {
        return;
    };
    let owner = connection.user_id;
    if connection.status != ChannelStatus::Active
        || connection.sync_mode != SyncMode::Smart
        || !connection.proactive_window_open(now)
    {
        return;
    }
    let task_ids: Vec<Id> = entries.iter().map(|entry| entry.task).collect();
    let Ok(tasks) = server.store.reader().tasks_by_ids(&task_ids).await else {
        return;
    };
    let live: Vec<TerminalEntry> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        live_terminal_entries_with(&state, &server.presence, owner, entries, &tasks)
    };
    if live.is_empty() {
        return;
    }
    if let Some(deliveries) = deliveries {
        // The assist call and the WeChat send leave the outbound loop; the
        // task rechecks its connection and each Board's delivery conditions.
        let server = Arc::clone(server);
        let connection = connection.clone();
        deliveries
            .spawn(async move {
                deliver_terminal_task(&server, &connection, owner, live).await;
            })
            .await;
    } else {
        deliver_terminal_task(server, &connection, owner, live).await;
    }
}

/// Rechecks one connection and the live entries after an asynchronous wait.
async fn recheck_terminal(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    owner: Id,
    entries: Vec<TerminalEntry>,
) -> Option<(ChannelConnection, Vec<TerminalEntry>)> {
    let current = current_connection(server, expected).await?;
    if current.user_id != owner
        || current.status != ChannelStatus::Active
        || current.sync_mode != SyncMode::Smart
        || !current.proactive_window_open(now_micros())
    {
        return None;
    }
    let task_ids: Vec<Id> = entries.iter().map(|entry| entry.task).collect();
    let tasks = server.store.reader().tasks_by_ids(&task_ids).await.ok()?;
    let state = server.state.read().ok()?;
    let live = live_terminal_entries_with(&state, &server.presence, owner, entries, &tasks);
    (!live.is_empty()).then_some((current, live))
}

/// Whether two entry lists name the same transitions in the same order.
fn same_terminal_entries(left: &[TerminalEntry], right: &[TerminalEntry]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.task == right.task && left.transition_seq == right.transition_seq
        })
}

/// Sends one buffered Board Task report off the outbound loop.
async fn deliver_terminal_task(
    server: &Arc<SpaceServer>,
    expected: &ChannelConnection,
    owner: Id,
    entries: Vec<TerminalEntry>,
) {
    let Some((current, live)) = recheck_terminal(server, expected, owner, entries).await else {
        return;
    };
    let locale = server.channels.resolve_locale(&current, None).await;
    if live.len() == 1 {
        send_terminal_text(
            server,
            &current,
            &terminal_single_text_for(&live[0], locale),
        )
        .await;
        return;
    }
    let text = terminal_batch_text(server, owner, &live, locale).await;
    let Some((current_after, live_after)) =
        recheck_terminal(server, &current, owner, live.clone()).await
    else {
        return;
    };
    let text = if same_terminal_entries(&live, &live_after) {
        text
    } else if live_after.len() == 1 {
        terminal_single_text_for(&live_after[0], locale)
    } else {
        terminal_fallback_text_for(&live_after, locale)
    };
    send_terminal_text(server, &current_after, &text).await;
}

/// Sends one Board Task result message and logs its outcome.
async fn send_terminal_text(server: &Arc<SpaceServer>, connection: &ChannelConnection, text: &str) {
    match send_text(server, connection, text).await {
        Ok(()) => tracing::debug!(
            target: "neha::channel",
            event = "channel.delivery_sent",
            notice = "terminal",
            "a Board Task result reached the phone"
        ),
        Err(error) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "terminal",
            error = %error,
            "a Board Task result could not be sent"
        ),
    }
}

/// Filters one connection's Board Task entries against current access, mute,
/// and desktop viewing: a Board being viewed suppresses all of its entries.
#[cfg(test)]
pub(super) fn live_terminal_entries(
    state: &neha_record::state::ReplayState,
    presence: &crate::presence::Presence,
    owner: Id,
    entries: Vec<TerminalEntry>,
) -> Vec<TerminalEntry> {
    let tasks: HashMap<Id, neha_record::state::TaskView> = state
        .tasks()
        .map(|task| (task.task, task.clone()))
        .collect();
    live_terminal_entries_with(state, presence, owner, entries, &tasks)
}

fn live_terminal_entries_with(
    state: &State,
    presence: &crate::presence::Presence,
    owner: Id,
    entries: Vec<TerminalEntry>,
    tasks: &HashMap<Id, neha_record::state::TaskView>,
) -> Vec<TerminalEntry> {
    let viewing: HashSet<Id> = entries
        .iter()
        .map(|entry| entry.board)
        .filter(|board| presence.viewing(owner, *board))
        .collect();
    // A Task edited after it finished (title, tags, assignee) advances
    // `changed_seq` without reopening it. Keep the newest terminal transition
    // for each Task and accept it while that Task is still in the matching
    // state, so such an edit cannot drop the notice; a reopened Task fails the
    // state check, and a later terminal transition supersedes the older one.
    let mut latest: HashMap<Id, i64> = HashMap::new();
    for entry in &entries {
        latest
            .entry(entry.task)
            .and_modify(|transition| *transition = (*transition).max(entry.transition_seq))
            .or_insert(entry.transition_seq);
    }
    entries
        .into_iter()
        .filter(|entry| latest.get(&entry.task) == Some(&entry.transition_seq))
        .filter(|entry| {
            state.reads_conversation(entry.board, owner)
                && tasks
                    .get(&entry.task)
                    .is_some_and(|task| task.state == entry.outcome.state())
                && !state.notification_muted(
                    owner,
                    NotificationScope::Board { board: entry.board },
                    entry.bot,
                )
                && !viewing.contains(&entry.board)
        })
        .collect()
}

#[cfg(test)]
pub(super) fn terminal_single_text(entry: &TerminalEntry) -> String {
    terminal_single_text_for(entry, ChannelLocale::Zh)
}

/// The deterministic short line for one Board Task result.
pub(super) fn terminal_single_text_for(entry: &TerminalEntry, locale: ChannelLocale) -> String {
    match (locale, entry.outcome) {
        (ChannelLocale::Zh, TerminalOutcome::Completed) => {
            format!("「完成」{} · {}", entry.board_name, entry.title)
        }
        (ChannelLocale::Zh, TerminalOutcome::Failed) => match entry
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            Some(reason) => format!("「失败」{} · {}：{reason}", entry.board_name, entry.title),
            None => format!("「失败」{} · {}", entry.board_name, entry.title),
        },
        (ChannelLocale::En, TerminalOutcome::Completed) => {
            format!("[Completed] {} · {}", entry.board_name, entry.title)
        }
        (ChannelLocale::En, TerminalOutcome::Failed) => match entry
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            Some(reason) => format!("[Failed] {} · {}: {reason}", entry.board_name, entry.title),
            None => format!("[Failed] {} · {}", entry.board_name, entry.title),
        },
    }
}

/// Builds the redacted JSON input of the merged summary.
///
/// Only a bounded Board name, Task title, and terminal state enter. A failure
/// reason is free text a Bot wrote and can echo file contents or private
/// data, so it stays in the local deterministic report and never reaches the
/// assist Model. No Message body, File content, or Vault value enters.
pub(super) fn terminal_assist_input(entries: &[TerminalEntry]) -> String {
    let items = entries
        .iter()
        .map(|entry| {
            let mut item = serde_json::Map::new();
            item.insert(
                "board".to_owned(),
                serde_json::json!(
                    short_field(&entry.board_name, TASK_TITLE_LIMIT)
                        .unwrap_or_else(|| "Board".to_owned())
                ),
            );
            item.insert(
                "task".to_owned(),
                serde_json::json!(
                    short_field(&entry.title, TASK_TITLE_LIMIT)
                        .unwrap_or_else(|| "Task".to_owned())
                ),
            );
            item.insert(
                "state".to_owned(),
                serde_json::json!(match entry.outcome {
                    TerminalOutcome::Completed => "completed",
                    TerminalOutcome::Failed => "failed",
                }),
            );
            serde_json::Value::Object(item)
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_owned())
}

/// Accepts a generated summary only when it is short, non-empty, and plain
/// text without a code fence.
pub(crate) fn valid_terminal_summary(output: &str) -> Option<String> {
    let trimmed = output.trim();
    if trimmed.is_empty()
        || trimmed.contains("```")
        || trimmed.chars().count() > TERMINAL_SUMMARY_LIMIT
    {
        return None;
    }
    Some(trimmed.to_owned())
}

#[cfg(test)]
pub(super) fn terminal_fallback_text(entries: &[TerminalEntry]) -> String {
    terminal_fallback_text_for(entries, ChannelLocale::Zh)
}

/// The deterministic Board-grouped fallback for a merged Task result.
pub(super) fn terminal_fallback_text_for(
    entries: &[TerminalEntry],
    locale: ChannelLocale,
) -> String {
    let mut lines = Vec::new();
    let mut boards: Vec<(&str, Vec<&TerminalEntry>)> = Vec::new();
    for entry in entries {
        match boards
            .iter_mut()
            .find(|(name, _)| *name == entry.board_name.as_str())
        {
            Some((_, list)) => list.push(entry),
            None => boards.push((entry.board_name.as_str(), vec![entry])),
        }
    }
    for (board, list) in boards {
        for entry in list {
            match (locale, entry.outcome) {
                (ChannelLocale::Zh, TerminalOutcome::Completed) => {
                    lines.push(format!("{board}：{}（完成）", entry.title));
                }
                (ChannelLocale::Zh, TerminalOutcome::Failed) => {
                    lines.push(format!("{board}：{}（失败）", entry.title));
                }
                (ChannelLocale::En, TerminalOutcome::Completed) => {
                    lines.push(format!("{board}: {} (completed)", entry.title));
                }
                (ChannelLocale::En, TerminalOutcome::Failed) => {
                    lines.push(format!("{board}: {} (failed)", entry.title));
                }
            }
        }
    }
    let text = lines.join("\n");
    if text.chars().count() <= TERMINAL_FALLBACK_LIMIT {
        return text;
    }
    let mut out = String::new();
    let mut used = 0_usize;
    let mut omitted = 0_usize;
    for (index, line) in lines.iter().enumerate() {
        let remaining = lines.len() - index;
        let newline = usize::from(!out.is_empty());
        let note = match locale {
            ChannelLocale::Zh => format!("\n另有 {remaining} 项未列出"),
            ChannelLocale::En => format!("\n{remaining} more not listed"),
        }
        .chars()
        .count();
        let width = line.chars().count();
        if used + newline + width + note > TERMINAL_FALLBACK_LIMIT {
            omitted = remaining;
            break;
        }
        if newline == 1 {
            out.push('\n');
            used += 1;
        }
        out.push_str(line);
        used += width;
    }
    if omitted > 0 {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("\n另有 {omitted} 项未列出")),
            ChannelLocale::En => out.push_str(&format!("\n{omitted} more not listed")),
        }
    }
    out
}

/// Summarizes several Board Task results with one assist call, falling back to
/// the deterministic list when the Model is unavailable or invalid.
async fn terminal_batch_text(
    server: &SpaceServer,
    owner: Id,
    entries: &[TerminalEntry],
    locale: ChannelLocale,
) -> String {
    if entries.len() > MAX_TERMINAL_ASSIST_TASKS {
        return terminal_fallback_text_for(entries, locale);
    }
    let input = terminal_assist_input(entries);
    if input.len() > MAX_TERMINAL_ASSIST_BYTES {
        return terminal_fallback_text_for(entries, locale);
    }
    let prompt = AssistPrompt::new(
        AssistKind::WechatBatch,
        copy::terminal_assist_system(locale),
        input,
    );
    let prompt = match terminal_attribution_bot(entries) {
        Some(bot) => prompt.with_attribution_bot(bot),
        None => prompt,
    };
    let summary = server.assist_complete(owner, prompt).await;
    terminal_summary_result_for(summary.as_deref(), entries, locale)
}

/// The Bot a merged summary belongs to, when every entry that names one
/// names the same Bot. A mixed batch keeps the default attribution.
pub(super) fn terminal_attribution_bot(entries: &[TerminalEntry]) -> Option<Id> {
    let mut bots = entries.iter().map(|entry| entry.bot);
    let first = bots.next()??;
    bots.all(|bot| bot == Some(first)).then_some(first)
}

#[cfg(test)]
pub(super) fn terminal_summary_result(output: Option<&str>, entries: &[TerminalEntry]) -> String {
    terminal_summary_result_for(output, entries, ChannelLocale::Zh)
}

/// Picks the Model's valid summary or the deterministic fallback list.
pub(super) fn terminal_summary_result_for(
    output: Option<&str>,
    entries: &[TerminalEntry],
    locale: ChannelLocale,
) -> String {
    output
        .and_then(valid_terminal_summary)
        .unwrap_or_else(|| terminal_fallback_text_for(entries, locale))
}
