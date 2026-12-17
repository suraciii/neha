//! Per-connection realtime event fanout.
//!
//! The record remains the authority for recovery. Live delivery only queues an
//! `Arc<Event>` for connections whose account may be interested; the subscription
//! consumer still applies the authoritative visibility rules (the one kind
//! table in [`crate::audience`]) and capability projection before anything
//! reaches the socket.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::Event;
use neha::seq::Seq;
use tokio::sync::{Notify, broadcast, mpsc, mpsc::error::TrySendError};

use crate::audience::{Audience, AudienceContext, candidate_accounts};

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
            Ok(state) => candidate_accounts(
                event,
                &AudienceContext::Live {
                    state: &state,
                    routing: routing.map(Arc::as_ref),
                },
            ),
            // A poisoned state is fatal and has already closed the Space. The
            // only safe audience is none: falling back to `Audience::Everyone`
            // would broadcast an event past its visibility rule.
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
                Audience::Everyone => true,
                Audience::Accounts(accounts) => {
                    accounts.contains(&connection.account)
                        && registry
                            .by_account
                            .get(&connection.account)
                            .is_some_and(|ids| ids.contains(id))
                }
                Audience::Nobody => false,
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
        #[cfg(any(test, feature = "test-support"))]
        test_bus::publish(events);
        publish_with_routing(&self.internal, &self.state, &self.fanout, events, routing);
    }
}

/// A process-wide copy of every recorded event, for test waits.
///
/// Integration tests run one process per test under `nextest`; a wait helper
/// can therefore subscribe here and re-read its view when the event that
/// settles it arrives instead of sleeping and polling.
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_bus {
    use std::sync::LazyLock;

    use neha::record::Event;
    use tokio::sync::broadcast;

    static EVENTS: LazyLock<broadcast::Sender<Event>> =
        LazyLock::new(|| broadcast::channel(1024).0);

    pub(crate) fn publish(events: &[Event]) {
        for event in events {
            let _ = EVENTS.send(event.clone());
        }
    }

    pub(crate) fn subscribe() -> broadcast::Receiver<Event> {
        EVENTS.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{Author, Event, EventKind};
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

    #[test]
    fn evicted_group_run_finished_routes_via_commit_routing_meta_without_leaking_to_outsider() {
        use crate::store::Projection as _;
        use serde_json::json;

        let owner = Id::new();
        let member = Id::new();
        let outsider = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let finished_run = Id::new();
        let mut hot = crate::state::HotControlState::default();
        let mut apply = |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| {
            hot.apply(&Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author,
                acting: None,
                command: None,
                data,
            })
            .unwrap();
        };
        apply(
            1,
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": false}),
        );
        apply(
            2,
            EventKind::UserJoined,
            Author::User(member),
            json!({"display_name": "Member", "is_admin": false}),
        );
        apply(
            3,
            EventKind::UserJoined,
            Author::User(outsider),
            json!({"display_name": "Outsider", "is_admin": false}),
        );
        apply(
            4,
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Team"}),
        );
        apply(
            5,
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({"group": group, "member": {"kind": "user", "id": member}, "added_by": owner}),
        );
        // The terminal Run is already evicted from Hot state; only CommitRoutingMeta names its Group.
        assert!(!hot.runs.contains_key(&finished_run));

        let state = crate::state::SharedState::from_state(hot);
        let router = FanoutRouter::default();
        let (internal, _) = broadcast::channel(8);
        let member_conn = ConnectionId::new();
        let outsider_conn = ConnectionId::new();
        router.register(member_conn, member, Id::new(), Arc::default());
        router.register(outsider_conn, outsider, Id::new(), Arc::default());
        let mut member_queue = router.subscribe(member_conn, Arc::default()).unwrap();
        let mut outsider_queue = router.subscribe(outsider_conn, Arc::default()).unwrap();

        let finish_seq = Seq::from_i64(6).unwrap();
        let finish_event = Event {
            seq: finish_seq,
            kind: EventKind::RunFinished,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::Bot(bot),
            acting: Some(owner),
            command: None,
            data: json!({"run": finished_run, "status": "succeeded"}),
        };
        let mut routing = crate::commit::CommitRoutingMeta::default();
        routing.runs.insert(
            finished_run,
            crate::commit::RunRoutingMeta {
                chat: group,
                acting: owner,
                computer: None,
                thread_id: None,
                subagent_title: None,
            },
        );
        let routing = Arc::new(routing);

        publish_with_routing(&internal, &state, &router, &[finish_event], Some(&routing));

        assert!(
            matches!(
                member_queue.receiver.try_recv(),
                Ok(LiveItem::Event(event, Some(_))) if event.seq == finish_seq
            ),
            "group member must receive RunFinished routed via CommitRoutingMeta"
        );
        assert!(
            matches!(
                outsider_queue.receiver.try_recv(),
                Ok(LiveItem::Skipped(seq)) if seq == finish_seq
            ),
            "outsider must not receive group RunFinished via Space-wide fallback"
        );
    }
}
