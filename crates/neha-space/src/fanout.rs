//! Per-connection realtime event fanout.
//!
//! The record remains the authority for recovery. Live delivery only queues a
//! shared [`BroadcastEvent`] for connections whose account may be interested;
//! the subscription consumer still applies the authoritative visibility rules
//! (the one kind table in [`neha_record::audience`]) before anything reaches
//! the socket.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use neha::id::Id;
use neha::record::{Event, EventKind};
use neha::seq::Seq;
use tokio::sync::{Notify, broadcast, mpsc, mpsc::error::TrySendError};

use neha_record::audience::{Audience, AudienceContext, candidate_accounts};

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
    /// Candidate events queued for this connection.
    pub(crate) receiver: mpsc::Receiver<LiveEvent>,
    /// Wakes the consumer when a publisher had to drop an event or saw a publish gap.
    pub(crate) notify: Arc<Notify>,
    /// Whether at least one live event was dropped since the last recovery.
    pub(crate) overflow: Arc<AtomicBool>,
    /// Whether a non-contiguous publish broke the live sequence stream since the
    /// last recovery.
    gap: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    subscribed_generation: u64,
    /// The router's last contiguous published sequence when this subscription
    /// activated. Sequences before this boundary were never filtered for this
    /// subscription and must still recover from the record.
    subscribed_at_seq: Seq,
}

/// One ordered candidate live event routed to a connection.
///
/// Non-candidate events are never queued. Instead,
/// `contiguous_from` records the start of the router's unbroken published
/// sequence span reaching `event.seq`, allowing the consumer to advance past
/// skipped sequences without hitting the Record while still failing closed on
/// publish gaps.
#[derive(Debug)]
pub(crate) struct LiveEvent {
    pub(crate) event: Arc<BroadcastEvent>,
    pub(crate) routing: Option<Arc<crate::commit::CommitRoutingMeta>>,
    pub(crate) contiguous_from: Seq,
}

/// One published event shared by every live connection that receives it.
///
/// The serialized frame is cached lazily and may be reused only by a viewer
/// whose [`neha_record::audience::ProjectedEvent`] is `Unmodified`: the bytes
/// then carry no viewer-specific redaction. A viewer-specific projection is
/// serialized separately and never reads or writes this cache.
#[derive(Debug)]
pub(crate) struct BroadcastEvent {
    pub(crate) event: Event,
    pub(crate) encoded: OnceLock<Arc<str>>,
}

impl std::ops::Deref for BroadcastEvent {
    type Target = Event;

    fn deref(&self) -> &Event {
        &self.event
    }
}

/// Enriches a broadcast Event with viewer-independent routing metadata once so
/// every live subscriber whose projection is `Unmodified` shares one cached
/// serialized frame instead of cloning and serializing per connection.
fn enrich_broadcast_event(
    event: &Event,
    routing: Option<&crate::commit::CommitRoutingMeta>,
) -> Event {
    if event.kind == EventKind::MessageAdded
        && event
            .data
            .get("thread_id")
            .is_none_or(serde_json::Value::is_null)
        && let Some(message) = event
            .data
            .get("message")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
        && let Some(thread_id) = routing.and_then(|meta| meta.message_threads.get(&message))
    {
        let mut enriched = event.clone();
        if let Some(data) = enriched.data.as_object_mut() {
            data.insert("thread_id".to_owned(), serde_json::json!(thread_id));
        }
        return enriched;
    }
    event.clone()
}

/// The latest Page ACL facts resolved for live fanout, updated when a Page
/// event is published and filled by the SQL fallback on a miss.
///
/// The subscriber never runs one SQL read per connection for a queued Page
/// content event: a published Page event stores its resulting ACL (or its
/// absence) once for every subscriber, and a cascade whose pages changed but
/// are not all named by the event invalidates the affected entries so the
/// first later subscriber re-reads SQL once. An entry is never shared between
/// viewers as an event frame; it is only the Page routing fact every viewer's
/// own projection consults.
#[derive(Default)]
pub(crate) struct PageRoutingCache {
    state: std::sync::RwLock<PageRoutingState>,
}

#[derive(Default)]
struct PageRoutingState {
    generation: u64,
    routes: HashMap<Id, Option<neha_record::commit::PageRoutingMeta>>,
}

/// The largest number of Page ACL facts the live routing cache remembers.
const PAGE_ROUTE_CACHE_LIMIT: usize = 4096;

impl PageRoutingState {
    fn store(&mut self, page: Id, route: Option<neha_record::commit::PageRoutingMeta>) {
        if self.routes.len() >= PAGE_ROUTE_CACHE_LIMIT && !self.routes.contains_key(&page) {
            // Drop known-deleted entries first; a full cache clears entirely,
            // which can only cost the next subscriber one SQL fallback.
            self.routes.retain(|_, route| route.is_some());
            if self.routes.len() >= PAGE_ROUTE_CACHE_LIMIT {
                self.routes.clear();
            }
        }
        self.routes.insert(page, route);
    }
}

impl PageRoutingCache {
    /// Applies one published commit's Page routing facts before any subscriber
    /// can dequeue it.
    pub(crate) fn observe(
        &self,
        events: &[Event],
        routing: Option<&crate::commit::CommitRoutingMeta>,
    ) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.generation = state.generation.wrapping_add(1);
        // A cascade rewrites Page ACLs for Pages the event does not name; the
        // old ACL in routing meta is not the new one, so invalidate those
        // entries and let the next subscriber read SQL once.
        let cascade = events
            .iter()
            .any(|event| matches!(event.kind, EventKind::BotDeleted | EventKind::UserRemoved));
        let deleted = |page: Id| {
            events
                .iter()
                .any(|event| event.kind == EventKind::PageDeleted && page_of(event) == Some(page))
        };
        match routing {
            Some(meta) => {
                for page in meta.pages.keys().copied() {
                    if cascade {
                        state.routes.remove(&page);
                    } else if deleted(page) {
                        state.store(page, None);
                    } else {
                        state.store(page, meta.pages.get(&page).cloned());
                    }
                }
            }
            None => {
                if cascade {
                    // A cascade with no routing facts rewrites Page ACLs for
                    // Pages the event does not name: fail closed for the
                    // whole cache instead of keeping an unverified ACL.
                    state.routes.clear();
                } else {
                    // No routing facts: drop any stale entry the event names
                    // so the consumer re-reads the authoritative Page ACL.
                    for event in events {
                        if let Some(page) = page_of(event) {
                            state.routes.remove(&page);
                        }
                    }
                }
            }
        }
        // A Page event whose routing fact was unavailable still invalidates
        // any previously cached ACL for that Page.
        for event in events {
            if let Some(page) = page_of(event)
                && routing.is_none_or(|meta| !meta.pages.contains_key(&page))
            {
                if deleted(page) {
                    state.store(page, None);
                } else if !cascade {
                    state.routes.remove(&page);
                }
            }
        }
    }

    /// Returns the cached Page routing fact and the generation it was read at.
    ///
    /// `Some(Some(route))` is a known ACL, `Some(None)` is a known deleted
    /// Page, and `None` is a miss the caller resolves once against SQL.
    pub(crate) fn get(
        &self,
        page: Id,
    ) -> (u64, Option<Option<neha_record::commit::PageRoutingMeta>>) {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.generation, state.routes.get(&page).cloned())
    }

    /// Records a SQL fallback result unless a newer publish superseded it.
    pub(crate) fn insert_if_generation(
        &self,
        generation: u64,
        page: Id,
        route: Option<neha_record::commit::PageRoutingMeta>,
    ) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.generation == generation {
            state.store(page, route);
        }
    }
}

/// The Page identifier an event names in its data, when it names one.
fn page_of(event: &Event) -> Option<Id> {
    event
        .data
        .get("page")
        .and_then(serde_json::Value::as_str)
        .and_then(|page| page.parse::<Id>().ok())
}

impl SubscriptionQueue {
    /// Takes the overflow signal left by a publisher and drains stale buffered
    /// events.
    ///
    /// Returns `Some(recovery_cursor)` when overflow was signaled. While
    /// `overflow` stays `true`, publishers drop further events instead of
    /// enqueueing them, so every event drained from `receiver` strictly
    /// precedes the first dropped event. When the first buffered event after
    /// `cursor` proves that every sequence between `cursor` and
    /// `first.event.seq` was contiguously published and skipped for this
    /// connection (with no publish gap), `recovery_cursor` advances to
    /// `first.event.seq - 1` so long private-event spans do not trigger false
    /// `CursorExpired` errors. `overflow` is cleared only after `receiver` is
    /// completely drained.
    pub(crate) fn take_overflow(&mut self, cursor: Seq) -> Option<Seq> {
        if !self.overflow.load(Ordering::SeqCst) {
            return None;
        }
        let had_gap = self.gap.swap(false, Ordering::AcqRel);
        let mut first_after_cursor = None;
        while let Ok(item) = self.receiver.try_recv() {
            if first_after_cursor.is_none() && item.event.seq > cursor {
                first_after_cursor = Some(item);
            }
        }
        self.overflow.store(false, Ordering::SeqCst);
        let effective = if !had_gap
            && let Some(first) = first_after_cursor
            && self.can_advance_past_skipped(cursor, first.event.seq, first.contiguous_from)
        {
            Seq::from_i64(first.event.seq.as_i64() - 1).unwrap_or(cursor)
        } else {
            cursor
        };
        Some(effective)
    }

    /// Takes the publish-gap signal left by an out-of-order or skipped publish.
    pub(crate) fn take_gap(&self) -> bool {
        self.gap.swap(false, Ordering::AcqRel)
    }

    /// Returns whether `event_seq` is contiguous with `cursor` given that the
    /// router published every sequence in `[contiguous_from, event_seq]` in
    /// order.
    pub(crate) fn is_contiguous(&self, cursor: Seq, event_seq: Seq, contiguous_from: Seq) -> bool {
        cursor.next().is_some_and(|next| {
            event_seq == next
                || (event_seq > next
                    && self.can_advance_past_skipped(cursor, event_seq, contiguous_from))
        })
    }

    fn can_advance_past_skipped(&self, cursor: Seq, event_seq: Seq, contiguous_from: Seq) -> bool {
        event_seq > cursor
            && self.subscribed_at_seq <= cursor
            && cursor.next().is_some_and(|next| contiguous_from <= next)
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
    sender: Option<mpsc::Sender<LiveEvent>>,
    notify: Arc<Notify>,
    overflow: Arc<AtomicBool>,
    gap: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
}

#[derive(Default)]
struct Registry {
    connections: HashMap<ConnectionId, Connection>,
    by_account: HashMap<Id, HashSet<ConnectionId>>,
    contiguous_start: Option<Seq>,
    contiguous_end: Option<Seq>,
}

impl Registry {
    fn record_published(&mut self, seq: Seq) -> (Seq, bool) {
        match (self.contiguous_start, self.contiguous_end) {
            (Some(start), Some(end)) if end.next() == Some(seq) => {
                self.contiguous_end = Some(seq);
                (start, false)
            }
            (None, Some(end)) if end.next() == Some(seq) => {
                self.contiguous_start = Some(seq);
                self.contiguous_end = Some(seq);
                (seq, false)
            }
            (None, None) => {
                self.contiguous_start = Some(seq);
                self.contiguous_end = Some(seq);
                (seq, false)
            }
            _ => {
                self.contiguous_start = Some(seq);
                self.contiguous_end = Some(seq);
                (seq, true)
            }
        }
    }
}

/// The live connection registry and its non-blocking publishers.
#[derive(Default)]
pub struct FanoutRouter {
    registry: Mutex<Registry>,
    page_routing: PageRoutingCache,
}

impl FanoutRouter {
    /// Creates a router seeded with the Record's last committed sequence at
    /// Space startup so a gap before the first post-startup publish is detected
    /// (including a missing seq 1 on a brand-new Space seeded at `Seq::ZERO`).
    pub(crate) fn with_last_seq(last_seq: Seq) -> Self {
        Self {
            registry: Mutex::new(Registry {
                contiguous_end: Some(last_seq),
                ..Registry::default()
            }),
            page_routing: PageRoutingCache::default(),
        }
    }

    /// Returns the shared Page routing cache live dequeue consults.
    pub(crate) fn page_routing(&self) -> &PageRoutingCache {
        &self.page_routing
    }

    /// Registers a connection after its Hello, before its first Subscribe.
    pub(crate) fn register(&self, id: ConnectionId, account: Id, session: Id) {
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
                sender: None,
                notify: Arc::new(Notify::new()),
                overflow: Arc::new(AtomicBool::new(false)),
                gap: Arc::new(AtomicBool::new(false)),
                active: Arc::new(AtomicBool::new(false)),
                generation: Arc::new(AtomicU64::new(0)),
            },
        );
        registry.by_account.entry(account).or_default().insert(id);
    }

    /// Replaces one connection's queue and activates it for a Subscribe.
    pub(crate) fn subscribe(&self, id: ConnectionId) -> Option<SubscriptionQueue> {
        let mut registry = self.registry.lock().expect("fanout registry");
        let subscribed_at_seq = registry.contiguous_end.unwrap_or(Seq::ZERO);
        let connection = registry.connections.get_mut(&id)?;
        let (sender, receiver) = mpsc::channel::<LiveEvent>(CONNECTION_QUEUE_CAPACITY);
        let generation = connection.generation.fetch_add(1, Ordering::AcqRel) + 1;
        connection.sender = Some(sender);
        connection.overflow.store(false, Ordering::Release);
        connection.gap.store(false, Ordering::Release);
        connection.active.store(true, Ordering::Release);
        Some(SubscriptionQueue {
            receiver,
            notify: Arc::clone(&connection.notify),
            overflow: Arc::clone(&connection.overflow),
            gap: Arc::clone(&connection.gap),
            active: Arc::clone(&connection.active),
            generation: Arc::clone(&connection.generation),
            subscribed_generation: generation,
            subscribed_at_seq,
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
        state: neha_record::state::StateRef<'_>,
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
        let mut registry = self.registry.lock().expect("fanout registry");
        let (contiguous_from, publish_gap) = registry.record_published(event.seq);
        if publish_gap {
            for connection in registry.connections.values() {
                if connection.active.load(Ordering::Acquire) {
                    connection.gap.store(true, Ordering::Release);
                    connection.notify.notify_one();
                }
            }
        }
        let mut shared_event: Option<Arc<BroadcastEvent>> = None;
        let mut closed = Vec::new();
        let mut deliver = |id: ConnectionId, connection: &Connection| {
            if !connection.active.load(Ordering::Acquire) {
                return;
            }
            let Some(sender) = &connection.sender else {
                return;
            };
            if sender.is_closed() {
                closed.push(id);
                return;
            }
            if connection.overflow.load(Ordering::SeqCst) {
                connection.notify.notify_one();
                return;
            }
            let shared = Arc::clone(shared_event.get_or_insert_with(|| {
                Arc::new(BroadcastEvent {
                    event: enrich_broadcast_event(event, routing.map(Arc::as_ref)),
                    encoded: OnceLock::new(),
                })
            }));
            let item = LiveEvent {
                event: shared,
                routing: routing.cloned(),
                contiguous_from,
            };
            match sender.try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    connection.overflow.store(true, Ordering::SeqCst);
                    connection.notify.notify_one();
                }
                Err(TrySendError::Closed(_)) => closed.push(id),
            }
        };
        match &candidates {
            Audience::Nobody => {}
            Audience::Accounts(accounts) => {
                for account in accounts {
                    if let Some(ids) = registry.by_account.get(account) {
                        for &id in ids {
                            if let Some(connection) = registry.connections.get(&id) {
                                deliver(id, connection);
                            }
                        }
                    }
                }
            }
            Audience::Everyone => {
                for (&id, connection) in &registry.connections {
                    deliver(id, connection);
                }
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
/// retained for push, expiry, and Automation; WebSocket consumers never
/// subscribe to it directly.
pub(crate) fn publish(
    internal: &broadcast::Sender<Arc<Event>>,
    state: neha_record::state::StateRef<'_>,
    router: &FanoutRouter,
    events: &[Event],
) {
    publish_with_routing(internal, state, router, events, None);
}

pub(crate) fn publish_with_routing(
    internal: &broadcast::Sender<Arc<Event>>,
    state: neha_record::state::StateRef<'_>,
    router: &FanoutRouter,
    events: &[Event],
    routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
) {
    // Apply the commit's Page routing before any subscriber can dequeue one of
    // these events, so each viewer's own projection consults one shared fact
    // instead of every connection reading the Page ACL from SQL.
    router
        .page_routing()
        .observe(events, routing.map(Arc::as_ref));
    for event in events {
        let _ = internal.send(Arc::new(event.clone()));
        router.enqueue_with_routing(state, event, routing);
    }
}

/// The server's [`EventPublisher`](neha_record_sql::store::EventPublisher): the one
/// bridge from a committed batch to the internal bus and live connections.
pub(crate) struct ServerEventPublisher {
    internal: broadcast::Sender<Arc<Event>>,
    state: neha_record::state::SharedState,
    fanout: Arc<FanoutRouter>,
}

impl ServerEventPublisher {
    /// Builds the publisher for one opened Space.
    pub(crate) fn new(
        internal: broadcast::Sender<Arc<Event>>,
        state: neha_record::state::SharedState,
        fanout: Arc<FanoutRouter>,
    ) -> Self {
        Self {
            internal,
            state,
            fanout,
        }
    }
}

impl neha_record_sql::store::EventPublisher for ServerEventPublisher {
    fn publish(&self, events: &[Event], routing: Option<&Arc<crate::commit::CommitRoutingMeta>>) {
        publish_with_routing(&self.internal, &self.state, &self.fanout, events, routing);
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
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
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
        router.register(connection, account, Id::new());
        let mut queue = router.subscribe(connection).unwrap();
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
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let session = Id::new();
        let first = ConnectionId::new();
        let second = ConnectionId::new();
        router.register(first, account, session);
        router.register(second, account, session);
        let slow = router.subscribe(first).unwrap();
        let mut fast = router.subscribe(second).unwrap();
        for seq in 1..=300 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::SpaceUpdated, account)],
            );
            assert!(matches!(
                fast.receiver.try_recv(),
                Ok(LiveEvent { event, .. }) if event.seq.as_i64() == seq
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
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let id = ConnectionId::new();
        router.register(id, account, Id::new());
        let mut queue = router.subscribe(id).unwrap();
        for seq in 1..=CONNECTION_QUEUE_CAPACITY + 64 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq as i64, EventKind::SpaceUpdated, account)],
            );
        }
        assert_eq!(queue.take_overflow(Seq::ZERO), Some(Seq::ZERO));
        assert!(
            queue.receiver.try_recv().is_err(),
            "record recovery must not be followed by stale buffered events"
        );
    }

    #[test]
    fn resubscribing_replaces_the_queue_and_drops_the_old_one() {
        let router = FanoutRouter::default();
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let session = Id::new();
        let first = ConnectionId::new();
        router.register(first, account, session);
        let mut old = router.subscribe(first).unwrap();
        let mut current = router.subscribe(first).unwrap();

        assert!(!old.is_current());
        assert!(current.is_current());
        publish(
            &internal,
            &state,
            &router,
            &[event(1, EventKind::NotificationMuted, account)],
        );

        assert!(matches!(current.receiver.try_recv(), Ok(LiveEvent { .. })));
        assert!(old.receiver.try_recv().is_err());
    }

    #[test]
    fn a_closed_receiver_stops_the_subscription_without_overflow() {
        let router = FanoutRouter::default();
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let account = Id::new();
        let id = ConnectionId::new();
        router.register(id, account, Id::new());
        let mut queue = router.subscribe(id).unwrap();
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
        router.register(id, account, Id::new());
        let queue = router.subscribe(id).unwrap();
        let active = Arc::clone(&queue.active);
        assert!(queue.is_current());

        drop(queue);

        assert!(!active.load(Ordering::Acquire));
        assert_eq!(router.active_connection_count(), 0);
    }

    #[test]
    fn evicted_group_run_finished_routes_via_commit_routing_meta_without_leaking_to_outsider() {
        use serde_json::json;

        let owner = Id::new();
        let member = Id::new();
        let outsider = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let finished_run = Id::new();
        let mut hot = neha_record::state::ReplayState::default();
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

        let state = neha_record::state::SharedState::from_state(hot.hot().clone());
        let router = FanoutRouter::default();
        let (internal, _) = broadcast::channel(8);
        let member_conn = ConnectionId::new();
        let outsider_conn = ConnectionId::new();
        router.register(member_conn, member, Id::new());
        router.register(outsider_conn, outsider, Id::new());
        let mut member_queue = router.subscribe(member_conn).unwrap();
        let mut outsider_queue = router.subscribe(outsider_conn).unwrap();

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
                Ok(LiveEvent { event, routing: Some(_), .. }) if event.seq == finish_seq
            ),
            "group member must receive RunFinished routed via CommitRoutingMeta"
        );
        assert!(
            outsider_queue.receiver.try_recv().is_err(),
            "outsider must not receive group RunFinished via Space-wide fallback"
        );
        assert!(!outsider_queue.overflow.load(Ordering::Acquire));
    }

    #[test]
    fn private_events_do_not_queue_or_overflow_unrelated_connections_and_stay_contiguous() {
        let router = FanoutRouter::default();
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let user_a = Id::new();
        let user_b = Id::new();
        let conn_b = ConnectionId::new();
        router.register(conn_b, user_b, Id::new());
        let mut queue_b = router.subscribe(conn_b).unwrap();

        for seq in 1..=500 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::NotificationMuted, user_a)],
            );
        }
        assert!(
            queue_b.receiver.try_recv().is_err(),
            "500 private events for user A must queue nothing on user B"
        );
        assert!(!queue_b.overflow.load(Ordering::Acquire));
        assert!(!queue_b.take_gap());

        publish(
            &internal,
            &state,
            &router,
            &[event(501, EventKind::SpaceUpdated, user_a)],
        );
        let live = queue_b.receiver.try_recv().expect("visible event arrives");
        assert_eq!(live.event.seq.as_i64(), 501);
        assert!(queue_b.is_contiguous(Seq::ZERO, live.event.seq, live.contiguous_from));
    }

    #[test]
    fn overflow_after_long_private_span_advances_recovery_cursor_without_false_expiry() {
        let router = FanoutRouter::default();
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let user_a = Id::new();
        let user_b = Id::new();
        let conn_b = ConnectionId::new();
        router.register(conn_b, user_b, Id::new());
        let mut queue_b = router.subscribe(conn_b).unwrap();

        for seq in 1..=2500 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::NotificationMuted, user_a)],
            );
        }
        assert!(!queue_b.overflow.load(Ordering::Acquire));
        for seq in 2501..=2800 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::SpaceUpdated, user_a)],
            );
        }
        assert_eq!(
            queue_b.take_overflow(Seq::ZERO),
            Some(Seq::from_i64(2500).unwrap()),
            "recovery cursor must skip the 2,500 contiguous private events"
        );
        assert!(queue_b.receiver.try_recv().is_err());
    }

    #[test]
    fn publish_gap_flags_non_candidate_connections_and_blocks_skip_advance() {
        let router = FanoutRouter::with_last_seq(Seq::from_i64(10).unwrap());
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let user_a = Id::new();
        let user_b = Id::new();
        let conn_b = ConnectionId::new();
        router.register(conn_b, user_b, Id::new());
        let mut queue_b = router.subscribe(conn_b).unwrap();
        let cursor = Seq::from_i64(10).unwrap();

        // Publish seq 12 (skipping seq 11) for user A only.
        publish(
            &internal,
            &state,
            &router,
            &[event(12, EventKind::NotificationMuted, user_a)],
        );
        assert!(
            queue_b.take_gap(),
            "non-candidate connection must still be woken for a publish gap"
        );

        // Even after another visible event arrives, contiguity from cursor 10 is broken.
        publish(
            &internal,
            &state,
            &router,
            &[event(13, EventKind::SpaceUpdated, user_a)],
        );
        let live = queue_b.receiver.try_recv().expect("event 13 arrives");
        assert!(
            !queue_b.is_contiguous(cursor, live.event.seq, live.contiguous_from),
            "a publish gap at seq 11 must force record recovery instead of advancing past it"
        );
    }

    #[test]
    fn take_overflow_skips_stale_pre_cursor_prefix_and_keeps_unskipped_events() {
        let router = FanoutRouter::with_last_seq(Seq::ZERO);
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let user_a = Id::new();
        let user_b = Id::new();
        let conn_b = ConnectionId::new();
        router.register(conn_b, user_b, Id::new());
        let mut queue_b = router.subscribe(conn_b).unwrap();

        // Simulate 5 visible events buffered while start_subscription already caught up to cursor 5.
        for seq in 1..=5 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::SpaceUpdated, user_a)],
            );
        }
        // Followed by 2,500 private events for user A and 252 visible events overflowing 256.
        for seq in 6..=2505 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::NotificationMuted, user_a)],
            );
        }
        for seq in 2506..=2757 {
            publish(
                &internal,
                &state,
                &router,
                &[event(seq, EventKind::SpaceUpdated, user_a)],
            );
        }
        assert!(queue_b.overflow.load(Ordering::SeqCst));
        assert_eq!(
            queue_b.take_overflow(Seq::from_i64(5).unwrap()),
            Some(Seq::from_i64(2505).unwrap()),
            "stale pre-cursor buffered events must not block advancing past contiguous skipped events"
        );
        assert!(!queue_b.overflow.load(Ordering::SeqCst));
        assert!(queue_b.receiver.try_recv().is_err());
    }

    #[test]
    fn with_last_seq_zero_detects_missing_seq_one_for_non_candidate() {
        let router = FanoutRouter::with_last_seq(Seq::ZERO);
        let state = neha_record::state::SharedState::from_state(
            neha_record::state::HotControlState::default(),
        );
        let (internal, _) = broadcast::channel(8);
        let user_a = Id::new();
        let user_b = Id::new();
        let conn_b = ConnectionId::new();
        router.register(conn_b, user_b, Id::new());
        let queue_b = router.subscribe(conn_b).unwrap();

        publish(
            &internal,
            &state,
            &router,
            &[event(2, EventKind::NotificationMuted, user_a)],
        );
        assert!(
            queue_b.take_gap(),
            "a fresh Space seeded at Seq::ZERO must flag a missing seq 1 even for non-candidates"
        );
    }

    #[test]
    fn page_routing_cache_tracks_published_page_events_and_invalidates_cascades() {
        let router = FanoutRouter::default();
        let cache = router.page_routing();
        let page = Id::new();
        let owner = Id::new();
        let member = Id::new();
        let meta = |access: neha::record::PageAccess| crate::commit::CommitRoutingMeta {
            pages: HashMap::from([(
                page,
                neha_record::commit::PageRoutingMeta {
                    owner,
                    access,
                    source_chat: Id::new(),
                    read_only: false,
                },
            )]),
            ..Default::default()
        };
        let mut saved = event(1, EventKind::PageSaved, owner);
        saved.data = serde_json::json!({"page": page});
        let people = meta(neha::record::PageAccess::People {
            users: vec![member],
        });
        cache.observe(std::slice::from_ref(&saved), Some(&people));
        assert_eq!(
            cache.get(page).1,
            Some(Some(people.pages[&page].clone())),
            "a published Page event stores its resulting ACL once"
        );

        let mut changed = saved.clone();
        changed.seq = neha::seq::Seq::from_i64(2).unwrap();
        changed.kind = EventKind::PageAccessChanged;
        let owner_only = meta(neha::record::PageAccess::OwnerOnly);
        cache.observe(std::slice::from_ref(&changed), Some(&owner_only));
        assert_eq!(
            cache.get(page).1,
            Some(Some(owner_only.pages[&page].clone())),
            "a revocation replaces the shared ACL before any subscriber dequeues"
        );

        let mut deleted = saved.clone();
        deleted.seq = neha::seq::Seq::from_i64(3).unwrap();
        deleted.kind = EventKind::PageDeleted;
        cache.observe(std::slice::from_ref(&deleted), Some(&owner_only));
        assert_eq!(
            cache.get(page).1,
            Some(None),
            "a deleted Page is cached as absent"
        );

        cache.observe(std::slice::from_ref(&saved), Some(&people));
        assert!(cache.get(page).1.is_some());
        let mut cascade = saved.clone();
        cascade.kind = EventKind::BotDeleted;
        cascade.data = serde_json::json!({"bot": Id::new()});
        cache.observe(std::slice::from_ref(&cascade), Some(&people));
        assert_eq!(
            cache.get(page).1,
            None,
            "a cascade invalidates the Page so the next subscriber re-reads SQL once"
        );

        cache.observe(std::slice::from_ref(&saved), Some(&people));
        assert!(cache.get(page).1.is_some());
        // A cascade without routing facts rewrites ACLs for Pages the event
        // does not name, so every cached Page ACL must fail closed.
        cache.observe(std::slice::from_ref(&cascade), None);
        assert_eq!(
            cache.get(page).1,
            None,
            "a cascade without routing facts clears every cached Page ACL"
        );
    }
}
