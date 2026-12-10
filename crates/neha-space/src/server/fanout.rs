//! Per-connection realtime event fanout.
//!
//! The record remains the authority for recovery. Live delivery only queues an
//! `Arc<Event>` for connections whose account may be interested; the subscription
//! consumer still applies the authoritative visibility rules and capability
//! projection before anything reaches the socket.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{
    Author, BotAccess, Event, EventKind, GroupMemberRef, GroupPrincipal, PageAccess,
};
use neha::seq::Seq;
use serde_json::Value;
use tokio::sync::{Notify, broadcast, mpsc, mpsc::error::TrySendError};

use crate::state::State;

/// The fixed live queue capacity for one WebSocket subscription.
pub(crate) const CONNECTION_QUEUE_CAPACITY: usize = 256;

/// One accepted WebSocket connection, independent of its authenticated session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ConnectionId(Id);

impl ConnectionId {
    /// Allocates a connection identity.
    pub(crate) fn new() -> Self {
        Self(Id::new())
    }

    /// Returns the identity shared with Presence and command contexts.
    pub(crate) fn id(self) -> Id {
        self.0
    }
}

impl Default for ConnectionId {
    fn default() -> Self {
        Self::new()
    }
}

/// The queue handles one subscription consumer owns.
pub(crate) struct SubscriptionQueue {
    /// Events queued for this connection.
    pub(crate) receiver: mpsc::Receiver<LiveItem>,
    /// Wakes the consumer when a publisher had to drop an event.
    pub(crate) notify: Arc<Notify>,
    /// Whether at least one live event was dropped since the last recovery.
    pub(crate) overflow: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    subscribed_generation: u64,
}

/// One ordered live item. Skipped items advance a cursor without copying an
/// event payload that the connection's rules or capabilities cannot show.
#[derive(Debug)]
pub(crate) enum LiveItem {
    /// A candidate event that still needs final visibility projection, plus
    /// optional pre-eviction routing facts for Runs or Cards evicted on commit.
    Event(Arc<Event>, Option<Arc<crate::commit::CommitRoutingMeta>>),
    /// An event that is not a candidate for this connection.
    Skipped(Seq),
}

impl SubscriptionQueue {
    /// Takes the overflow signal left by a publisher. The caller rebuilds from
    /// the record before consuming anything that was already buffered.
    pub(crate) fn take_overflow(&mut self) -> bool {
        if !self
            .overflow
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return false;
        }
        while self.receiver.try_recv().is_ok() {}
        true
    }

    /// Whether this queue still belongs to the connection's current subscription.
    pub(crate) fn is_current(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && self.generation.load(Ordering::Acquire) == self.subscribed_generation
    }
}

impl Drop for SubscriptionQueue {
    fn drop(&mut self) {
        // A replaced subscription owns an older generation. Only the current
        // consumer may deactivate the connection when it exits.
        if self.generation.load(Ordering::Acquire) == self.subscribed_generation {
            self.active.store(false, Ordering::Release);
        }
    }
}

struct Connection {
    account: Id,
    session: Id,
    capabilities: Arc<HashSet<String>>,
    sender: Option<mpsc::Sender<LiveItem>>,
    notify: Arc<Notify>,
    overflow: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
}

#[derive(Default)]
struct Registry {
    connections: HashMap<ConnectionId, Connection>,
    by_account: HashMap<Id, HashSet<ConnectionId>>,
}

/// The live connection registry and its non-blocking publishers.
#[derive(Default)]
pub struct FanoutRouter {
    registry: Mutex<Registry>,
}

impl FanoutRouter {
    /// Registers a connection after its Hello, before its first Subscribe.
    pub(crate) fn register(
        &self,
        id: ConnectionId,
        account: Id,
        session: Id,
        capabilities: Arc<HashSet<String>>,
    ) {
        let mut registry = self.registry.lock().expect("fanout registry");
        if let Some(previous) = registry.connections.remove(&id) {
            let remove_account = if let Some(ids) = registry.by_account.get_mut(&previous.account) {
                ids.remove(&id);
                ids.is_empty()
            } else {
                false
            };
            if remove_account {
                registry.by_account.remove(&previous.account);
            }
            previous.active.store(false, Ordering::Release);
        }
        registry.connections.insert(
            id,
            Connection {
                account,
                session,
                capabilities,
                sender: None,
                notify: Arc::new(Notify::new()),
                overflow: Arc::new(AtomicBool::new(false)),
                active: Arc::new(AtomicBool::new(false)),
                generation: Arc::new(AtomicU64::new(0)),
            },
        );
        registry.by_account.entry(account).or_default().insert(id);
    }

    /// Replaces one connection's queue and activates it for a Subscribe.
    pub(crate) fn subscribe(
        &self,
        id: ConnectionId,
        capabilities: Arc<HashSet<String>>,
    ) -> Option<SubscriptionQueue> {
        let mut registry = self.registry.lock().expect("fanout registry");
        let connection = registry.connections.get_mut(&id)?;
        let (sender, receiver) = mpsc::channel::<LiveItem>(CONNECTION_QUEUE_CAPACITY);
        let generation = connection.generation.fetch_add(1, Ordering::AcqRel) + 1;
        connection.capabilities = capabilities;
        connection.sender = Some(sender);
        connection.overflow.store(false, Ordering::Release);
        connection.active.store(true, Ordering::Release);
        Some(SubscriptionQueue {
            receiver,
            notify: Arc::clone(&connection.notify),
            overflow: Arc::clone(&connection.overflow),
            active: Arc::clone(&connection.active),
            generation: Arc::clone(&connection.generation),
            subscribed_generation: generation,
        })
    }

    /// Removes exactly one connection. Repeated teardown is harmless.
    pub(crate) fn unregister(&self, id: ConnectionId) {
        let mut registry = self.registry.lock().expect("fanout registry");
        let Some(connection) = registry.connections.remove(&id) else {
            return;
        };
        connection.active.store(false, Ordering::Release);
        let remove_account = if let Some(ids) = registry.by_account.get_mut(&connection.account) {
            ids.remove(&id);
            ids.is_empty()
        } else {
            false
        };
        if remove_account {
            registry.by_account.remove(&connection.account);
        }
    }

    /// Drops every registered connection when a Space closes.
    pub(crate) fn clear(&self) {
        let mut registry = self.registry.lock().expect("fanout registry");
        for connection in registry.connections.values() {
            connection.active.store(false, Ordering::Release);
        }
        registry.connections.clear();
        registry.by_account.clear();
    }

    /// Returns the live Session identifiers registered for one Account.
    pub(crate) fn sessions_for_account(&self, account: Id) -> Vec<Id> {
        let registry = self.registry.lock().expect("fanout registry");
        registry
            .by_account
            .get(&account)
            .into_iter()
            .flatten()
            .filter_map(|id| {
                registry
                    .connections
                    .get(id)
                    .map(|connection| connection.session)
            })
            .collect()
    }

    /// Returns the number of registered connections for lifecycle tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn connection_count(&self) -> usize {
        self.registry
            .lock()
            .expect("fanout registry")
            .connections
            .len()
    }

    /// Returns the number of subscriptions still accepting live items.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn active_connection_count(&self) -> usize {
        self.registry
            .lock()
            .expect("fanout registry")
            .connections
            .values()
            .filter(|connection| connection.active.load(Ordering::Acquire))
            .count()
    }

    /// Queues one event for every active candidate connection without waiting.
    fn enqueue_with_routing(
        &self,
        state: crate::state::StateRef<'_>,
        event: &Event,
        routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
    ) {
        let candidates = match state.read() {
            Ok(state) => candidate_accounts_with_routing(event, &state, routing.map(Arc::as_ref)),
            // A poisoned state is fatal and has already closed the Space. The
            // only safe audience is none: falling back to `None` here would
            // mean "everyone" and broadcast an event past its visibility rule.
            Err(_) => return,
        };
        let event = Arc::new(event.clone());
        let mut registry = self.registry.lock().expect("fanout registry");
        let mut closed = Vec::new();
        for (id, connection) in &registry.connections {
            if !connection.active.load(Ordering::Acquire) {
                continue;
            }
            let candidate = match &candidates {
                None => true,
                Some(accounts) => {
                    accounts.contains(&connection.account)
                        && registry
                            .by_account
                            .get(&connection.account)
                            .is_some_and(|ids| ids.contains(id))
                }
            };
            let admitted = neha::surface::event_capability(event.kind)
                .is_none_or(|capability| connection.capabilities.contains(capability));
            let item = if candidate && admitted {
                LiveItem::Event(Arc::clone(&event), routing.cloned())
            } else {
                LiveItem::Skipped(event.seq)
            };
            let Some(sender) = &connection.sender else {
                continue;
            };
            match sender.try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    connection.overflow.store(true, Ordering::Release);
                    connection.notify.notify_one();
                }
                Err(TrySendError::Closed(_)) => closed.push(*id),
            }
        }
        for id in closed {
            if let Some(connection) = registry.connections.get_mut(&id) {
                connection.active.store(false, Ordering::Release);
                connection.sender = None;
            }
        }
    }
}

/// Publishes recorded events to the internal bus and every candidate connection.
///
/// This is the only production event-publishing helper. The internal broadcast is
/// retained for push, expiry, and Standing Work; WebSocket consumers never
/// subscribe to it directly.
pub(crate) fn publish(
    internal: &broadcast::Sender<Event>,
    state: crate::state::StateRef<'_>,
    router: &FanoutRouter,
    events: &[Event],
) {
    publish_with_routing(internal, state, router, events, None);
}

pub(crate) fn publish_with_routing(
    internal: &broadcast::Sender<Event>,
    state: crate::state::StateRef<'_>,
    router: &FanoutRouter,
    events: &[Event],
    routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
) {
    for event in events {
        let _ = internal.send(event.clone());
        router.enqueue_with_routing(state, event, routing);
    }
}

/// The server's [`EventPublisher`](crate::store::EventPublisher): the one
/// bridge from a committed batch to the internal bus and live connections.
pub(crate) struct ServerEventPublisher {
    internal: broadcast::Sender<Event>,
    state: crate::state::SharedState,
    fanout: Arc<FanoutRouter>,
}

impl ServerEventPublisher {
    /// Builds the publisher for one opened Space.
    pub(crate) fn new(
        internal: broadcast::Sender<Event>,
        state: crate::state::SharedState,
        fanout: Arc<FanoutRouter>,
    ) -> Self {
        Self {
            internal,
            state,
            fanout,
        }
    }
}

impl crate::store::EventPublisher for ServerEventPublisher {
    fn publish(&self, events: &[Event], routing: Option<&Arc<crate::commit::CommitRoutingMeta>>) {
        publish_with_routing(&self.internal, &self.state, &self.fanout, events, routing);
    }
}

/// Returns the accounts that may receive an event, or `None` for every account.
///
/// The set is deliberately a superset. `visible_to` and `event_for_account` in
/// the subscription consumer remain the only final visibility and projection
/// authority. A missing resource is treated conservatively as Space-wide.
#[cfg(test)]
pub(crate) fn candidate_accounts(event: &Event, state: &State) -> Option<HashSet<Id>> {
    candidate_accounts_with_routing(event, state, None)
}

pub(crate) fn candidate_accounts_with_routing(
    event: &Event,
    state: &State,
    routing: Option<&crate::commit::CommitRoutingMeta>,
) -> Option<HashSet<Id>> {
    let mut accounts = HashSet::new();
    if let Author::User(author) = event.author {
        accounts.insert(author);
    }
    if let Some(acting) = event.acting {
        accounts.insert(acting);
    }
    match event.kind {
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::BotDeleted
        | EventKind::BotAccessChanged
        | EventKind::PluginRemoved => return None,
        EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved
            if event.data.get("owner").is_none_or(Value::is_null) =>
        {
            return None;
        }
        EventKind::InvitationChanged
        | EventKind::PluginInstalled
        | EventKind::PluginUpdated
        | EventKind::PluginEnabled
        | EventKind::PluginDisabled
        | EventKind::PluginReported => {
            return Some(
                state
                    .users
                    .values()
                    .filter(|user| user.role.administers())
                    .map(|user| user.id)
                    .collect(),
            );
        }
        EventKind::McpServerAdded | EventKind::McpServerUpdated | EventKind::McpServerRemoved
            if event.data.get("scope").and_then(Value::as_str) == Some("space") =>
        {
            return None;
        }
        EventKind::SkillAdded | EventKind::SkillUpdated | EventKind::SkillRemoved
            if event.data.get("library").and_then(Value::as_str) == Some("space") =>
        {
            return None;
        }
        EventKind::GroupGrantSet | EventKind::GroupGrantRevoked
            if serde_json::from_value::<GroupPrincipal>(
                event.data.get("principal").cloned().unwrap_or(Value::Null),
            )
            .is_ok_and(|principal| principal == GroupPrincipal::Everyone) =>
        {
            return None;
        }
        EventKind::GroupDeleted => {
            if event
                .data
                .get("was_public")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }
            if let Some(members) = event.data.get("members").and_then(Value::as_array) {
                for member in members.iter().filter_map(Value::as_str) {
                    if let Ok(member) = member.parse() {
                        accounts.insert(member);
                    }
                }
            }
            return Some(accounts);
        }
        EventKind::BoardDeleted => {
            accounts.extend(
                state
                    .users
                    .values()
                    .filter(|user| user.role.administers())
                    .map(|user| user.id),
            );
            let mut everyone = false;
            add_board_deletion_audience(state, event, &mut accounts, &mut everyone);
            return if everyone { None } else { Some(accounts) };
        }
        EventKind::PageDeleted => {
            let mut everyone = false;
            add_page_access_audience(
                state,
                event,
                event.data.get("access"),
                event.data.get("source_chat"),
                &mut accounts,
                &mut everyone,
            );
            return if everyone { None } else { Some(accounts) };
        }
        EventKind::BotCreated
        | EventKind::BotMoved
        | EventKind::BotUpdated
        | EventKind::BotRenamed
        | EventKind::ComputerCreated
        | EventKind::ComputerUpdated
        | EventKind::ComputerRenamed
        | EventKind::ComputerDeleted
        | EventKind::ChatCreated
        | EventKind::GroupCreated
        | EventKind::GroupMemberAdded
        | EventKind::GroupMemberRemoved
        | EventKind::GroupGrantSet
        | EventKind::GroupGrantRevoked
        | EventKind::GroupBotSubscriptionSet
        | EventKind::GroupStateChanged
        | EventKind::GroupBoardSet
        | EventKind::GroupCanvasSaved
        | EventKind::TaskCreated
        | EventKind::TaskUpdated
        | EventKind::TaskStateChanged
        | EventKind::BoardCreated
        | EventKind::BoardUpdated
        | EventKind::MessageAdded
        | EventKind::FileAdded
        | EventKind::PageCreated
        | EventKind::PageSaved
        | EventKind::PageRenamed
        | EventKind::PageAccessChanged
        | EventKind::PageTransferred
        | EventKind::PageArchived
        | EventKind::RunQueued
        | EventKind::RunStarted
        | EventKind::RunContext
        | EventKind::RunAccess
        | EventKind::RunFinished
        | EventKind::RunStep
        | EventKind::ActionStarted
        | EventKind::ActionFinished
        | EventKind::RunReply
        | EventKind::RunSteered
        | EventKind::SubagentAnswered
        | EventKind::ApprovalRequested
        | EventKind::ApprovalDecided
        | EventKind::ApprovalExpired
        | EventKind::RuleAdded
        | EventKind::RuleRemoved
        | EventKind::SkillAdded
        | EventKind::SkillUpdated
        | EventKind::SkillRemoved
        | EventKind::BotSkillEnabled
        | EventKind::BotSkillDisabled
        | EventKind::McpServerAdded
        | EventKind::McpServerUpdated
        | EventKind::McpServerRemoved
        | EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved
        | EventKind::BotMcpEnabled
        | EventKind::BotMcpDisabled
        | EventKind::MemoryAdded
        | EventKind::MemoryRemoved
        | EventKind::MemoryAnswered
        | EventKind::ChatCompacted
        | EventKind::RunPlanned
        | EventKind::VaultRequested
        | EventKind::VaultSaved
        | EventKind::VaultAnswered
        | EventKind::VaultDeclined
        | EventKind::CredentialExpired
        | EventKind::VaultRemoved
        | EventKind::VaultUsed
        | EventKind::VaultUpdated
        | EventKind::ScreenControl
        | EventKind::RunWaiting
        | EventKind::RunResumed
        | EventKind::QuestionRequested
        | EventKind::QuestionDecided
        | EventKind::QuestionExpired
        | EventKind::StandingWorkAdded
        | EventKind::StandingWorkUpdated
        | EventKind::StandingWorkRemoved
        | EventKind::StandingWorkFired
        | EventKind::StandingWorkFingerprint
        | EventKind::StandingWorkAutoPaused
        | EventKind::StandingWorkStopped
        | EventKind::NotificationMuted
        | EventKind::UserInFlightMode
        | EventKind::UserApprovalMode
        | EventKind::UserPrimaryBotSet => {}
    }

    let mut everyone = false;
    for key in [
        "owner",
        "user",
        "acting",
        "from",
        "to",
        "creator",
        "archived_by",
        "deleted_by",
        "added_by",
        "removed_by",
        "by",
    ] {
        add_id(event.data.get(key), &mut accounts);
    }
    if let Some(users) = event.data.get("users").and_then(Value::as_array) {
        for user in users {
            add_id(Some(user), &mut accounts);
        }
    }
    add_principal(event.data.get("member"), state, &mut accounts);
    add_principal(event.data.get("principal"), state, &mut accounts);

    if let Some(bot) = data_id(event, "bot") {
        everyone |= !add_bot_audience(state, bot, &mut accounts, &mut everyone);
    }
    for key in ["chat", "source_chat", "group"] {
        if let Some(conversation) = data_id(event, key) {
            everyone |=
                !add_conversation_audience(state, conversation, &mut accounts, &mut everyone);
        }
    }
    if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
        for group in groups.iter().filter_map(Value::as_str) {
            if let Ok(group) = group.parse() {
                everyone |= !add_group_audience(state, group, &mut accounts, &mut everyone);
            }
        }
    }
    if let Some(run) = data_id(event, "run") {
        everyone |= !add_run_audience(state, routing, run, &mut accounts, &mut everyone);
    }
    if let Some(approval) = data_id(event, "approval") {
        everyone |= !add_approval_audience(state, routing, approval, &mut accounts, &mut everyone);
    }
    if let Some(question) = data_id(event, "question") {
        everyone |= !add_question_audience(state, routing, question, &mut accounts, &mut everyone);
    }
    if let Some(request) = data_id(event, "request") {
        everyone |= !add_request_audience(state, routing, request, &mut accounts, &mut everyone);
    }
    if let Some(page) = data_id(event, "page") {
        everyone |= !add_page_audience(state, page, &mut accounts, &mut everyone);
        if event.kind == EventKind::PageAccessChanged {
            add_page_access_audience(
                state,
                event,
                event.data.get("previous"),
                None,
                &mut accounts,
                &mut everyone,
            );
            add_page_access_audience(
                state,
                event,
                event.data.get("access"),
                None,
                &mut accounts,
                &mut everyone,
            );
        } else if event.kind == EventKind::PageTransferred {
            add_page_access_audience(
                state,
                event,
                event.data.get("access"),
                None,
                &mut accounts,
                &mut everyone,
            );
        }
    }
    if let Some(task) = data_id(event, "task") {
        everyone |= !add_task_audience(state, task, &mut accounts, &mut everyone);
    }
    if let Some(board) = data_id(event, "board") {
        if matches!(
            event.kind,
            EventKind::BoardCreated | EventKind::BoardUpdated
        ) {
            accounts.extend(
                state
                    .users
                    .values()
                    .filter(|user| user.role.administers())
                    .map(|user| user.id),
            );
        }
        everyone |= !add_board_audience(state, board, &mut accounts, &mut everyone);
    }

    if everyone { None } else { Some(accounts) }
}

fn data_id(event: &Event, key: &str) -> Option<Id> {
    event
        .data
        .get(key)
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
}

fn add_id(value: Option<&Value>, accounts: &mut HashSet<Id>) {
    if let Some(id) = value.and_then(Value::as_str).and_then(|id| id.parse().ok()) {
        accounts.insert(id);
    }
}

fn add_principal(value: Option<&Value>, state: &State, accounts: &mut HashSet<Id>) {
    let Some(value) = value else {
        return;
    };
    if let Ok(principal) = serde_json::from_value::<GroupPrincipal>(value.clone()) {
        match principal {
            GroupPrincipal::User { id } => {
                accounts.insert(id);
            }
            GroupPrincipal::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
            GroupPrincipal::Everyone => {}
        }
    }
    if let Ok(member) = serde_json::from_value::<GroupMemberRef>(value.clone()) {
        match member {
            GroupMemberRef::User { id } => {
                accounts.insert(id);
            }
            GroupMemberRef::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
        }
    }
}

fn add_bot_audience(
    state: &State,
    bot: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(bot) = state.bots.get(&bot) else {
        return false;
    };
    accounts.insert(bot.owner);
    match &bot.access {
        BotAccess::OwnerOnly => {}
        BotAccess::Everyone => *everyone = true,
        BotAccess::Named { users } => accounts.extend(users),
    }
    true
}

fn add_group_audience(
    state: &State,
    group: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(group) = state.groups.get(&group) else {
        return false;
    };
    accounts.insert(group.owner);
    if group.everyone.is_some() {
        *everyone = true;
    }
    for member in &group.members {
        match member.member {
            GroupMemberRef::User { id } => {
                accounts.insert(id);
            }
            GroupMemberRef::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
        }
    }
    true
}

fn add_conversation_audience(
    state: &State,
    conversation: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    if let Some(chat) = state.chats.get(&conversation) {
        accounts.insert(chat.owner);
        return add_bot_audience(state, chat.bot, accounts, everyone);
    }
    add_group_audience(state, conversation, accounts, everyone)
}

fn add_run_audience(
    state: &State,
    routing: Option<&crate::commit::CommitRoutingMeta>,
    run: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let (acting, chat) = if let Some(run) = state.runs.get(&run) {
        (run.acting, run.chat)
    } else if let Some(run) = routing.and_then(|meta| meta.runs.get(&run)) {
        (run.acting, run.chat)
    } else {
        return false;
    };
    accounts.insert(acting);
    add_conversation_audience(state, chat, accounts, everyone)
}

fn add_approval_audience(
    state: &State,
    routing: Option<&crate::commit::CommitRoutingMeta>,
    approval: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let (acting, chat) = if let Some(approval) = state
        .approvals
        .iter()
        .find(|view| view.approval == approval)
    {
        (approval.acting, approval.chat)
    } else if let Some(approval) = routing.and_then(|meta| meta.approvals.get(&approval)) {
        (approval.acting, approval.chat)
    } else {
        return false;
    };
    accounts.insert(acting);
    add_conversation_audience(state, chat, accounts, everyone)
}

fn add_question_audience(
    state: &State,
    routing: Option<&crate::commit::CommitRoutingMeta>,
    question: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let (acting, chat) = if let Some(question) = state.questions.get(&question) {
        (question.acting, question.chat)
    } else if let Some(question) = routing.and_then(|meta| meta.questions.get(&question)) {
        (question.acting, question.chat)
    } else {
        return false;
    };
    accounts.insert(acting);
    add_conversation_audience(state, chat, accounts, everyone)
}

fn add_request_audience(
    state: &State,
    routing: Option<&crate::commit::CommitRoutingMeta>,
    request: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let (acting, chat) = if let Some(request) = state.vault_requests.get(&request) {
        (request.acting, request.chat)
    } else if let Some(request) = routing.and_then(|meta| meta.vault_requests.get(&request)) {
        (request.acting, request.chat)
    } else {
        return false;
    };
    accounts.insert(acting);
    add_conversation_audience(state, chat, accounts, everyone)
}

fn add_page_audience(
    state: &State,
    page: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(page) = state.page_acls.get(&page) else {
        return false;
    };
    add_page_access(
        state,
        page.owner,
        Some(page.source_chat),
        &page.access,
        accounts,
        everyone,
    );
    true
}

fn add_page_access_audience(
    state: &State,
    event: &Event,
    access: Option<&Value>,
    source_chat: Option<&Value>,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) {
    let Some(access) =
        access.and_then(|value| serde_json::from_value::<PageAccess>(value.clone()).ok())
    else {
        return;
    };
    let owner = match event.author {
        Author::User(owner) => owner,
        Author::Bot(_) => return,
    };
    let source_chat = source_chat
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
        .or_else(|| {
            data_id(event, "page")
                .and_then(|page| state.page_acls.get(&page))
                .map(|page| page.source_chat)
        });
    add_page_access(state, owner, source_chat, &access, accounts, everyone);
}

fn add_page_access(
    state: &State,
    owner: Id,
    source_chat: Option<Id>,
    access: &PageAccess,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) {
    accounts.insert(owner);
    match access {
        PageAccess::OwnerOnly => {}
        PageAccess::People { users } => accounts.extend(users),
        PageAccess::Space => *everyone = true,
        PageAccess::Group => {
            if let Some(group) = source_chat {
                add_group_audience(state, group, accounts, everyone);
            }
        }
    }
}

fn add_task_audience(
    state: &State,
    task: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(task) = state.tasks.get(&task) else {
        return false;
    };
    add_group_audience(state, task.group, accounts, everyone)
}

fn add_board_audience(
    state: &State,
    board: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(board) = state.boards.get(&board) else {
        return false;
    };
    accounts.insert(board.owner);
    for group in state
        .groups
        .values()
        .filter(|group| group.board_id == Some(board.board))
    {
        add_group_audience(state, group.id, accounts, everyone);
    }
    true
}

fn add_board_deletion_audience(
    state: &State,
    event: &Event,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) {
    add_id(event.data.get("owner"), accounts);
    if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
        for group in groups.iter().filter_map(Value::as_str) {
            if let Ok(group) = group.parse()
                && !add_group_audience(state, group, accounts, everyone)
            {
                *everyone = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{Author, Event};
    use neha::time::Timestamp;

    fn event(seq: i64, kind: EventKind, account: Id) -> Event {
        Event {
            seq: neha::seq::Seq::from_i64(seq).unwrap(),
            kind,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::User(account),
            acting: None,
            command: None,
            data: serde_json::json!({}),
        }
    }

    #[test]
    fn a_poisoned_state_sends_no_event_instead_of_every_event_to_everyone() {
        let router = FanoutRouter::default();
        let state = crate::state::SharedState::from_state(crate::state::HotControlState::default());
        let poisoner = state.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the state lock");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");
        assert!(state.read().is_err());

        let account = Id::new();
        let connection = ConnectionId::new();
        router.register(connection, account, Id::new(), Arc::new(HashSet::new()));
        let mut queue = router
            .subscribe(connection, Arc::new(HashSet::new()))
            .unwrap();
        let (internal, _) = broadcast::channel(8);
        publish(
            &internal,
            &state,
            &router,
            &[event(1, EventKind::SpaceUpdated, account)],
        );
        assert!(
            queue.receiver.try_recv().is_err(),
            "a poisoned state must not fall back to the broadcast-everyone audience"
        );
    }

    #[test]
    fn a_slow_connection_does_not_block_another_connection_on_the_same_session() {
        let router = FanoutRouter::default();
        let state = crate::state::SharedState::from_state(crate::state::HotControlState::default());
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let session = Id::new();
        let first = ConnectionId::new();
        let second = ConnectionId::new();
        let capabilities = Arc::new(HashSet::new());
        router.register(first, account, session, Arc::clone(&capabilities));
        router.register(second, account, session, capabilities);
        let slow = router.subscribe(first, Arc::new(HashSet::new())).unwrap();
        let mut fast = router.subscribe(second, Arc::new(HashSet::new())).unwrap();
        for seq in 1..=300 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::SpaceUpdated, account)],
            );
            assert!(matches!(
                fast.receiver.try_recv(),
                Ok(LiveItem::Event(event, _)) if event.seq.as_i64() == seq
            ));
        }
        assert!(slow.overflow.load(Ordering::Acquire));
        assert!(fast.receiver.try_recv().is_err());
        assert_eq!(router.connection_count(), 2);
        router.unregister(first);
        router.unregister(first);
        router.unregister(second);
        assert_eq!(router.connection_count(), 0);
        assert!(!slow.is_current());
        assert!(!fast.is_current());
    }

    #[test]
    fn overflow_recovery_discards_the_old_buffered_batch() {
        let router = FanoutRouter::default();
        let state = crate::state::SharedState::from_state(crate::state::HotControlState::default());
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let id = ConnectionId::new();
        router.register(id, account, Id::new(), Arc::new(HashSet::new()));
        let mut queue = router.subscribe(id, Arc::new(HashSet::new())).unwrap();
        for seq in 1..=CONNECTION_QUEUE_CAPACITY + 64 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq as i64, EventKind::SpaceUpdated, account)],
            );
        }
        assert!(queue.take_overflow());
        assert!(
            queue.receiver.try_recv().is_err(),
            "record recovery must not be followed by stale buffered events"
        );
    }

    #[test]
    fn resubscribing_replaces_the_queue_and_keeps_capabilities_per_connection() {
        let router = FanoutRouter::default();
        let state = crate::state::SharedState::from_state(crate::state::HotControlState::default());
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let session = Id::new();
        let first = ConnectionId::new();
        let second = ConnectionId::new();
        router.register(first, account, session, Arc::new(HashSet::new()));
        router.register(second, account, session, Arc::new(HashSet::new()));
        let mut old = router
            .subscribe(
                first,
                Arc::new(HashSet::from([
                    neha::surface::NOTIFICATION_MUTE_CAPABILITY.to_owned()
                ])),
            )
            .unwrap();
        let mut legacy = router.subscribe(second, Arc::new(HashSet::new())).unwrap();
        let mut current = router
            .subscribe(
                first,
                Arc::new(HashSet::from([
                    neha::surface::NOTIFICATION_MUTE_CAPABILITY.to_owned()
                ])),
            )
            .unwrap();

        assert!(!old.is_current());
        assert!(current.is_current());
        publish(
            &internal,
            &state,
            &router,
            &[event(1, EventKind::NotificationMuted, account)],
        );

        assert!(matches!(
            current.receiver.try_recv(),
            Ok(LiveItem::Event(_, _))
        ));
        assert!(
            matches!(legacy.receiver.try_recv(), Ok(LiveItem::Skipped(seq)) if seq.as_i64() == 1)
        );
        assert!(old.receiver.try_recv().is_err());
    }

    #[test]
    fn a_closed_receiver_stops_the_subscription_without_overflow() {
        let router = FanoutRouter::default();
        let state = crate::state::SharedState::from_state(crate::state::HotControlState::default());
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let id = ConnectionId::new();
        router.register(id, account, Id::new(), Arc::new(HashSet::new()));
        let mut queue = router.subscribe(id, Arc::new(HashSet::new())).unwrap();
        queue.receiver.close();

        publish(
            &internal,
            &state,
            &router,
            &[event(1, EventKind::SpaceUpdated, account)],
        );

        assert!(!queue.active.load(Ordering::Acquire));
        assert!(!queue.overflow.load(Ordering::Acquire));
        assert_eq!(router.active_connection_count(), 0);
    }

    #[test]
    fn dropping_the_current_consumer_deactivates_its_subscription() {
        let router = FanoutRouter::default();
        let account = Id::new();
        let id = ConnectionId::new();
        router.register(id, account, Id::new(), Arc::new(HashSet::new()));
        let queue = router.subscribe(id, Arc::new(HashSet::new())).unwrap();
        let active = Arc::clone(&queue.active);
        assert!(queue.is_current());

        drop(queue);

        assert!(!active.load(Ordering::Acquire));
        assert_eq!(router.active_connection_count(), 0);
    }
}
