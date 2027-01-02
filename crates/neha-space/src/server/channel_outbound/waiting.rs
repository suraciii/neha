//! Blocking-card delivery: queued waiting cards, merged batches, recipient
//! permission checks, and the pending-card payloads they read.

use super::*;

/// One parsed waiting event before a connection recipient is chosen.
#[derive(Clone)]
pub(super) struct WaitingPayload {
    pub(super) run: Id,
    pub(super) chat: Id,
    pub(super) thread: Option<Id>,
    pub(super) bot: Id,
    pub(super) acting: Id,
    pub(super) source: String,
    pub(super) card: PendingCard,
}

impl WaitingPayload {
    /// Returns the stable identifier this card's deduplication uses.
    pub(super) fn key(&self) -> Id {
        match &self.card {
            PendingCard::Approval { approval, .. } => *approval,
            PendingCard::Question { question, .. } => *question,
            PendingCard::Credential { request, .. } => *request,
            PendingCard::ControlRequest { request, .. } => *request,
            PendingCard::SkillSave { message, .. } => *message,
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
        lasting_scope: Option<neha::record::ApprovalScope>,
        outgoing_draft: Option<Box<neha::record::OutgoingDraft>>,
    },
    Question {
        question: Id,
        text: String,
        options: Vec<String>,
        /// Whether the Question accepts several option numbers.
        multi: bool,
        /// The fields of a light form, empty for a single-option Question.
        fields: Vec<neha::record::QuestionField>,
        detail: Option<String>,
    },
    Credential {
        request: Id,
        label: String,
        purpose: String,
    },
    ControlRequest {
        request: Id,
        text: String,
    },
    /// A pending Skill draft the User saves or dismisses by its `#S<8hex>`
    /// tag. It lives in a one-to-one Chat and asks only its acting owner.
    SkillSave {
        /// The Message that staged the pending Card; its deduplication key.
        message: Id,
        /// The owner the Bot acts for, and the only User who may answer.
        acting: Id,
        /// The draft digest the Card refers to.
        draft: String,
        /// The plain-language title the Card shows.
        title: String,
        /// The one-line purpose the Card shows.
        description: String,
        /// The 3-5 plain-language steps the Card shows.
        summary_steps: Vec<String>,
        /// The library the saved Skill lands in.
        scope: neha::record::SkillLibrary,
        /// The script file names the draft carries, never their contents.
        script_names: Vec<String>,
        /// Why the draft needs the User's confirmation.
        reasons: Vec<neha::record::SkillSaveReason>,
        /// Whether saving updates an existing Skill.
        updated: bool,
    },
}

/// One card buffered for one connection recipient.
#[derive(Clone)]
pub(super) struct WaitingEntry {
    user: Id,
    payload: WaitingPayload,
}

impl WaitingEntry {
    /// Returns the User this entry may reach.
    pub(super) fn user(&self) -> Id {
        self.user
    }
}

/// One waiting card resolved against current state at flush time.
pub(super) struct ReadyWaiting {
    pub(super) run: Id,
    pub(super) chat: Id,
    pub(super) thread: Option<Id>,
    pub(super) bot: Id,
    pub(super) user: Id,
    pub(super) container: ContainerKind,
    pub(super) source: String,
    pub(super) run_locale: Option<String>,
    pub(super) muted: bool,
    pub(super) cross_bot: bool,
    pub(super) approval_tag: Option<String>,
    pub(super) card: PendingCard,
}

impl ReadyWaiting {
    /// Returns the stable identifier of the card this waiting entry carries.
    pub(super) fn key(&self) -> Id {
        match &self.card {
            PendingCard::Approval { approval, .. } => *approval,
            PendingCard::Question { question, .. } => *question,
            PendingCard::Credential { request, .. } => *request,
            PendingCard::ControlRequest { request, .. } => *request,
            PendingCard::SkillSave { message, .. } => *message,
        }
    }
}

/// SQL-loaded row for an Approval or Credential card so channel checks never
/// read evicted Hot `State::approvals` / `State::vault_requests`.
#[derive(Default)]
pub(super) struct CardFacts {
    pub(super) approval: Option<neha_record::state::ApprovalView>,
    pub(super) vault_request: Option<neha_record::state::VaultRequestView>,
    /// Whether the latest recorded Card for a Skill draft's digest still waits
    /// for the User. Loaded from the Chat's Messages because a pending Skill
    /// draft is not a Hot wait.
    pub(super) skill_save_pending: bool,
}

async fn load_card_facts(server: &SpaceServer, chat: Id, card: &PendingCard) -> CardFacts {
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
            skill_save_pending: false,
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
            skill_save_pending: false,
        },
        PendingCard::SkillSave { draft, .. } => CardFacts {
            approval: None,
            vault_request: None,
            // A Card whose latest state cannot be read is not answerable.
            skill_save_pending: crate::commands::skill_save::latest_card_is_pending(
                &server.store,
                chat,
                draft,
            )
            .await
            .unwrap_or(false),
        },
        PendingCard::Question { .. } | PendingCard::ControlRequest { .. } => CardFacts::default(),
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
            skill_save_pending: false,
        },
        // Hot State keeps no Vault requests; channel delivery loads the SQL
        // row through `load_card_facts`.
        PendingCard::Credential { .. }
        | PendingCard::Question { .. }
        | PendingCard::ControlRequest { .. }
        | PendingCard::SkillSave { .. } => CardFacts::default(),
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
                .is_some_and(|audience| audience.can_answer && audience.direct)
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
            state.question_audience(view, user).direct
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
        PendingCard::ControlRequest { request, .. } => {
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
            if waiting.reason != RunWaitReason::ControlRequest
                || waiting.answer.is_some()
                || waiting.request != Some(*request)
            {
                return false;
            }
            state.control_request_refusal(run, user).is_none()
        }
        PendingCard::SkillSave { acting, .. } => {
            // A Skill draft stays in its one-to-one Chat and is answered only
            // by the acting owner; the latest recorded Card for the digest
            // must still be pending.
            if state.container_kind(chat) != Some(ContainerKind::Chat) {
                return false;
            }
            if user != *acting {
                return false;
            }
            if state.chats.get(&chat).is_none_or(|view| view.owner != user) {
                return false;
            }
            facts.skill_save_pending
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

pub(super) fn waiting_recipients_with(
    state: &State,
    payload: &WaitingPayload,
    facts: &CardFacts,
) -> Vec<Id> {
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
            PendingCard::Credential { .. }
            | PendingCard::ControlRequest { .. }
            | PendingCard::SkillSave { .. } => Vec::new(),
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
///
/// A card the channel started answers right away through its own connection.
/// A proactive card follows the User's attention: while the User is looking
/// at its Conversation it is dropped, while a fresh lease elsewhere holds it
/// for the 60-second escalation window, and once the User has left it enters
/// the ordinary four-second batch.
pub(super) async fn enqueue_waiting(
    server: &Arc<SpaceServer>,
    event: &Event,
    batch: &mut WaitingBatch<WaitingEntry>,
    escalating: &mut WaitingBatch<WaitingEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let Some(payload) = waiting_payload(server, event).await else {
        return;
    };
    enqueue_waiting_payload(server, payload, batch, escalating, None, false).await;
}

/// Re-enqueues every still-pending blocking card after a restart so a card
/// that was held in memory (for example in the escalation window while the
/// User looked at Neha) is not lost when the process stopped.
///
/// Cards already recorded as delivered for a connection are skipped, so a
/// restart never re-sends a card the phone already holds.
pub(super) async fn enqueue_pending_cards(
    server: &Arc<SpaceServer>,
    batch: &mut WaitingBatch<WaitingEntry>,
    escalating: &mut WaitingBatch<WaitingEntry>,
) {
    if server.channels.ensure_loaded().await.is_err() {
        return;
    }
    let connections = server.channels.connections();
    if connections.is_empty() {
        return;
    }
    let mut delivered: HashMap<Id, Vec<DeliveredCard>> = HashMap::new();
    for connection in &connections {
        delivered.insert(
            connection.id,
            server
                .channels
                .delivered_cards_persisted(connection.id)
                .await,
        );
    }
    let approvals = server.store.reader().pending_approvals(None, false).await;
    let requests = server
        .store
        .reader()
        .pending_vault_requests(None, None, false)
        .await;
    let mut payloads: Vec<WaitingPayload> = Vec::new();
    {
        let Ok(state) = server.state.read() else {
            return;
        };
        let run_thread = |run: Id| -> Option<Id> {
            state
                .runs
                .get(&run)
                .and_then(|view| state.run_thread_id(view))
        };
        if let Ok(approvals) = approvals {
            for view in approvals {
                let lasting_scope = if view.outgoing_draft.is_none() {
                    lasting_scope_display_for_view(&view)
                } else {
                    None
                };
                payloads.push(WaitingPayload {
                    run: view.run,
                    chat: view.chat,
                    thread: run_thread(view.run),
                    bot: view.bot,
                    acting: view.acting,
                    source: String::new(),
                    card: PendingCard::Approval {
                        approval: view.approval,
                        tool: view.tool,
                        summary: view.summary,
                        cwd: view.cwd,
                        cautions: view.cautions,
                        lasting_scope,
                        outgoing_draft: view.outgoing_draft.map(Box::new),
                    },
                });
            }
        }
        if let Ok(requests) = requests {
            for view in requests {
                payloads.push(WaitingPayload {
                    run: view.run,
                    chat: view.chat,
                    thread: run_thread(view.run),
                    bot: view.bot,
                    acting: view.acting,
                    source: String::new(),
                    card: PendingCard::Credential {
                        request: view.request,
                        label: view.label,
                        purpose: view.purpose,
                    },
                });
            }
        }
        let questions: Vec<_> = state
            .questions
            .values()
            .filter(|view| {
                view.pending()
                    && state.runs.get(&view.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.question == Some(view.question)
                    })
            })
            .cloned()
            .collect();
        for view in questions {
            payloads.push(WaitingPayload {
                run: view.run,
                chat: view.chat,
                thread: run_thread(view.run),
                bot: view.bot,
                acting: view.acting,
                source: String::new(),
                card: PendingCard::Question {
                    question: view.question,
                    text: view.input.text,
                    options: view.input.options.unwrap_or_default(),
                    multi: view.input.multi.unwrap_or(false),
                    fields: view.input.fields.unwrap_or_default(),
                    detail: view.input.detail,
                },
            });
        }
        let takeovers: Vec<_> = state
            .runs
            .values()
            .filter_map(|run| {
                if run.status != RunStatus::Waiting || run.quiet || run.subagent.is_some() {
                    return None;
                }
                let wait = run.waiting.as_ref()?;
                if !control_request_wait_pending(wait) {
                    return None;
                }
                Some((
                    run.clone(),
                    wait.request?,
                    wait.text.clone().unwrap_or_default(),
                    state.run_thread_id(run),
                ))
            })
            .collect();
        for (run, request, text, thread) in takeovers {
            payloads.push(WaitingPayload {
                run: run.id,
                chat: run.chat,
                thread,
                bot: run.bot,
                acting: run.acting,
                source: String::new(),
                card: PendingCard::ControlRequest { request, text },
            });
        }
    }
    for payload in payloads {
        enqueue_waiting_payload(server, payload, batch, escalating, Some(&delivered), true).await;
    }
}

async fn enqueue_waiting_payload(
    server: &Arc<SpaceServer>,
    mut payload: WaitingPayload,
    batch: &mut WaitingBatch<WaitingEntry>,
    escalating: &mut WaitingBatch<WaitingEntry>,
    delivered: Option<&HashMap<Id, Vec<DeliveredCard>>>,
    startup_scan: bool,
) {
    let facts = load_card_facts(server, payload.chat, &payload.card).await;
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
    payload.source = source;
    let key = payload.key();
    let delivered_card = delivered_card_for_payload(&payload);
    let now = now_micros();
    let origin = if server
        .state
        .read()
        .is_ok_and(|state| state.container_kind(payload.chat) == Some(ContainerKind::Chat))
    {
        server
            .store
            .channels()
            .channel_run_origin(payload.run)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    for connection in server.channels.connections() {
        if !recipients.contains(&connection.user_id) {
            continue;
        }
        if let (Some(delivered), Some(card)) = (delivered, delivered_card.as_ref())
            && delivered
                .get(&connection.id)
                .is_some_and(|cards| cards.contains(card))
        {
            continue;
        }
        let user = connection.user_id;
        let started_here = origin == Some(connection.id);
        let route = waiting_route(
            started_here,
            server.presence.is_run_ui_interacted(payload.run),
            waiting_presence_viewing(&server.presence, user, payload.chat, payload.thread),
            server.presence.has_active_lease(user),
            startup_scan,
        );
        let entry = WaitingEntry {
            user,
            payload: payload.clone(),
        };
        match route {
            WaitingRoute::Origin | WaitingRoute::Immediate => {
                batch.push(connection.id, key, entry, now);
            }
            WaitingRoute::Escalating => escalating.push(connection.id, key, entry, now),
            WaitingRoute::Suppressed => {
                if started_here {
                    tracing::debug!(
                        target: "neha::channel",
                        event = "channel.delivery_skipped",
                        notice = "waiting",
                        reason = "ui_taken_over",
                        "a channel-started waiting card was taken over in Neha"
                    );
                }
            }
        }
    }
}

/// Maps one pending payload to the delivered-card registry key, or `None` when
/// the card has no registry row (a Skill draft).
fn delivered_card_for_payload(payload: &WaitingPayload) -> Option<DeliveredCard> {
    Some(match &payload.card {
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
        PendingCard::ControlRequest { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::ControlRequest,
            id: *request,
        },
        PendingCard::SkillSave { .. } => return None,
    })
}

/// Where one waiting card goes for one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitingRoute {
    /// The channel started the Run: answer on its own connection now.
    Origin,
    /// Enter the ordinary four-second batch.
    Immediate,
    /// Hold for the 60-second escalation window while the User is at a Neha
    /// client elsewhere.
    Escalating,
    /// Drop: the User is already looking at the card in Neha.
    Suppressed,
}

/// Chooses where a waiting card goes for one connection.
///
/// `origin` is whether this connection started the Run, `taken_over` whether
/// the User already answered it in a Neha client, `viewing` whether the User
/// looks at the card's Conversation in Neha right now, and `active_lease`
/// whether the User holds any fresh lease, focused or not. `startup_scan`
/// marks a card re-enqueued from the Record at startup: a cold Presence cannot
/// tell an absent desktop from one whose WebSocket has not reconnected yet, so
/// a non-origin startup card enters the escalation window instead of the
/// four-second batch.
pub(super) fn waiting_route(
    origin: bool,
    taken_over: bool,
    viewing: bool,
    active_lease: bool,
    startup_scan: bool,
) -> WaitingRoute {
    if origin {
        // A Run the channel started answers there unless the User already
        // took it over in Neha and is watching the Chat.
        if taken_over && viewing {
            return WaitingRoute::Suppressed;
        }
        return WaitingRoute::Origin;
    }
    if viewing {
        // The User is looking at this Conversation in Neha; the card is
        // already on the screen they are watching.
        return WaitingRoute::Suppressed;
    }
    if active_lease || startup_scan {
        return WaitingRoute::Escalating;
    }
    WaitingRoute::Immediate
}

/// Whether the User is viewing a waiting card's exact `(chat, thread)` target.
pub(super) fn waiting_presence_viewing(
    presence: &crate::presence::Presence,
    user: Id,
    chat: Id,
    thread: Option<Id>,
) -> bool {
    presence.viewing_thread(user, chat, thread)
}

/// Whether a fresh desktop lease covers a waiting card's `(chat, thread)`.
pub(super) fn waiting_presence_suppressed(
    presence: &crate::presence::Presence,
    user: Id,
    chat: Id,
    thread: Option<Id>,
) -> bool {
    presence.suppresses_thread(user, NoticeKind::Waiting, chat, thread)
}

/// Flushes every connection's four-second window that has elapsed.
pub(super) async fn flush_waiting(
    server: &Arc<SpaceServer>,
    batch: &mut WaitingBatch<WaitingEntry>,
    now: i64,
    deliveries: &mut DeliveryPool,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_waiting_connection(server, connection_id, entries, now, deliveries).await;
    }
}

/// Flushes every connection's 60-second escalation window that has elapsed.
///
/// Delivery rechecks the live record and presence: a card the User handled,
/// or one whose Conversation they now look at, drops silently; a card still
/// pending after sixty seconds with one active lease elsewhere reaches the
/// phone through the ordinary proactive matrix.
pub(super) async fn flush_escalating(
    server: &Arc<SpaceServer>,
    batch: &mut WaitingBatch<WaitingEntry>,
    now: i64,
    deliveries: &mut DeliveryPool,
) {
    for (connection_id, entries) in batch.due(now) {
        deliver_waiting_connection(server, connection_id, entries, now, deliveries).await;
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
    deliveries: &mut DeliveryPool,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, Some(deliveries)).await;
}

/// Graceful-stop variant: awaits the actual send inside the outbound task.
pub(super) async fn deliver_waiting_connection_waited(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
    now: i64,
) {
    deliver_waiting_connection_mode(server, connection_id, entries, now, None).await;
}

async fn deliver_waiting_connection_mode(
    server: &Arc<SpaceServer>,
    connection_id: Id,
    entries: Vec<WaitingEntry>,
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
    let mut ready = Vec::new();
    let mut entry_facts = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.user != connection.user_id {
            continue;
        }
        let facts = load_card_facts(server, entry.payload.chat, &entry.payload.card).await;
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
                .channels()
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
            if server.presence.suppresses_channel_run_thread(
                entry.run,
                entry.user,
                entry.chat,
                entry.thread,
            ) {
                tracing::debug!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = "ui_taken_over",
                    "a channel-started waiting card was taken over in Neha"
                );
                continue;
            }
            if connection.kind == ChannelKind::Weixin
                && connection.last_context_token.trim().is_empty()
            {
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
                waiting_presence_suppressed(&server.presence, entry.user, entry.chat, entry.thread);
            let window_open = connection.proactive_window_open(now);
            let decision = delivery_decision(DeliveryInput {
                origin: false,
                kind: DeliveryKind::Waiting,
                suppressed,
                muted: entry.muted,
                mode: connection.sync_mode,
                window_open,
                active: connection.status == ChannelStatus::Active,
            });
            if decision == Delivery::Skip {
                if connection.kind == ChannelKind::Weixin
                    && connection.status == ChannelStatus::Active
                    && connection.sync_mode == SyncMode::Smart
                    && !entry.muted
                    && !suppressed
                    && !window_open
                {
                    let locale = server
                        .channels
                        .resolve_locale(&connection, entry.run_locale.as_deref())
                        .await;
                    let (kind, summary) = missed_waiting_summary(&entry, locale);
                    server
                        .channels
                        .record_missed_notice_for_card(connection.id, entry.key(), kind, summary)
                        .await;
                }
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
    if let Some(deliveries) = deliveries {
        deliveries
            .spawn(deliver_waiting_task(server, connection, cards))
            .await;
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
                .channels()
                .channel_run_origin(entry.run)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let facts = load_card_facts(&server, entry.chat, &entry.card).await;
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
                waiting_presence_suppressed(&server.presence, entry.user, entry.chat, entry.thread),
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
            if server.presence.suppresses_channel_run_thread(
                entry.run,
                entry.user,
                entry.chat,
                entry.thread,
            ) {
                tracing::debug!(
                    target: "neha::channel",
                    event = "channel.delivery_skipped",
                    notice = "waiting",
                    reason = "ui_taken_over",
                    "a channel-started waiting card was taken over in Neha"
                );
                continue;
            }
            if current.kind == ChannelKind::Weixin && current.last_context_token.trim().is_empty() {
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
    let run_locale = live.iter().find_map(|entry| entry.run_locale.as_deref());
    let locale = server.channels.resolve_locale(&current, run_locale).await;
    if current.kind == ChannelKind::Telegram {
        let origin_url = deep_link_origin(&server);
        let mut sent_cards = Vec::new();
        for entry in &live {
            let (mut text, keyboard) =
                telegram_waiting_card(&server, entry, origin_url.as_deref(), locale).await;
            if let Some(origin) = origin_url.as_deref()
                && !keyboard.rows.iter().flatten().any(|b| b.url.is_some())
            {
                text.push('\n');
                text.push_str(origin);
            }
            match send_telegram_card_inner(&server, &current, &text, &keyboard).await {
                Ok(message_id) => {
                    // A Skill draft answers by text with its tag and has no
                    // buttons to settle, so it keeps no delivered-card row.
                    if let Some(delivered) = delivered_card_for(entry) {
                        sent_cards.push((delivered, entry.chat, Some(message_id.to_string())));
                    }
                }
                Err(error) => tracing::warn!(
                    target: "neha::channel",
                    event = "channel.delivery_failed",
                    notice = "waiting",
                    error = %error,
                    "a Telegram waiting card could not be sent"
                ),
            }
        }
        if !sent_cards.is_empty() {
            server
                .channels
                .record_delivered_persisted(current.id, &sent_cards)
                .await;
        }
        return;
    }
    let mut text = if live.len() == 1 {
        single_waiting_text(&server, &live[0], locale).await
    } else {
        merged_waiting_text(&live, locale)
    };
    if let Some(origin) = deep_link_origin(&server) {
        text.push('\n');
        text.push_str(&origin);
    }
    match send_text_inner(&server, &current, &text).await {
        Ok(()) => {
            let delivered: Vec<(DeliveredCard, Id, Option<String>)> = live
                .iter()
                .filter_map(|entry| {
                    delivered_card_for(entry).map(|delivered| (delivered, entry.chat, None))
                })
                .collect();
            server
                .channels
                .record_delivered_persisted(current.id, &delivered)
                .await;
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

/// Renders one waiting card plus its native Telegram Inline Keyboard.
async fn telegram_waiting_card(
    server: &SpaceServer,
    card: &ReadyWaiting,
    origin: Option<&str>,
    locale: ChannelLocale,
) -> (String, InlineKeyboard) {
    let shared = card.container != ContainerKind::Chat;
    let mut rows: Vec<Vec<InlineButton>> = Vec::new();
    let text = match &card.card {
        PendingCard::Approval {
            approval,
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            outgoing_draft,
        } => {
            let tag = card
                .approval_tag
                .clone()
                .unwrap_or_else(|| "#A?".to_owned());
            let mut out = match locale {
                ChannelLocale::Zh => format!("[{}] 审批请求 ({tag})", card.source),
                ChannelLocale::En => format!("[{}] Approval request ({tag})", card.source),
            };
            if !tool.trim().is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n工具：{}", tool.trim())),
                    ChannelLocale::En => out.push_str(&format!("\nTool: {}", tool.trim())),
                }
            }
            let summary_text = match outgoing_draft {
                Some(draft) => format!(
                    "{}\n{}",
                    summary.trim(),
                    outgoing_draft_text_for(draft, locale)
                ),
                None => summary.trim().to_owned(),
            };
            if !summary_text.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n内容：{summary_text}")),
                    ChannelLocale::En => out.push_str(&format!("\nAction: {summary_text}")),
                }
            }
            if let Some(cwd) = cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n运行于 {cwd}")),
                    ChannelLocale::En => out.push_str(&format!("\nDirectory: {cwd}")),
                }
            }
            if !cautions.is_empty() {
                let sep = if locale == ChannelLocale::Zh {
                    "；"
                } else {
                    "; "
                };
                let labels = cautions
                    .iter()
                    .map(|c| copy::caution_text(locale, *c))
                    .collect::<Vec<_>>()
                    .join(sep);
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n注意：{labels}")),
                    ChannelLocale::En => out.push_str(&format!("\nCaution: {labels}")),
                }
            }
            if let Some(scope) = lasting_scope.as_ref().filter(|_| !shared) {
                let scope_label = copy::scope_text(locale, scope);
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n总是允许涵盖：{scope_label}")),
                    ChannelLocale::En => {
                        out.push_str(&format!("\nAlways allow scope: {scope_label}"))
                    }
                }
            }
            let mut action_row = vec![InlineButton::callback(
                copy::button_allow_once(locale),
                format!("a:{approval}:1"),
            )];
            if lasting_scope.is_some() && !shared {
                action_row.push(InlineButton::callback(
                    copy::button_always_allow(locale),
                    format!("a:{approval}:2"),
                ));
            }
            action_row.push(InlineButton::callback(
                copy::button_deny(locale),
                format!("a:{approval}:0"),
            ));
            rows.push(action_row);
            out
        }
        PendingCard::Question {
            question,
            text,
            options,
            multi,
            fields,
            detail,
        } => {
            if *multi || !fields.is_empty() {
                // A multiple-choice Question or a light form falls back to
                // plain text: callbacks only settle a single-choice Question.
                waiting_text_for(
                    &WaitingCard::Question {
                        source: card.source.clone(),
                        tag: Some(question_tag(*question)),
                        text: text.clone(),
                        options: options.clone(),
                        multi: *multi,
                        fields: fields.clone(),
                        detail: detail.clone(),
                    },
                    locale,
                )
            } else {
                let tag = question_tag(*question);
                let mut out = match locale {
                    ChannelLocale::Zh => format!("[{}] 提问 ({tag})\n{}", card.source, text.trim()),
                    ChannelLocale::En => {
                        format!("[{}] Question ({tag})\n{}", card.source, text.trim())
                    }
                };
                if let Some(detail) = detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!("\n说明：{detail}")),
                        ChannelLocale::En => out.push_str(&format!("\nDetail: {detail}")),
                    }
                }
                if options.is_empty() {
                    match locale {
                        ChannelLocale::Zh => {
                            out.push_str(&format!("\n请直接回复文字，或回复 回答内容 {tag}。"))
                        }
                        ChannelLocale::En => {
                            out.push_str(&format!("\nReply with text, or <answer> {tag}."))
                        }
                    }
                }
                rows = question_inline_rows(*question, options, *multi, fields, locale);
                out
            }
        }
        PendingCard::Credential {
            request,
            label,
            purpose,
        } => {
            let vtag = vault_tag(*request);
            let label = label.trim();
            let purpose = purpose.trim();
            let mut out = match (locale, label.is_empty()) {
                (ChannelLocale::Zh, true) => format!("凭证请求 ({vtag})"),
                (ChannelLocale::Zh, false) => format!("凭证请求 ({vtag})：{label}"),
                (ChannelLocale::En, true) => format!("Credential request ({vtag})"),
                (ChannelLocale::En, false) => format!("Credential request ({vtag}): {label}"),
            };
            if !purpose.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("（{purpose}）")),
                    ChannelLocale::En => out.push_str(&format!(" ({purpose})")),
                }
            }
            match locale {
                ChannelLocale::Zh => {
                    out.push_str("\n为保障安全，请仅在 Neha 客户端填写密钥，切勿在此聊天中发送明文密钥。")
                }
                ChannelLocale::En => out.push_str(
                    "\nFor security, enter secrets only in the Neha client. Never type secrets in Telegram.",
                ),
            }
            let mut row = Vec::new();
            if let Some(origin) = origin {
                row.push(InlineButton::url(
                    copy::button_open_vault(locale),
                    origin.trim_end_matches('/'),
                ));
            }
            row.push(InlineButton::callback(
                copy::button_deny(locale),
                format!("v:{request}:0"),
            ));
            rows.push(row);
            out
        }
        PendingCard::ControlRequest { request, text } => {
            let ttag = control_request_tag(*request);
            let text = text.trim();
            let out = match (locale, text.is_empty()) {
                (ChannelLocale::Zh, true) => format!("请求控制屏幕 ({ttag})"),
                (ChannelLocale::Zh, false) => format!("请求控制屏幕 ({ttag})：{text}"),
                (ChannelLocale::En, true) => format!("Screen control request ({ttag})"),
                (ChannelLocale::En, false) => format!("Screen control request ({ttag}): {text}"),
            };
            let mut row = Vec::new();
            if let Some(origin) = origin {
                row.push(InlineButton::url(
                    copy::button_open_control_request(locale),
                    origin.trim_end_matches('/'),
                ));
            }
            row.push(InlineButton::callback(
                copy::button_decline(locale),
                format!("t:{request}:0"),
            ));
            rows.push(row);
            out
        }
        PendingCard::SkillSave { .. } => {
            // A Skill draft is answered only by text with its `#S` tag; it
            // offers no inline buttons.
            skill_save_waiting_text(card, locale)
        }
    };
    let text = if card.cross_bot && !matches!(card.card, PendingCard::Approval { .. }) {
        format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, card.bot).as_deref())
        )
    } else {
        text
    };
    (text, InlineKeyboard { rows })
}

/// The Inline Keyboard rows one Question offers in Telegram.
///
/// Only a single-choice Question or an open text Question gets buttons: a
/// multiple-choice Question or a light form answers by plain text, so it shows
/// no inline options (and no Skip button) and keeps only its message.
pub(super) fn question_inline_rows(
    question: Id,
    options: &[String],
    multi: bool,
    fields: &[neha::record::QuestionField],
    locale: ChannelLocale,
) -> Vec<Vec<InlineButton>> {
    if multi || !fields.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for (index, option) in options.iter().enumerate() {
        let label = short_field(option, 40).unwrap_or_else(|| format!("{}", index + 1));
        rows.push(vec![InlineButton::callback(
            format!("{}. {label}", index + 1),
            format!("q:{question}:{index}"),
        )]);
    }
    rows.push(vec![InlineButton::callback(
        copy::button_skip(locale),
        format!("q:{question}:s"),
    )]);
    rows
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
            outgoing_draft,
            ..
        } => {
            let view = facts
                .approval
                .as_ref()
                .filter(|view| view.approval == *approval)?;
            let audience = state.approval_audience(view, user)?;
            if !audience.can_answer || !audience.direct {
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
                outgoing_draft: outgoing_draft.clone(),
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
            if !state.question_audience(view, user).direct {
                return None;
            }
            PendingCard::Question {
                question: *question,
                text: view.input.text.clone(),
                options: view.input.options.clone().unwrap_or_default(),
                multi: view.input.multi.unwrap_or(false),
                fields: view.input.fields.clone().unwrap_or_default(),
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
        PendingCard::ControlRequest { request, text } => {
            if container != ContainerKind::Chat {
                return None;
            }
            PendingCard::ControlRequest {
                request: *request,
                text: text.clone(),
            }
        }
        PendingCard::SkillSave {
            message,
            acting,
            draft,
            title,
            description,
            summary_steps,
            scope,
            script_names,
            reasons,
            updated,
        } => {
            if container != ContainerKind::Chat || user != *acting || !facts.skill_save_pending {
                return None;
            }
            PendingCard::SkillSave {
                message: *message,
                acting: *acting,
                draft: draft.clone(),
                title: title.clone(),
                description: description.clone(),
                summary_steps: summary_steps.clone(),
                scope: *scope,
                script_names: script_names.clone(),
                reasons: reasons.clone(),
                updated: *updated,
            }
        }
    };
    let run_locale = state
        .runs
        .get(&payload.run)
        .and_then(|run| run.locale.clone());
    Some(ReadyWaiting {
        run: payload.run,
        chat: payload.chat,
        thread: payload.thread,
        bot: payload.bot,
        user,
        container,
        source: payload.source.clone(),
        run_locale,
        muted,
        cross_bot,
        approval_tag: None,
        card,
    })
}

/// Returns a short, desensitized summary of one skipped waiting card for
/// `channel_missed_notices` (never carrying Vault values or sensitive details).
fn missed_waiting_summary(card: &ReadyWaiting, locale: ChannelLocale) -> (&'static str, String) {
    let source = card.source.trim();
    match &card.card {
        PendingCard::Approval { tool, .. } => {
            let tool_name = short_field(tool, 40).unwrap_or_default();
            let text = match (locale, tool_name.is_empty()) {
                (ChannelLocale::Zh, false) => format!("[{source}] 待审批（{tool_name}）"),
                (ChannelLocale::Zh, true) => format!("[{source}] 待审批请求"),
                (ChannelLocale::En, false) => format!("[{source}] Approval waiting ({tool_name})"),
                (ChannelLocale::En, true) => format!("[{source}] Approval waiting"),
            };
            ("approval", text)
        }
        PendingCard::Question { .. } => {
            let summary = match locale {
                ChannelLocale::Zh => format!("[{source}] 待回答提问"),
                ChannelLocale::En => format!("[{source}] Question waiting"),
            };
            ("question", summary)
        }
        PendingCard::Credential { label, .. } => {
            let name = short_field(label, 50).unwrap_or_default();
            let summary = match (locale, name.is_empty()) {
                (ChannelLocale::Zh, false) => format!("[{source}] 凭证请求：{name}"),
                (ChannelLocale::Zh, true) => format!("[{source}] 凭证请求"),
                (ChannelLocale::En, false) => format!("[{source}] Credential request: {name}"),
                (ChannelLocale::En, true) => format!("[{source}] Credential request"),
            };
            ("credential", summary)
        }
        PendingCard::ControlRequest { .. } => {
            let summary = match locale {
                ChannelLocale::Zh => format!("[{source}] 请求控制屏幕"),
                ChannelLocale::En => format!("[{source}] Screen control requested"),
            };
            ("control_request", summary)
        }
        PendingCard::SkillSave { title, .. } => {
            let name = short_field(title, 50).unwrap_or_default();
            let summary = match (locale, name.is_empty()) {
                (ChannelLocale::Zh, false) => format!("[{source}] 待确认技能：{name}"),
                (ChannelLocale::Zh, true) => format!("[{source}] 待确认技能"),
                (ChannelLocale::En, false) => format!("[{source}] Skill waiting: {name}"),
                (ChannelLocale::En, true) => format!("[{source}] Skill waiting"),
            };
            ("skill", summary)
        }
    }
}

/// Maps one resolved waiting card to the delivered-card registry key.
///
/// A pending Skill draft returns `None`: it offers no inline buttons to clear
/// and never settles a bare reply, so it is not part of the registry.
fn delivered_card_for(card: &ReadyWaiting) -> Option<DeliveredCard> {
    Some(match &card.card {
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
        PendingCard::ControlRequest { request, .. } => DeliveredCard {
            kind: DeliveredCardKind::ControlRequest,
            id: *request,
        },
        PendingCard::SkillSave { .. } => return None,
    })
}

/// Renders one card that arrived alone in a connection's batch.
async fn single_waiting_text(
    server: &SpaceServer,
    card: &ReadyWaiting,
    locale: ChannelLocale,
) -> String {
    let shared = card.container != ContainerKind::Chat;
    let cross_bot = card.cross_bot;
    let mut text = match &card.card {
        PendingCard::Approval {
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            outgoing_draft,
            ..
        } => {
            let pending = pending_approvals_in_chat(server, card.chat).await;
            let single = !shared && !cross_bot && waiting_total(server, card.chat).await == 1;
            let localized_summary = match outgoing_draft {
                Some(draft) => format!(
                    "{}\n{}",
                    summary.trim(),
                    outgoing_draft_text_for(draft, locale)
                ),
                None => summary.clone(),
            };
            waiting_text_for(
                &WaitingCard::Approval {
                    source: card.source.clone(),
                    tag: card
                        .approval_tag
                        .clone()
                        .unwrap_or_else(|| "#A?".to_owned()),
                    tool: tool.clone(),
                    summary: localized_summary,
                    cwd: cwd.clone(),
                    cautions: cautions.clone(),
                    lasting_scope: lasting_scope
                        .as_ref()
                        .map(|scope| copy::scope_text(locale, scope)),
                    pending,
                    single,
                    cross_bot,
                    shared,
                },
                locale,
            )
        }
        PendingCard::Question {
            question,
            text,
            options,
            multi,
            fields,
            detail,
        } => {
            if cross_bot {
                let tag = question_tag(*question);
                match locale {
                    ChannelLocale::Zh => format!(
                        "有一条待处理请求，请在 Neha 客户端查看并回答。提问编号 {tag}；也可回复 回答内容 {tag} 或 /skip {tag}。"
                    ),
                    ChannelLocale::En => format!(
                        "A question is waiting in Neha ({tag}). Reply <answer> {tag} or /skip {tag}."
                    ),
                }
            } else {
                let tag = (shared || cross_bot || waiting_total(server, card.chat).await > 1)
                    .then(|| question_tag(*question));
                waiting_text_for(
                    &WaitingCard::Question {
                        source: card.source.clone(),
                        tag,
                        text: text.clone(),
                        options: options.clone(),
                        multi: *multi,
                        fields: fields.clone(),
                        detail: detail.clone(),
                    },
                    locale,
                )
            }
        }
        PendingCard::Credential {
            request,
            label,
            purpose,
        } => {
            let vtag = vault_tag(*request);
            if cross_bot {
                match locale {
                    ChannelLocale::Zh => format!(
                        "有一条待处理凭证请求 ({vtag})，请在 Neha 客户端查看并填写；回复 0 {vtag} 拒绝。"
                    ),
                    ChannelLocale::En => format!(
                        "A credential request ({vtag}) is waiting in Neha; reply 0 {vtag} to decline."
                    ),
                }
            } else {
                let tag = (waiting_total(server, card.chat).await > 1).then_some(vtag);
                waiting_text_for(
                    &WaitingCard::Credential {
                        tag,
                        label: label.clone(),
                        purpose: purpose.clone(),
                    },
                    locale,
                )
            }
        }
        PendingCard::ControlRequest { request, text } => {
            let ttag = control_request_tag(*request);
            if cross_bot {
                match locale {
                    ChannelLocale::Zh => format!(
                        "有一条待处理控制请求 ({ttag})，请在 Neha 客户端查看；回复 0 {ttag} 暂不。"
                    ),
                    ChannelLocale::En => format!(
                        "A control request ({ttag}) is waiting in Neha; reply 0 {ttag} to decline."
                    ),
                }
            } else {
                let tag = (waiting_total(server, card.chat).await > 1).then_some(ttag);
                waiting_text_for(
                    &WaitingCard::ControlRequest {
                        tag,
                        text: text.clone(),
                    },
                    locale,
                )
            }
        }
        PendingCard::SkillSave { .. } => skill_save_waiting_text(card, locale),
    };
    if cross_bot && !matches!(card.card, PendingCard::Approval { .. }) {
        text = format!(
            "{}{text}",
            cross_bot_prefix(bot_display_name(server, card.bot).as_deref())
        );
    }
    text
}

/// Renders several cards from one connection's four-second window.
fn merged_waiting_text(cards: &[ReadyWaiting], locale: ChannelLocale) -> String {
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
            PendingCard::Credential { request, label, .. } => BatchCard::Credential {
                source: card.source.clone(),
                tag: vault_tag(*request),
                label: label.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::ControlRequest { request, text } => BatchCard::ControlRequest {
                source: card.source.clone(),
                tag: control_request_tag(*request),
                text: text.clone(),
                cross_bot: card.cross_bot,
            },
            PendingCard::SkillSave {
                draft,
                title,
                script_names,
                updated,
                ..
            } => BatchCard::SkillSave {
                source: card.source.clone(),
                tag: skill_draft_tag(draft),
                title: title.clone(),
                scripts: script_names.len(),
                updated: *updated,
                cross_bot: card.cross_bot,
            },
        })
        .collect::<Vec<_>>();
    batch_waiting_text_for(&batch, locale)
}

/// Renders one pending Skill draft for a plain-text channel message.
///
/// The tag is always shown: a Skill draft answers only with `1 #S<tag>` or
/// `0 #S<tag>`, never a bare number. A draft that reached another Bot's
/// connection only points at the client.
fn skill_save_waiting_text(card: &ReadyWaiting, locale: ChannelLocale) -> String {
    let PendingCard::SkillSave {
        draft,
        title,
        description,
        summary_steps,
        scope,
        script_names,
        reasons,
        updated,
        ..
    } = &card.card
    else {
        return String::new();
    };
    let tag = skill_draft_tag(draft);
    if card.cross_bot {
        return match locale {
            ChannelLocale::Zh => format!("有一条待确认技能 ({tag})，请在 Neha 客户端查看并处理。"),
            ChannelLocale::En => {
                format!("A skill draft ({tag}) is waiting in Neha; open Neha to review it.")
            }
        };
    }
    waiting_text_for(
        &WaitingCard::SkillSave {
            source: card.source.clone(),
            tag,
            title: title.clone(),
            description: description.clone(),
            summary_steps: summary_steps.clone(),
            scope: *scope,
            script_names: script_names.clone(),
            reasons: reasons.clone(),
            updated: *updated,
        },
        locale,
    )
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
pub(crate) fn control_request_wait_pending(waiting: &neha_record::state::RunWaitView) -> bool {
    waiting.reason == RunWaitReason::ControlRequest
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
                view.chat == chat
                    && view
                        .waiting
                        .as_ref()
                        .is_some_and(control_request_wait_pending)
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
pub(super) async fn waiting_payload(server: &SpaceServer, event: &Event) -> Option<WaitingPayload> {
    // Unlike push.rs, a Group root-anchored Run keeps its Thread id here: its
    // QuestionCard renders in that Thread root, so the waiting card belongs to
    // the Thread the User opens rather than the Group main stream. A legacy
    // root-anchored Board Run without a stored thread_id stays on the main
    // stream.
    let run_thread = |run: Id| -> Option<Id> {
        server.state.read().ok().and_then(|state| {
            state
                .runs
                .get(&run)
                .and_then(|view| state.run_thread_id(view))
        })
    };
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
                .then(|| lasting_scope_display_for(&data))
                .flatten();
            Some(WaitingPayload {
                run: data.run,
                chat: data.chat,
                thread: run_thread(data.run),
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Approval {
                    approval: data.approval,
                    tool: data.tool,
                    summary: data.summary,
                    cwd: data.cwd,
                    cautions: data.cautions,
                    lasting_scope,
                    outgoing_draft: data.outgoing_draft.map(Box::new),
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
                thread: run_thread(data.run),
                bot: data.bot,
                acting: data.acting,
                source: String::new(),
                card: PendingCard::Question {
                    question: data.question,
                    text: data.input.text,
                    options: data.input.options.unwrap_or_default(),
                    multi: data.input.multi.unwrap_or(false),
                    fields: data.input.fields.unwrap_or_default(),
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
                thread: run_thread(data.run),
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
            if data.reason != RunWaitReason::ControlRequest || data.answer.is_some() {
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
            let pending = run.waiting.as_ref().is_some_and(|wait| {
                control_request_wait_pending(wait) && wait.request == data.request
            });
            if !pending {
                return None;
            }
            Some(WaitingPayload {
                run: data.run,
                chat: run.chat,
                thread: state.run_thread_id(run),
                bot: run.bot,
                acting: run.acting,
                source: String::new(),
                card: PendingCard::ControlRequest {
                    request,
                    text: data.text.unwrap_or_default(),
                },
            })
        }
        EventKind::MessageAdded => skill_save_pending_event(event),
        _ => None,
    }
}

/// Returns whether one Message event may stage a pending `skill_save` Card.
///
/// The cheap JSON probe keeps the waiting path off ordinary Messages; the
/// full parse in `skill_save_pending_event` still validates every field.
pub(super) fn is_pending_skill_save_event(event: &Event) -> bool {
    event.data.get("card").is_some_and(|card| {
        card.get("kind").and_then(serde_json::Value::as_str) == Some(SKILL_SAVE_CARD_KIND)
            && card
                .get("input")
                .and_then(|input| input.get("state"))
                .and_then(serde_json::Value::as_str)
                == Some("pending")
    })
}

/// Parses one `MessageAdded` that stages a pending `skill_save` Card into the
/// waiting payload it asks for.
///
/// Only a Bot Card in a one-to-one Chat qualifies: it names its acting owner
/// and the Run that proposed it, and the owner answers it by `#S` tag.
pub(super) fn skill_save_pending_event(event: &Event) -> Option<WaitingPayload> {
    let data = serde_json::from_value::<MessageAdded>(event.data.clone()).ok()?;
    let card = data.card.as_ref()?;
    if card.kind != SKILL_SAVE_CARD_KIND {
        return None;
    }
    let input = card.input.as_ref()?;
    let reference = SkillSaveCardReference::from_json_value(input).ok()?;
    if reference.state != SkillSaveCardState::Pending {
        return None;
    }
    let Author::Bot(bot) = event.author else {
        return None;
    };
    let acting = event.acting?;
    let run = data.run?;
    Some(WaitingPayload {
        run,
        chat: data.chat,
        // A Skill draft stays in a 1:1 Chat, which has no Thread.
        thread: None,
        bot,
        acting,
        source: String::new(),
        card: PendingCard::SkillSave {
            message: data.message,
            acting,
            draft: reference.draft,
            title: reference.title,
            description: reference.description,
            summary_steps: reference.summary_steps,
            scope: reference.scope,
            script_names: reference.script_names,
            reasons: reference.reasons,
            updated: reference.updated,
        },
    })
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
    let facts = load_card_facts(server, payload.chat, &payload.card).await;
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
