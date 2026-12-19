//! Blocking-card delivery: queued waiting cards, merged batches, recipient
//! permission checks, and the pending-card payloads they read.

use super::*;

/// One parsed waiting event before a connection recipient is chosen.
#[derive(Clone)]
pub(super) struct WaitingPayload {
    pub(super) run: Id,
    pub(super) chat: Id,
    pub(super) bot: Id,
    pub(super) acting: Id,
    pub(super) source: String,
    pub(super) card: PendingCard,
}

impl WaitingPayload {
    /// Returns the stable identifier this card's deduplication uses.
    fn key(&self) -> Id {
        match &self.card {
            PendingCard::Approval { approval, .. } => *approval,
            PendingCard::Question { question, .. } => *question,
            PendingCard::Credential { request, .. } => *request,
            PendingCard::Takeover { request, .. } => *request,
        }
    }
}

/// What one waiting event asks, with the identifiers its permission and
/// answerability rules read.
#[derive(Clone)]
pub(super) enum PendingCard {
    Approval {
        approval: Id,
        tool: String,
        summary: String,
        cwd: Option<String>,
        cautions: Vec<Caution>,
        lasting_scope: Option<String>,
    },
    Question {
        question: Id,
        text: String,
        options: Vec<String>,
        detail: Option<String>,
    },
    Credential {
        request: Id,
        label: String,
        purpose: String,
    },
    Takeover {
        request: Id,
        text: String,
    },
}

/// One card buffered for one connection recipient.
#[derive(Clone)]
pub(super) struct WaitingEntry {
    user: Id,
    payload: WaitingPayload,
}

/// One waiting card resolved against current state at flush time.
pub(super) struct ReadyWaiting {
    pub(super) run: Id,
    pub(super) chat: Id,
    pub(super) bot: Id,
    pub(super) user: Id,
    pub(super) container: ContainerKind,
    pub(super) source: String,
    pub(super) muted: bool,
    pub(super) cross_bot: bool,
    pub(super) approval_tag: Option<String>,
    pub(super) card: PendingCard,
}

/// SQL-loaded row for an Approval or Credential card so channel checks never
/// read evicted Hot `State::approvals` / `State::vault_requests`.
#[derive(Default)]
pub(super) struct CardFacts {
    pub(super) approval: Option<neha_record::state::ApprovalView>,
    pub(super) vault_request: Option<neha_record::state::VaultRequestView>,
}

async fn load_card_facts(server: &SpaceServer, card: &PendingCard) -> CardFacts {
    match card {
        PendingCard::Approval { approval, .. } => CardFacts {
            approval: server
                .store
                .reader()
                .approval_by_id(*approval)
                .await
                .ok()
                .flatten(),
            vault_request: None,
        },
        PendingCard::Credential { request, .. } => CardFacts {
            approval: None,
            vault_request: server
                .store
                .reader()
                .vault_request(*request)
                .await
                .ok()
                .flatten(),
        },
        PendingCard::Question { .. } | PendingCard::Takeover { .. } => CardFacts::default(),
    }
}

#[cfg(test)]
pub(super) fn card_facts_from_state(
    state: &neha_record::state::ReplayState,
    card: &PendingCard,
) -> CardFacts {
    match card {
        PendingCard::Approval { approval, .. } => CardFacts {
            approval: state.approval(*approval).cloned(),
            vault_request: None,
        },
        // Hot State keeps no Vault requests; channel delivery loads the SQL
        // row through `load_card_facts`.
        PendingCard::Credential { .. }
        | PendingCard::Question { .. }
        | PendingCard::Takeover { .. } => CardFacts::default(),
    }
}

/// Whether `user` may answer one waiting card, from the same authority the
/// client's attention list reads.
fn waiting_user_allowed_with(
    state: &State,
    payload: &WaitingPayload,
    user: Id,
    facts: &CardFacts,
) -> bool {
    pending_card_allowed_with(state, payload.chat, payload.run, &payload.card, user, facts)
}

/// Whether `user` may answer one resolved card from the same authority the
/// client's attention list reads, rechecked after an asynchronous wait.
fn pending_card_allowed_with(
    state: &State,
    chat: Id,
    run: Id,
    card: &PendingCard,
    user: Id,
    facts: &CardFacts,
) -> bool {
    match card {
        PendingCard::Approval { approval, .. } => {
            let Some(view) = facts
                .approval
                .as_ref()
                .filter(|view| view.approval == *approval)
            else {
                return false;
            };
            if view.decided.is_some() || view.expired {
                return false;
            }
            if state.is_threaded_container(chat) && !state.reads_container(chat, user) {
                return false;
            }
            state
                .approval_audience(view, user)
                .is_some_and(|audience| audience.can_answer)
        }
        PendingCard::Question { question, .. } => {
            let Some(view) = state.questions.get(question) else {
                return false;
            };
            if !view.pending() {
                return false;
            }
            let Some(run) = state.runs.get(&view.run) else {
                return false;
            };
            if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                return false;
            }
            state.question_refusal(view, user).is_none()
        }
        PendingCard::Credential { request, .. } => {
            if state.container_kind(chat) != Some(ContainerKind::Chat) {
                return false;
            }
            let Some(view) = facts
                .vault_request
                .as_ref()
                .filter(|view| view.request == *request)
            else {
                return false;
            };
            if !view.pending() || view.acting != user {
                return false;
            }
            // The Run's one active wait is the authoritative proof that the
            // Credential request still waits; a request whose wait moved on
            // cannot be answered.
            if state
                .runs
                .get(&run)
                .is_none_or(|run| run.active_wait() != Some(ActiveWait::VaultRequest(*request)))
            {
                return false;
            }
            state.credential_refusal(view, user).is_none()
        }
        PendingCard::Takeover { request, .. } => {
            if state.container_kind(chat) != Some(ContainerKind::Chat) {
                return false;
            }
            let Some(run) = state.runs.get(&run) else {
                return false;
            };
            if run.status != RunStatus::Waiting || run.quiet || run.subagent.is_some() {
                return false;
            }
            let Some(waiting) = &run.waiting else {
                return false;
            };
            if waiting.reason != RunWaitReason::Takeover
                || waiting.answer.is_some()
                || waiting.request != Some(*request)
            {
                return false;
            }
            state.takeover_refusal(run, user).is_none()
        }
    }
}

/// Returns every User who may answer one waiting card.
///
/// A Chat delivers only to its acting User; a Group or Board enumerates the
/// Users its Grants let answer. Credential and Takeover cards stay in private
/// Chats.
#[cfg(test)]
pub(super) fn waiting_recipients(
    state: &neha_record::state::ReplayState,
    payload: &WaitingPayload,
) -> Vec<Id> {
    let facts = card_facts_from_state(state, &payload.card);
    waiting_recipients_with(state.hot(), payload, &facts)
}

fn waiting_recipients_with(state: &State, payload: &WaitingPayload, facts: &CardFacts) -> Vec<Id> {
    match state.container_kind(payload.chat) {
        Some(ContainerKind::Chat) => {
            if waiting_user_allowed_with(state, payload, payload.acting, facts) {
                vec![payload.acting]
            } else {
                Vec::new()
            }
        }
        Some(ContainerKind::Group | ContainerKind::Board) => match &payload.card {
            PendingCard::Approval { .. } | PendingCard::Question { .. } => state
                .users
                .keys()
                .copied()
                .filter(|user| waiting_user_allowed_with(state, payload, *user, facts))
                .collect(),
            PendingCard::Credential { .. } | PendingCard::Takeover { .. } => Vec::new(),
        },
        None => Vec::new(),
    }
}

/// The display label of one Conversation: a Bot's name in a Chat, `Board ·
/// Task` in a standalone Board, or `Group · topic` in a Group.
pub(crate) async fn container_source(server: &SpaceServer, chat: Id, run: Id, bot: Id) -> String {
    let (container, label, bot_name, root) = {
        let Ok(state) = server.state.read() else {
            return "Bot".to_owned();
        };
        let container = state.container_kind(chat);
        let bot_name = state
            .bots
            .get(&bot)
            .map(|bot| bot.name.clone())
            .unwrap_or_else(|| "Bot".to_owned());
        match container {
            Some(ContainerKind::Chat) => (container, None, bot_name, None),
            Some(ContainerKind::Board) => {
                let label = state
                    .boards
                    .get(&chat)
                    .map(|board| board.name.clone())
                    .unwrap_or_else(|| "看板".to_owned());
                (container, Some(label), bot_name, None)
            }
            Some(ContainerKind::Group) => {
                let label = state
                    .groups
                    .get(&chat)
                    .map(|group| group.name.clone())
                    .unwrap_or_else(|| "群".to_owned());
                let root = state
                    .runs
                    .get(&run)
                    .map(|run| run.thread_id.unwrap_or(run.message));
                (container, Some(label), bot_name, root)
            }
            None => (None, None, bot_name, None),
        }
    };
    let root = if container == Some(ContainerKind::Board) {
        board_task_root(server, chat, run).await
    } else {
        root
    };
    match container {
        Some(ContainerKind::Chat) => bot_name,
        Some(ContainerKind::Board) => {
            let title = message_title(server, root, TASK_TITLE_LIMIT)
                .await
                .unwrap_or_else(|| "任务".to_owned());
            format!("{} · {title}", label.unwrap_or_else(|| "看板".to_owned()))
        }
        Some(ContainerKind::Group) => {
            let title = message_title(server, root, TASK_TITLE_LIMIT)
                .await
                .unwrap_or(bot_name);
            format!("{} · {title}", label.unwrap_or_else(|| "群".to_owned()))
        }
        None => "Bot".to_owned(),
    }
}

/// Finds the root Message of the Task one Run works in a Board, when it names
/// one.
async fn board_task_root(server: &SpaceServer, chat: Id, run: Id) -> Option<Id> {
    if let Ok(Some(task)) = server.store.reader().task_for_active_run(run).await
        && task.group == chat
    {
        return Some(task.root_message);
    }
    let (thread, fallback) = server
        .state
        .read()
        .ok()
        .and_then(|state| {
            state
                .runs
                .get(&run)
                .map(|run| (run.thread_id, Some(run.thread_id.unwrap_or(run.message))))
        })
        .unwrap_or((None, None));
    if let Some(thread) = thread
        && let Ok(Some(task)) = server.store.reader().task_for_thread(chat, thread).await
    {
        return Some(task.root_message);
    }
    fallback
}

/// Reads one Message's collapsed title from the projection.
async fn message_title(server: &SpaceServer, root: Option<Id>, limit: usize) -> Option<String> {
    let root = root?;
    let text = server
        .store
        .reader()
        .message_by_id(root)
        .await
        .ok()
        .flatten()
        .map(|message| message.text);
    text.and_then(|text| short_field(&text, limit))
}

/// Buffers one waiting Event for every connection whose User may answer it.
pub(super) async fn enqueue_waiting(
    server: &Arc<SpaceServer>,
    event: &Event,
    batch: &mut WaitingBatch<WaitingEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(payload) = waiting_payload(server, event).await else {
        return;
    };
    let facts = load_card_facts(server, &payload.card).await;
    let recipients = {
        let Ok(state) = server.state.read() else {
            return;
        };
        waiting_recipients_with(&state, &payload, &facts)
    };
    if recipients.is_empty() {
        return;
    }
    let source = container_source(server, payload.chat, payload.run, payload.bot).await;
    let payload = WaitingPayload { source, ..payload };
    let key = payload.key();
    let now = now_micros();
    for connection in server.channels.connections() {
        if recipients.contains(&connection.user_id) {
            batch.push(
                connection.id,
                key,
                WaitingEntry {
                    user: connection.user_id,
                    payload: payload.clone(),
                },
                now,
            );
        }
    }
}

/// Flushes every connection's four-second window that has elapsed.
pub(super) async fn flush_waiting(
    server: &Arc<SpaceServer>,
    batch: &mut WaitingBatch<WaitingEntry>,
    now: i64,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_waiting_connection(server, connection_id, entries, now).await;
    }
}

/// Resolves current state and delivers one connection's due waiting cards as
/// one message.
///
/// Each entry is re-checked against current state: an answered or expired
/// card, a lost permission, a mute, a viewing lease, or a closed matrix drops
/// it. A channel-origin Chat card still answers through `Origin`; every other
/// card follows the proactive matrix.
async fn deliver_waiting_connection(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, true).await;
}

/// Graceful-stop variant: awaits the actual send inside the outbound task.
pub(super) async fn deliver_waiting_connection_waited(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, false).await;
}

async fn deliver_waiting_connection_mode(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
    spawn: bool,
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
    let mut ready = Vec::new();
    let mut entry_facts = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.user != connection.user_id {
            continue;
        }
        let facts = load_card_facts(server, &entry.payload.card).await;
        entry_facts.push((entry, facts));
    }
    {
        let Ok(state) = server.state.read() else {
            return;
        };
        let target_bot = connection.target_bot(&state);
        for (entry, facts) in entry_facts {
            if !waiting_user_allowed_with(&state, &entry.payload, entry.user, &facts) {
                continue;
            }
            let Some(container) = state.container_kind(entry.payload.chat) else {
                continue;
            };
            if let Some(ready_entry) = ready_waiting(
                &state,
                &entry.payload,
                entry.user,
                container,
                target_bot,
                &facts,
            ) {
                ready.push(ready_entry);
            }
        }
    }
    if ready.is_empty() {
        return;
    }
    let mut deliverable = Vec::new();
    for entry in ready {
        let origin = if entry.container == ContainerKind::Chat {
            server
                .store
                .channel_run_origin(entry.run)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        // A Chat waiting card from another Bot is not this connection's
        // delivery unless the channel started its Run: keep the one-to-one
        // Chat rule. A Board or Group card is addressed by its answerable User
        // instead, whatever Bot asked.
        if entry.cross_bot && origin != Some(connection.id) {
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_skipped",
                notice = "waiting",
                reason = "target_bot",
                "a Chat waiting card from another Bot did not reach the phone"
            );
            continue;
        }
        if origin == Some(connection.id) {
            if connection.last_context_token.trim().is_empty() {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = "no_context_token",
                    "a channel-started waiting card has no context token to answer with"
                );
                continue;
            }
        } else {
            let suppressed =
                server
                    .presence
                    .suppresses(entry.user, NoticeKind::Waiting, entry.chat);
            let decision = delivery_decision(DeliveryInput {
                origin: false,
                kind: DeliveryKind::Waiting,
                suppressed,
                muted: entry.muted,
                mode: connection.sync_mode,
                window_open: connection.proactive_window_open(now),
                active: connection.status == ChannelStatus::Active,
            });
            if decision == Delivery::Skip {
                tracing::debug!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = waiting_skip_reason(entry.muted, &connection, suppressed),
                    "a waiting card did not reach the phone"
                );
                continue;
            }
        }
        deliverable.push(entry);
    }
    if deliverable.is_empty() {
        return;
    }
    // Approval tags are persisted for this connection when the card flushes.
    let mut cards = Vec::with_capacity(deliverable.len());
    for mut entry in deliverable {
        if let PendingCard::Approval { approval, .. } = &entry.card {
            let Some(tag) = server
                .channels
                .tag_for_approval(connection.id, *approval)
                .await
            else {
                continue;
            };
            entry.approval_tag = Some(tag);
        }
        cards.push(entry);
    }
    if cards.is_empty() {
        return;
    }
    let server = Arc::clone(server);
    let connection = connection.clone();
    if spawn {
        tokio::spawn(deliver_waiting_task(server, connection, cards));
    } else {
        deliver_waiting_task(server, connection, cards).await;
    }
}

/// Sends one connection's due waiting cards after re-checking live state.
async fn deliver_waiting_task(
    server: Arc<SpaceServer>,
    connection: ChannelConnection,
    cards: Vec<ReadyWaiting>,
) {
    let _send = server.channels.lock_send(connection.id).await;
    let Some(current) = current_connection(&server, &connection).await else {
        return;
    };
    // The four-second window and the send I/O can change the proactive
    // matrix. Origin cards still answer through their connection; every
    // other card re-runs the live matrix, and the text is rebuilt from the
    // cards that survive it.
    let mut live = Vec::new();
    for mut entry in cards {
        let origin = if entry.container == ContainerKind::Chat {
            server
                .store
                .channel_run_origin(entry.run)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let facts = load_card_facts(&server, &entry.card).await;
        let (allowed, cross_bot, suppressed, muted) = {
            let Ok(state) = server.state.read() else {
                return;
            };
            let target_bot = current.target_bot(&state);
            let cross_bot = entry.container == ContainerKind::Chat && target_bot != Some(entry.bot);
            let muted = match entry.container {
                ContainerKind::Chat => state.notification_muted(
                    entry.user,
                    NotificationScope::Bot { bot: entry.bot },
                    Some(entry.bot),
                ),
                ContainerKind::Group => state.notification_muted(
                    entry.user,
                    NotificationScope::Group { group: entry.chat },
                    Some(entry.bot),
                ),
                ContainerKind::Board => state.notification_muted(
                    entry.user,
                    NotificationScope::Board { board: entry.chat },
                    Some(entry.bot),
                ),
            };
            (
                pending_card_allowed_with(
                    &state,
                    entry.chat,
                    entry.run,
                    &entry.card,
                    entry.user,
                    &facts,
                ),
                cross_bot,
                server
                    .presence
                    .suppresses(entry.user, NoticeKind::Waiting, entry.chat),
                muted,
            )
        };
        if !allowed {
            continue;
        }
        // The target Bot may have changed since the four-second window
        // opened; every rendered card uses the live cross-Bot answer.
        entry.cross_bot = cross_bot;
        if origin == Some(current.id) {
            if current.last_context_token.trim().is_empty() {
                continue;
            }
            live.push(entry);
            continue;
        }
        if cross_bot {
            continue;
        }
        let decision = delivery_decision(DeliveryInput {
            origin: false,
            kind: DeliveryKind::Waiting,
            suppressed,
            muted,
            mode: current.sync_mode,
            window_open: current.proactive_window_open(now_micros()),
            active: current.status == ChannelStatus::Active,
        });
        if decision == Delivery::Skip {
            continue;
        }
        live.push(entry);
    }
    if live.is_empty() {
        return;
    }
    let mut text = if live.len() == 1 {
        single_waiting_text(&server, &live[0]).await
    } else {
        merged_waiting_text(&live)
    };
    if let Some(origin) = deep_link_origin(&server) {
        text.push('\n');
        text.push_str(&origin);
    }
    match send_text_inner(&server, &current, &text).await {
        Ok(()) => {
            // Only cards that actually left this process count as
            // delivered; a bare reply never answers a card that is still
            // waiting out its four-second window.
            let delivered: Vec<DeliveredCard> = live.iter().map(delivered_card_for).collect();
            server.channels.record_delivered(current.id, &delivered);
            tracing::debug!(
                target: "neha::channel",
                event = "channel.delivery_sent",
                notice = "waiting",
                "a waiting card reached the phone"
            );
        }
        Err(error) => tracing::warn!(
            target: "neha::channel",
            event = "channel.delivery_failed",
            notice = "waiting",
            error = %error,
            "a waiting card could not be sent"
        ),
    }
}

/// Resolves one buffered card against current state and the connection's
/// effective target Bot.
pub(super) fn ready_waiting(
    state: &State,
    payload: &WaitingPayload,
    user: Id,
    container: ContainerKind,
    target_bot: Option<Id>,
    facts: &CardFacts,
) -> Option<ReadyWaiting> {
    let cross_bot = container == ContainerKind::Chat && target_bot != Some(payload.bot);
    let muted = match container {
        ContainerKind::Chat => state.notification_muted(
            user,
            NotificationScope::Bot { bot: payload.bot },
            Some(payload.bot),
        ),
        ContainerKind::Group => state.notification_muted(
            user,
            NotificationScope::Group {
                group: payload.chat,
            },
            Some(payload.bot),
        ),
        ContainerKind::Board => state.notification_muted(
            user,
            NotificationScope::Board {
                board: payload.chat,
            },
            Some(payload.bot),
        ),
    };
    let card = match &payload.card {
        PendingCard::Approval {
            approval,
            lasting_scope,
            ..
        } => {
            let view = facts
                .approval
                .as_ref()
                .filter(|view| view.approval == *approval)?;
            let audience = state.approval_audience(view, user)?;
            if !audience.can_answer {
                return None;
            }
            PendingCard::Approval {
                approval: *approval,
                tool: audience.tool,
                summary: truncate_summary(&audience.summary),
                cwd: audience.cwd,
                cautions: audience.cautions,
                lasting_scope: if container == ContainerKind::Chat && user == payload.acting {
                    lasting_scope.clone()
                } else {
                    None
                },
            }
        }
        PendingCard::Question { question, .. } => {
            let view = state.questions.get(question)?;
            if !view.pending() {
                return None;
            }
            let run = state.runs.get(&view.run)?;
            if run.status != RunStatus::Waiting || run.question != Some(view.question) {
                return None;
            }
            if state.question_refusal(view, user).is_some() {
                return None;
            }
            PendingCard::Question {
                question: *question,
                text: view.input.text.clone(),
                options: view.input.options.clone().unwrap_or_default(),
                detail: view.input.detail.clone(),
            }
        }
        PendingCard::Credential {
            request,
            label,
            purpose,
        } => {
            if container != ContainerKind::Chat {
                return None;
            }
            PendingCard::Credential {
                request: *request,
                label: label.clone(),
                purpose: purpose.clone(),
            }
        }
        PendingCard::Takeover { request, text } => {
            if container != ContainerKind::Chat {
                return None;
            }
            PendingCard::Takeover {
                request: *request,
                text: text.clone(),
            }
        }
    };
    Some(ReadyWaiting {
        run: payload.run,
        chat: payload.chat,
        bot: payload.bot,
        user,
        container,
        source: payload.source.clone(),
        muted,
        cross_bot,
        approval_tag: None,
        card,
    })
}

/// Maps one resolved waiting card to the delivered-card registry key.
fn delivered_card_for(card: &ReadyWaiting) -> DeliveredCard {
    match &card.card {
        PendingCard::Approval { approval, .. } => DeliveredCard {
            kind: DeliveredCardKind::Approval,
            id: *approval,
        },
        PendingCard::Question { question, .. } => DeliveredCard {
            kind: DeliveredCardKind::Question,
            id: *question,
        },
        PendingCard::Credential { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::Vault,
            id: *request,
        },
        PendingCard::Takeover { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::Takeover,
            id: *request,
        },
    }
}

/// Renders one card that arrived alone in a connection's batch.
async fn single_waiting_text(server: &SpaceServer, card: &ReadyWaiting) -> String {
    let shared = card.container != ContainerKind::Chat;
    let cross_bot = card.cross_bot;
    let mut text = match &card.card {
        PendingCard::Approval {
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            ..
        } => {
            let pending = pending_approvals_in_chat(server, card.chat).await;
            let single = !shared && !cross_bot && waiting_total(server, card.chat).await == 1;
            waiting_text(&WaitingCard::Approval {
                source: card.source.clone(),
                tag: card
                    .approval_tag
                    .clone()
                    .unwrap_or_else(|| "#A?".to_owned()),
                tool: tool.clone(),
                summary: summary.clone(),
                cwd: cwd.clone(),
                cautions: cautions.clone(),
                lasting_scope: lasting_scope.clone(),
                pending,
                single,
                cross_bot,
                shared,
            })
        }
        PendingCard::Question {
            question,
            text,
            options,
            detail,
        } => {
            if cross_bot {
                let tag = question_tag(*question);
                format!(
                    "有一条待处理请求，请在 Neha 客户端查看并回答。提问编号 {tag}；也可回复 回答内容 {tag} 或 /skip {tag}。"
                )
            } else {
                // A Question is bare-answerable only when it is the Chat's only
                // waiting item; with another card waiting, tag it like a list.
                let tag = (shared || cross_bot || waiting_total(server, card.chat).await > 1)
                    .then(|| question_tag(*question));
                waiting_text(&WaitingCard::Question {
                    source: card.source.clone(),
                    tag,
                    text: text.clone(),
                    options: options.clone(),
                    detail: detail.clone(),
                })
            }
        }
        PendingCard::Credential { label, purpose, .. } => {
            if cross_bot {
                "有一条待处理请求，请在 Neha 客户端查看并回答。".to_owned()
            } else {
                waiting_text(&WaitingCard::Credential {
                    label: label.clone(),
                    purpose: purpose.clone(),
                })
            }
        }
        PendingCard::Takeover { text, .. } => {
            if cross_bot {
                "有一条待处理请求，请在 Neha 客户端查看并回答。".to_owned()
            } else {
                waiting_text(&WaitingCard::Takeover { text: text.clone() })
            }
        }
    };
    // An Approval names its Bot in the title; the other cards do not, so a
    // reply that switched its target Bot still says which Bot is waiting.
    if cross_bot && !matches!(card.card, PendingCard::Approval { .. }) {
        text = format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, card.bot).as_deref())
        );
    }
    text
}

/// Renders several cards from one connection's four-second window.
fn merged_waiting_text(cards: &[ReadyWaiting]) -> String {
    let batch = cards
        .iter()
        .map(|card| match &card.card {
            PendingCard::Approval {
                tool,
                summary,
                cautions,
                ..
            } => BatchCard::Approval {
                source: card.source.clone(),
                tag: card
                    .approval_tag
                    .clone()
                    .unwrap_or_else(|| "#A?".to_owned()),
                tool: tool.clone(),
                summary: summary.clone(),
                cautions: cautions.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Question { question, text, .. } => BatchCard::Question {
                source: card.source.clone(),
                tag: question_tag(*question),
                text: text.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Credential { label, .. } => BatchCard::Credential {
                source: card.source.clone(),
                label: label.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::Takeover { text, .. } => BatchCard::Takeover {
                source: card.source.clone(),
                text: text.clone(),
                cross_bot: card.cross_bot,
            },
        })
        .collect::<Vec<_>>();
    batch_waiting_text(&batch)
}

/// A short reason for one skipped waiting delivery, for the log only.
fn waiting_skip_reason(
    muted: bool,
    connection: &ChannelConnection,
    suppressed: bool,
) -> &'static str {
    if muted {
        "muted"
    } else if suppressed {
        "presence"
    } else if connection.sync_mode == SyncMode::WechatOnly {
        "wechat_only"
    } else if connection.status != ChannelStatus::Active {
        "inactive"
    } else {
        "window_closed"
    }
}

/// Returns whether a Run's wait is an unanswered takeover request that counts
/// as a pending item in the channel.
pub(crate) fn takeover_wait_pending(waiting: &neha_record::state::RunWaitView) -> bool {
    waiting.reason == RunWaitReason::Takeover
        && waiting.answer.is_none()
        && waiting.request.is_some()
}

/// Counts every item this Chat still waits on, not only Approvals.
///
/// A bare number answers the oldest Approval only when it is the Chat's only
/// waiting item; a Question or Credential request makes the number ambiguous.
async fn waiting_total(server: &SpaceServer, chat: Id) -> usize {
    let approvals = server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
                .count()
        });
    let vault = server
        .store
        .reader()
        .pending_vault_requests(None, Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.pending())
                .count()
        });
    server.state.read().map_or(approvals + vault, |state| {
        let questions = state
            .questions
            .values()
            .filter(|view| {
                view.chat == chat
                    && view.decision.is_none()
                    && view.answer.is_none()
                    && !view.closed
                    && !view.expired
            })
            .count();
        let takeover = state
            .runs
            .values()
            .filter(|view| {
                view.chat == chat && view.waiting.as_ref().is_some_and(takeover_wait_pending)
            })
            .count();
        approvals + questions + vault + takeover
    })
}

/// Counts the Approvals this Chat still waits on.
async fn pending_approvals_in_chat(server: &SpaceServer, chat: Id) -> usize {
    server
        .store
        .reader()
        .pending_approvals(Some(chat), false)
        .await
        .map_or(0, |rows| {
            rows.iter()
                .filter(|view| view.chat == chat && view.decided.is_none() && !view.expired)
                .count()
        })
}

/// Parses one waiting event into the fields every card needs.
///
/// A waiting card reads Hot state, where a pending Approval, Question, or
/// Credential request still lives. The id the event names must still be
/// pending, or an answer recorded before delivery makes the card stale.
async fn waiting_payload(server: &SpaceServer, event: &Event) -> Option<WaitingPayload> {
    match event.kind {
        EventKind::ApprovalRequested => {
            let data = serde_json::from_value::<ApprovalRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !approval_pending(server, data.approval).await {
                return None;
            }
            let lasting_scope = data
                .outgoing_draft
                .is_none()
                .then(|| lasting_scope_text(&data))
                .flatten();
            let summary = match &data.outgoing_draft {
                Some(draft) => format!("{}\n{}", data.summary.trim(), outgoing_draft_text(draft)),
                None => data.summary,
            };
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Approval {
                    approval: data.approval,
                    tool: data.tool,
                    summary,
                    cwd: data.cwd,
                    cautions: data.cautions,
                    lasting_scope,
                },
            })
        }
        EventKind::QuestionRequested => {
            let data = serde_json::from_value::<QuestionRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !question_pending(server, data.question) {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Question {
                    question: data.question,
                    text: data.input.text,
                    options: data.input.options.unwrap_or_default(),
                    detail: data.input.detail,
                },
            })
        }
        EventKind::VaultRequested => {
            let data = serde_json::from_value::<VaultRequested>(event.data.clone()).ok()?;
            if event.acting != Some(data.acting) {
                return None;
            }
            if !vault_request_pending(server, data.request).await {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Credential {
                    request: data.request,
                    label: data.label,
                    purpose: data.purpose,
                },
            })
        }
        EventKind::RunWaiting => {
            let data = serde_json::from_value::<RunWaiting>(event.data.clone()).ok()?;
            // Only a pending takeover request with a request id asks the User
            // for an answer; a control wait says the User already holds the screen.
            if data.reason != RunWaitReason::Takeover || data.answer.is_some() {
                return None;
            }
            let request = data.request?;
            let state = server.state.read().ok()?;
            let run = state.runs.get(&data.run)?;
            if run.quiet || run.subagent.is_some() {
                return None;
            }
            // The User answered or the Run resumed before delivery: the
            // request is no longer pending.
            let pending = run
                .waiting
                .as_ref()
                .is_some_and(|wait| takeover_wait_pending(wait) && wait.request == data.request);
            if !pending {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                source: String::new(),
                card: PendingCard::Takeover {
                    request,
                    text: data.text.unwrap_or_default(),
                },
            })
        }
        _ => None,
    }
}

/// The delivery one finished Run would produce, for the channel's tests.
#[cfg(feature = "test-support")]
pub async fn finished_run_for_test(server: &SpaceServer, data: &RunFinished) -> Option<(Id, Id)> {
    finished_run(server, data, None)
        .await
        .map(|run| (run.chat, run.bot))
}

/// Drives the real waiting delivery entry point for the channel's tests.
///
/// A true answer means the Event passed the permission gate: at least one
/// User in the Space may answer its card. A false answer is a stale, unknown,
/// or unauthorised Event. With no channel connection loaded, the gate still
/// answers from state, so a test proves the permission rule without sending.
#[cfg(feature = "test-support")]
pub async fn deliver_waiting_for_test(server: &Arc<SpaceServer>, event: &Event) -> bool {
    let Some(payload) = waiting_payload(server, event).await else {
        return false;
    };
    let facts = load_card_facts(server, &payload.card).await;
    let Ok(state) = server.state.read() else {
        return false;
    };
    !waiting_recipients_with(&state, &payload, &facts).is_empty()
}

/// Returns whether the Approval the event named still waits for an answer.
async fn approval_pending(server: &SpaceServer, approval: Id) -> bool {
    server
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .ok()
        .flatten()
        .is_some_and(|view| view.decided.is_none() && !view.expired)
}

/// Returns whether the Question the event named still waits for an answer.
fn question_pending(server: &SpaceServer, question: Id) -> bool {
    server.state.read().is_ok_and(|state| {
        state.questions.get(&question).is_some_and(|view| {
            view.pending()
                && state.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.question == Some(view.question)
                })
        })
    })
}

/// Returns whether the Credential request the event named still waits.
async fn vault_request_pending(server: &SpaceServer, request: Id) -> bool {
    server
        .store
        .reader()
        .vault_request(request)
        .await
        .ok()
        .flatten()
        .is_some_and(|view| view.pending())
}
