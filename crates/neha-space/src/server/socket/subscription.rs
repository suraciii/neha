//! Client event subscriptions, heartbeat frames, and cursor catch-up.
//!
//! Audience resolution and the per-viewer projection live in
//! [`neha_record::audience`]; this module owns the record page, the cursor,
//! and the two-phase routing read that feeds them.

use std::sync::Arc;
use std::time::Duration;

use neha::diagnostics::scrub_error;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::surface::{MAX_FRAME_BYTES, ServerFrame};
use rand::RngExt as _;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use neha_record::audience::{
    self, AudienceContext, HotPresence, ProjectedEvent, RoutingAuthority, Visibility,
    project_for_viewer,
};
use neha_record::state::SharedState;
use neha_record_sql::store::StoreReader;

use super::{OutboundFrame, SpaceServer, send};
use crate::fanout::{BroadcastEvent, LiveEvent, SubscriptionQueue};

pub(super) const HEARTBEAT: Duration = Duration::from_secs(30);
/// Upper bound of random jitter before a lagged connection hits the Record.
const RECOVERY_JITTER_MAX_MS: u64 = 50;
/// Room kept under [`MAX_FRAME_BYTES`] for protocol overhead.
const FRAME_HEADROOM: usize = 4096;

/// Where one subscription forwarder writes its frames.
///
/// Production connections own an [`OutboundFrame`] channel so each frame is
/// serialized once; the historical test seam still writes [`ServerFrame`]s
/// directly.
#[derive(Clone, Copy)]
enum Out<'a> {
    /// The historical test seam, kept so tests can inspect [`ServerFrame`]s
    /// directly; production sockets always use [`Out::Outbound`].
    #[allow(dead_code)]
    Frames(&'a mpsc::Sender<ServerFrame>),
    Outbound(&'a mpsc::Sender<OutboundFrame>),
}

/// One frame ready to hand to a consumer.
enum Delivery {
    Frame(ServerFrame),
    Snapshot {
        cursor: neha::seq::Seq,
        events: Vec<neha::record::Event>,
        /// Present only for a production socket, which sends it verbatim.
        encoded: Option<Arc<str>>,
    },
}

fn encode_frame(frame: &ServerFrame) -> Result<Arc<str>, ()> {
    serde_json::to_string(frame).map(Arc::from).map_err(|_| ())
}

fn frame_text_fits(text: &str) -> bool {
    text.len() + FRAME_HEADROOM <= MAX_FRAME_BYTES
}

/// Serializes one live Event frame for one viewer.
fn encode_event_frame(event: &neha::record::Event) -> Result<Arc<str>, ()> {
    encode_frame(&ServerFrame::Event {
        event: event.clone(),
    })
}

/// Returns the shared serialized frame for one broadcast event.
///
/// Only a viewer whose projection is [`ProjectedEvent::Unmodified`] calls
/// this, so the cached bytes are the same for every viewer that may reuse
/// them. A viewer-specific projection serializes its own frame and never reads
/// this cache.
fn shared_event_frame(event: &BroadcastEvent) -> Option<Arc<str>> {
    let encoded = event.encoded.get_or_init(|| {
        serde_json::to_string(&ServerFrame::Event {
            event: event.event.clone(),
        })
        .map_or_else(|_| Arc::from(""), Arc::from)
    });
    (!encoded.is_empty()).then(|| Arc::clone(encoded))
}

/// Builds one Snapshot frame from already serialized events.
///
/// The empty frame stays the single authoritative `ServerFrame` serialization;
/// only the event array is spliced so each event is serialized once.
fn snapshot_text(cursor: neha::seq::Seq, encoded_events: &[String]) -> Result<Arc<str>, ()> {
    let base = serde_json::to_string(&ServerFrame::Snapshot {
        cursor,
        events: Vec::new(),
    })
    .map_err(|_| ())?;
    let prefix = base.strip_suffix("]}").ok_or(())?;
    let mut text = String::with_capacity(
        prefix.len()
            + encoded_events.iter().map(String::len).sum::<usize>()
            + encoded_events.len().saturating_sub(1)
            + 2,
    );
    text.push_str(prefix);
    for (index, event) in encoded_events.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(event);
    }
    text.push_str("]}");
    Ok(Arc::from(text))
}

#[cfg(any(test, feature = "test-support"))]
static LIVE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

#[cfg(any(test, feature = "test-support"))]
static RECOVERY_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

#[cfg(any(test, feature = "test-support"))]
static RECOVERY_CALLS: std::sync::Mutex<Option<std::collections::HashMap<Id, usize>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
static READ_FAILURES: std::sync::Mutex<Option<std::collections::HashSet<Id>>> =
    std::sync::Mutex::new(None);

/// Makes the next subscription record read for one Account fail, once.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn fail_next_subscription_read_for_test(account: Id) {
    READ_FAILURES
        .lock()
        .expect("subscription read failures")
        .get_or_insert_with(std::collections::HashSet::new)
        .insert(account);
}

#[cfg(any(test, feature = "test-support"))]
fn take_subscription_read_failure(account: Id) -> bool {
    READ_FAILURES
        .lock()
        .expect("subscription read failures")
        .as_mut()
        .is_some_and(|accounts| accounts.remove(&account))
}

/// Pauses the next live loop for one Account after its initial catch-up.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_live_for_test(account: Id) -> neha_record::pause::PauseGuard<Id> {
    LIVE_PAUSES.arm(account)
}

#[cfg(any(test, feature = "test-support"))]
async fn live_pause(account: Id) {
    LIVE_PAUSES.hit(&account).await;
}

/// Pauses the next recovery send for one Account before its liveness check.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_recovery_for_test(account: Id) -> neha_record::pause::PauseGuard<Id> {
    RECOVERY_PAUSES.arm(account)
}

#[cfg(any(test, feature = "test-support"))]
async fn recovery_pause(account: Id) {
    RECOVERY_PAUSES.hit(&account).await;
}

/// Returns the number of record recoveries started for one Account.
#[cfg(test)]
pub(crate) fn recovery_count_for_test(account: Id) -> usize {
    *RECOVERY_CALLS
        .lock()
        .expect("subscription recovery counts")
        .as_ref()
        .and_then(|counts| counts.get(&account))
        .unwrap_or(&0)
}

#[cfg(any(test, feature = "test-support"))]
fn note_recovery(account: Id) {
    *RECOVERY_CALLS
        .lock()
        .expect("subscription recovery counts")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(account)
        .or_default() += 1;
}

#[cfg(not(any(test, feature = "test-support")))]
fn note_recovery(_account: Id) {}

/// The largest cursor gap a subscription catches up from the record.
const MAX_CATCHUP: i64 = 2000;

pub(super) struct SubscriptionRequest {
    pub(super) cursor: Option<neha::seq::Seq>,
    pub(super) tail: bool,
    pub(super) limit: Option<usize>,
    /// Whether the client declared the Space-limits capability, so it can
    /// decode `neha.space.limits_updated` frames.
    pub(super) supports_space_limits: bool,
}

/// Why one subscription forwarder stopped.
///
/// An ended subscription normally leaves the connection open for commands and
/// a later `Subscribe`; a failed record read or liveness check ends the
/// connection so the client reconnects and catches up from its cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForwarderEnd {
    /// The subscription queue closed: the subscription is inactive while the
    /// socket stays open.
    QueueClosed,
    /// The forwarder ended cleanly: it sent its final protocol frame, its queue
    /// was superseded, or its output closed; the socket stays open.
    Completed,
    /// The record could not be read; the socket must close.
    StoreFailed,
    /// The session liveness check failed; the socket must close.
    SessionCheckFailed,
    /// The session is no longer live; the socket ends with Unauthorized.
    SessionGone,
    /// The Hot state needed to judge events is unusable; the socket must close.
    Failed,
}

struct CatchUp<'a> {
    reader: &'a StoreReader,
    out: Out<'a>,
    server: &'a SpaceServer,
    session: &'a crate::identity::Session,
    limit: Option<usize>,
    account: Id,
    visibility: VisibilitySource<'a>,
    supports_space_limits: bool,
}

#[derive(Clone, Copy)]
enum VisibilitySource<'a> {
    Hot(&'a SharedState),
    /// The historical test seam supplies a complete view itself.
    #[cfg(any(test, feature = "test-support"))]
    Hook(&'a (dyn Fn() -> Visibility + Send + Sync)),
}

pub(super) async fn send_heartbeat(
    server: &SpaceServer,
    account: Id,
    session: &crate::identity::Session,
    out: &mpsc::Sender<OutboundFrame>,
) -> Result<(), ()> {
    match server.session_is_live_with_source(account, session).await {
        Ok(true) => {}
        Ok(false) => {
            let _ = send(
                out,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Unauthorized,
                    message: "this session was removed".to_owned(),
                },
            )
            .await;
            return Err(());
        }
        // A Space that cannot ask the deployment fails closed: the next
        // heartbeat or reconnect can admit the Session again.
        Err(_) => return Err(()),
    }
    let cursor = server
        .store
        .last_seq()
        .await
        .unwrap_or(neha::seq::Seq::ZERO);
    send(out, ServerFrame::Heartbeat { cursor }).await
}

pub(super) fn spawn_forwarder(
    mut queue: SubscriptionQueue,
    server: Arc<SpaceServer>,
    out: mpsc::Sender<OutboundFrame>,
    request: SubscriptionRequest,
    (account, session): (Id, crate::identity::Session),
) -> JoinHandle<ForwarderEnd> {
    tokio::spawn(async move {
        let SubscriptionRequest {
            cursor,
            tail,
            limit,
            supports_space_limits,
        } = request;
        // The socket ends a removed session too; the forwarder checks on its
        // own so a lost end cannot leave events streaming to it.
        let mut revocations = server.revocations.subscribe();
        match server.session_is_live_with_source(account, &session).await {
            Ok(true) => {}
            Ok(false) => return ForwarderEnd::SessionGone,
            Err(_) => return ForwarderEnd::SessionCheckFailed,
        }
        let reader = server.store.reader();
        let context = CatchUp {
            reader: &reader,
            out: Out::Outbound(&out),
            server: &server,
            session: &session,
            limit,
            account,
            visibility: VisibilitySource::Hot(&server.state),
            supports_space_limits,
        };
        let mut cursor = match start_subscription(
            server.store.backend(),
            &context,
            &mut revocations,
            cursor,
            tail,
        )
        .await
        {
            Ok(Some(cursor)) => cursor,
            Ok(None) => return ForwarderEnd::Completed,
            Err(StreamError::Oversized(event)) => {
                let _ = send(&out, oversized_event_frame(event)).await;
                return ForwarderEnd::Completed;
            }
            Err(StreamError::Closed | StreamError::CursorExpired) => {
                return ForwarderEnd::Completed;
            }
            Err(StreamError::SessionGone) => return ForwarderEnd::SessionGone,
            Err(StreamError::Store) => return ForwarderEnd::StoreFailed,
        };
        #[cfg(any(test, feature = "test-support"))]
        live_pause(account).await;
        loop {
            if !queue.is_current() {
                return ForwarderEnd::Completed;
            }
            if let Some(recovery_cursor) = queue.take_overflow(cursor) {
                crate::metrics::install().ws_events_lagged();
                match recover_subscription(
                    server.store.backend(),
                    &context,
                    &mut revocations,
                    recovery_cursor,
                )
                .await
                {
                    Ok(Some(next)) => cursor = next,
                    Ok(None) => return ForwarderEnd::Completed,
                    Err(StreamError::Oversized(event)) => {
                        let _ = send(&out, oversized_event_frame(event)).await;
                        return ForwarderEnd::Completed;
                    }
                    Err(StreamError::Store) => return ForwarderEnd::StoreFailed,
                    Err(StreamError::Closed | StreamError::CursorExpired) => {
                        return ForwarderEnd::Completed;
                    }
                    Err(StreamError::SessionGone) => return ForwarderEnd::SessionGone,
                }
                continue;
            }
            if queue.take_gap() {
                match recover_subscription(
                    server.store.backend(),
                    &context,
                    &mut revocations,
                    cursor,
                )
                .await
                {
                    Ok(Some(next)) => cursor = next,
                    Ok(None) => return ForwarderEnd::Completed,
                    Err(StreamError::Oversized(event)) => {
                        let _ = send(&out, oversized_event_frame(event)).await;
                        return ForwarderEnd::Completed;
                    }
                    Err(StreamError::Store) => return ForwarderEnd::StoreFailed,
                    Err(StreamError::Closed | StreamError::CursorExpired) => {
                        return ForwarderEnd::Completed;
                    }
                    Err(StreamError::SessionGone) => return ForwarderEnd::SessionGone,
                }
                continue;
            }
            let received = tokio::select! {
                biased;
                revoked = revocations.recv() => {
                    if super::super::sessions::revocation_ends(&server, account, &session, revoked).await {
                        return ForwarderEnd::SessionGone;
                    }
                    continue;
                }
                event = queue.receiver.recv() => event,
                _ = queue.notify.notified() => continue,
            };
            match received {
                Some(LiveEvent {
                    event,
                    routing,
                    contiguous_from,
                }) => {
                    if event.seq <= cursor {
                        continue;
                    }
                    let mut revocation_lagged = false;
                    loop {
                        match revocations.try_recv() {
                            Ok(ended) if ended == session.id => return ForwarderEnd::SessionGone,
                            Ok(_) => {}
                            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                                revocation_lagged = true;
                            }
                            Err(
                                broadcast::error::TryRecvError::Empty
                                | broadcast::error::TryRecvError::Closed,
                            ) => break,
                        }
                    }
                    let live = if revocation_lagged {
                        server.session_is_live_with_source(account, &session).await
                    } else {
                        server.session_is_live_cached(account, &session).await
                    };
                    match live {
                        Ok(true) => {}
                        Ok(false) => return ForwarderEnd::SessionGone,
                        Err(_) => return ForwarderEnd::SessionCheckFailed,
                    }
                    // Publishers append and then broadcast independently, so a
                    // later sequence may arrive first. Drain the ordered record
                    // whenever the router cannot prove every intermediate
                    // sequence was contiguously published and skipped while
                    // this subscription was active.
                    if !queue.is_contiguous(cursor, event.seq, contiguous_from) {
                        match recover_subscription(
                            server.store.backend(),
                            &context,
                            &mut revocations,
                            cursor,
                        )
                        .await
                        {
                            Ok(Some(next)) => cursor = next,
                            Ok(None) => return ForwarderEnd::Completed,
                            Err(StreamError::Oversized(event)) => {
                                let _ = send(&out, oversized_event_frame(event)).await;
                                return ForwarderEnd::Completed;
                            }
                            Err(StreamError::Store) => return ForwarderEnd::StoreFailed,
                            Err(StreamError::Closed | StreamError::CursorExpired) => {
                                return ForwarderEnd::Completed;
                            }
                            Err(StreamError::SessionGone) => {
                                return ForwarderEnd::SessionGone;
                            }
                        }
                        continue;
                    }
                    let seq = event.seq;
                    if !context.supports_space_limits
                        && event.event.kind == neha::record::EventKind::SpaceLimitsUpdated
                    {
                        cursor = seq;
                        continue;
                    }
                    let fresh_page_routing =
                        match refresh_live_page_routing(&server, &event.event, routing.as_deref())
                            .await
                        {
                            Ok(updated) => updated,
                            Err(_) => return ForwarderEnd::StoreFailed,
                        };
                    // A client sees its own events and the Space-wide ones;
                    // a skipped event still advances the cursor, so a later
                    // reconnect neither repeats nor misses it.
                    let view = match server.state.read() {
                        Ok(state) => Visibility::for_events(
                            &AudienceContext::Live {
                                state: &state,
                                routing: fresh_page_routing.as_ref().or(routing.as_deref()),
                            },
                            account,
                            std::slice::from_ref(&event.event),
                        ),
                        // A poisoned Hot state is fatal and already closing the
                        // Space; this connection must not keep judging events.
                        Err(_) => return ForwarderEnd::Failed,
                    };
                    let Some(projected) = project_for_viewer(account, &event.event, &view) else {
                        cursor = seq;
                        continue;
                    };
                    let encoded = match projected {
                        ProjectedEvent::Unmodified => match shared_event_frame(&event) {
                            Some(encoded) => encoded,
                            None => return ForwarderEnd::Completed,
                        },
                        ProjectedEvent::Custom(custom) => match encode_event_frame(&custom) {
                            Ok(encoded) => encoded,
                            Err(_) => return ForwarderEnd::Completed,
                        },
                    };
                    if !frame_text_fits(&encoded) {
                        let _ = send(&out, oversized_event_frame(seq)).await;
                        return ForwarderEnd::Completed;
                    }
                    if out.send(OutboundFrame::Encoded(encoded)).await.is_err() {
                        return ForwarderEnd::Completed;
                    }
                    cursor = seq;
                }
                None => return ForwarderEnd::QueueClosed,
            }
        }
    })
}

/// Resolves the current Page ACL for a queued Page content event.
///
/// Hot State keeps no Page ACLs, so a `PageAccessChanged` or `PageDeleted`
/// committed between live enqueue and dequeue must still take effect. The
/// publisher records every Page event's resulting ACL (or absence) in the
/// fanout's shared Page routing cache before any subscriber dequeues it, so
/// this lookup is shared instead of one SQL read per connection. A cache miss
/// (a cascade invalidation, or a test publisher without routing metadata)
/// reads SQL once and records the result unless a newer publish superseded
/// it.
async fn refresh_live_page_routing(
    server: &SpaceServer,
    event: &neha::record::Event,
    routing: Option<&neha_record::commit::CommitRoutingMeta>,
) -> Result<Option<neha_record::commit::CommitRoutingMeta>, StreamError> {
    if !matches!(
        event.kind,
        neha::record::EventKind::PageCreated
            | neha::record::EventKind::PageSaved
            | neha::record::EventKind::PageRenamed
            | neha::record::EventKind::PageArchived
    ) {
        return Ok(None);
    }
    let mut meta = routing.cloned().unwrap_or_default();
    if let Some(page_id) = event
        .data
        .get("page")
        .and_then(|value| value.as_str())
        .and_then(|text| text.parse::<Id>().ok())
    {
        let page_routing = server.fanout.page_routing();
        let (generation, cached) = page_routing.get(page_id);
        match cached {
            Some(Some(route)) => {
                meta.pages.insert(page_id, route);
            }
            Some(None) => {
                meta.pages.remove(&page_id);
            }
            None => match server.store.reader().page_by_id(page_id).await {
                Ok(Some(row)) => {
                    let route = neha_record::commit::PageRoutingMeta {
                        owner: row.owner,
                        access: row.access,
                        source_chat: row.chat,
                        read_only: row.read_only,
                    };
                    page_routing.insert_if_generation(generation, page_id, Some(route.clone()));
                    meta.pages.insert(page_id, route);
                }
                Ok(None) => {
                    page_routing.insert_if_generation(generation, page_id, None);
                    meta.pages.remove(&page_id);
                }
                Err(_) => return Err(StreamError::Store),
            },
        }
    }
    Ok(Some(meta))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recovery {
    History,
    Tail(neha::seq::Seq),
    Expired,
}

fn recovery(cursor: neha::seq::Seq, last_seq: neha::seq::Seq) -> Recovery {
    if cursor > last_seq {
        return Recovery::Tail(last_seq);
    }
    if last_seq.as_i64().saturating_sub(cursor.as_i64()) <= MAX_CATCHUP {
        return Recovery::History;
    }
    Recovery::Expired
}

async fn record_last_seq(
    store: &dyn neha_record_sql::store::RecordBackend,
) -> Result<neha::seq::Seq, StreamError> {
    store.last_seq().await.map_err(|error| {
        crate::metrics::install().store_error("subscription_read");
        tracing::error!(
            target: "neha::store",
            event = "store.fail",
            operation = "subscription_read",
            error_message = scrub_error(&error.to_string()).as_str(),
            "a subscription read failed"
        );
        StreamError::Store
    })
}

type LiveSession<'a> = (&'a SpaceServer, Id, &'a crate::identity::Session);

async fn send_checked(
    out: Out<'_>,
    delivery: Delivery,
    live: Option<LiveSession<'_>>,
) -> Result<(), StreamError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some((_, account, _)) = live {
        recovery_pause(account).await;
    }
    if let Some((server, account, session)) = live {
        match server.session_is_live_with_source(account, session).await {
            Ok(true) => {}
            // A removed session ends the socket with Unauthorized instead of
            // leaving it heartbeating until its next check.
            Ok(false) => return Err(StreamError::SessionGone),
            // A liveness check that cannot reach its authority is a dependency
            // failure: end the connection so the client reconnects.
            Err(_) => return Err(StreamError::Store),
        }
    }
    match (out, delivery) {
        (Out::Frames(sender), Delivery::Frame(frame)) => {
            sender.send(frame).await.map_err(|_| StreamError::Closed)
        }
        (Out::Frames(sender), Delivery::Snapshot { cursor, events, .. }) => sender
            .send(ServerFrame::Snapshot { cursor, events })
            .await
            .map_err(|_| StreamError::Closed),
        (Out::Outbound(sender), Delivery::Frame(frame)) => {
            let text = encode_frame(&frame).map_err(|_| StreamError::Closed)?;
            if !frame_text_fits(&text) {
                return Err(StreamError::Closed);
            }
            sender
                .send(OutboundFrame::Encoded(text))
                .await
                .map_err(|_| StreamError::Closed)
        }
        (Out::Outbound(sender), Delivery::Snapshot { encoded, .. }) => {
            let Some(encoded) = encoded else {
                return Err(StreamError::Closed);
            };
            sender
                .send(OutboundFrame::Encoded(encoded))
                .await
                .map_err(|_| StreamError::Closed)
        }
    }
}

async fn send_tail(
    out: Out<'_>,
    last_seq: neha::seq::Seq,
    live: Option<LiveSession<'_>>,
) -> Result<neha::seq::Seq, StreamError> {
    send_snapshot(out, last_seq, Vec::new(), &[], live).await?;
    Ok(last_seq)
}

async fn acquire_catchup_permit<'a>(
    server: &'a SpaceServer,
    account: Id,
    session: &crate::identity::Session,
    revocations: Option<&mut broadcast::Receiver<Id>>,
) -> Result<tokio::sync::SemaphorePermit<'a>, StreamError> {
    let Some(revocations) = revocations else {
        return server
            .catchup_work
            .acquire()
            .await
            .map_err(|_| StreamError::Closed);
    };
    loop {
        tokio::select! {
            biased;
            revoked = revocations.recv() => {
                match revoked {
                    Ok(ended) if ended == session.id => return Err(StreamError::SessionGone),
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        match server.session_is_live_with_source(account, session).await {
                            Ok(true) => continue,
                            Ok(false) => return Err(StreamError::SessionGone),
                            Err(_) => return Err(StreamError::Store),
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return server
                            .catchup_work
                            .acquire()
                            .await
                            .map_err(|_| StreamError::Closed);
                    }
                }
            }
            permit = server.catchup_work.acquire() => {
                return permit.map_err(|_| StreamError::Closed);
            }
        }
    }
}

async fn recovery_jitter(
    server: &SpaceServer,
    account: Id,
    session: &crate::identity::Session,
    revocations: &mut broadcast::Receiver<Id>,
) -> Result<(), StreamError> {
    let delay_ms = rand::rng().random_range(0..=RECOVERY_JITTER_MAX_MS);
    if delay_ms == 0 {
        return Ok(());
    }
    let sleep = tokio::time::sleep(Duration::from_millis(delay_ms));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            revoked = revocations.recv() => {
                match revoked {
                    Ok(ended) if ended == session.id => return Err(StreamError::SessionGone),
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        match server.session_is_live_with_source(account, session).await {
                            Ok(true) => continue,
                            Ok(false) => return Err(StreamError::SessionGone),
                            Err(_) => return Err(StreamError::Store),
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        sleep.await;
                        return Ok(());
                    }
                }
            }
            () = &mut sleep => return Ok(()),
        }
    }
}

async fn recover_at(
    context: &CatchUp<'_>,
    revocations: Option<&mut broadcast::Receiver<Id>>,
    last_seq: neha::seq::Seq,
    cursor: neha::seq::Seq,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    match recovery(cursor, last_seq) {
        Recovery::History => match catch_up_checked(
            context.reader,
            context.out,
            cursor,
            context.limit,
            context.account,
            context.visibility,
            Some((context.server, context.account, context.session)),
            context.supports_space_limits,
            revocations,
        )
        .await
        {
            Ok(next) => Ok(Some(next)),
            Err(StreamError::CursorExpired) => {
                send_checked(
                    context.out,
                    Delivery::Frame(ServerFrame::Error {
                        id: None,
                        code: ErrorCode::CursorExpired,
                        message: "the subscription cursor was pruned; resync from snapshot"
                            .to_owned(),
                    }),
                    Some((context.server, context.account, context.session)),
                )
                .await?;
                Ok(None)
            }
            Err(error) => Err(error),
        },
        Recovery::Tail(last_seq) => send_tail(
            context.out,
            last_seq,
            Some((context.server, context.account, context.session)),
        )
        .await
        .map(Some),
        Recovery::Expired => {
            send_checked(
                context.out,
                Delivery::Frame(ServerFrame::Error {
                    id: None,
                    code: ErrorCode::CursorExpired,
                    message: format!(
                        "the subscription cursor is more than {MAX_CATCHUP} events behind"
                    ),
                }),
                Some((context.server, context.account, context.session)),
            )
            .await?;
            Ok(None)
        }
    }
}

async fn start_subscription(
    store: &dyn neha_record_sql::store::RecordBackend,
    context: &CatchUp<'_>,
    revocations: &mut broadcast::Receiver<Id>,
    cursor: Option<neha::seq::Seq>,
    tail: bool,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    #[cfg(any(test, feature = "test-support"))]
    if take_subscription_read_failure(context.account) {
        return Err(StreamError::Store);
    }
    let last_seq = {
        let _permit = acquire_catchup_permit(
            context.server,
            context.account,
            context.session,
            Some(revocations),
        )
        .await?;
        record_last_seq(store).await?
    };
    if tail {
        return send_tail(
            context.out,
            last_seq,
            Some((context.server, context.account, context.session)),
        )
        .await
        .map(Some);
    }
    recover_at(
        context,
        Some(revocations),
        last_seq,
        cursor.unwrap_or(neha::seq::Seq::ZERO),
    )
    .await
}

async fn recover_subscription(
    store: &dyn neha_record_sql::store::RecordBackend,
    context: &CatchUp<'_>,
    revocations: &mut broadcast::Receiver<Id>,
    cursor: neha::seq::Seq,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    note_recovery(context.account);
    #[cfg(any(test, feature = "test-support"))]
    if take_subscription_read_failure(context.account) {
        return Err(StreamError::Store);
    }
    recovery_jitter(
        context.server,
        context.account,
        context.session,
        revocations,
    )
    .await?;
    let last_seq = {
        let _permit = acquire_catchup_permit(
            context.server,
            context.account,
            context.session,
            Some(revocations),
        )
        .await?;
        record_last_seq(store).await?
    };
    recover_at(context, Some(revocations), last_seq, cursor).await
}

#[derive(Debug)]
pub(crate) enum StreamError {
    Store,
    CursorExpired,
    Oversized(neha::seq::Seq),
    Closed,
    SessionGone,
}

/// Builds the protocol error for one event too large to fit a frame.
fn oversized_event_frame(event: impl std::fmt::Display) -> ServerFrame {
    ServerFrame::ProtocolError {
        message: format!("event {event} is larger than the frame limit"),
        code: None,
        release: None,
    }
}

/// Sends one Snapshot frame, serializing each event at most once.
async fn send_snapshot(
    out: Out<'_>,
    cursor: neha::seq::Seq,
    events: Vec<neha::record::Event>,
    encoded_events: &[String],
    live: Option<LiveSession<'_>>,
) -> Result<(), StreamError> {
    let encoded = match out {
        Out::Outbound(_) => {
            Some(snapshot_text(cursor, encoded_events).map_err(|_| StreamError::Store)?)
        }
        Out::Frames(_) => None,
    };
    send_checked(
        out,
        Delivery::Snapshot {
            cursor,
            events,
            encoded,
        },
        live,
    )
    .await
}

/// Sends every recorded page that fits a frame, then returns the cursor.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn catch_up(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    visibility: &(dyn Fn() -> Visibility + Send + Sync),
) -> Result<neha::seq::Seq, StreamError> {
    catch_up_checked(
        reader,
        Out::Frames(out),
        cursor,
        limit,
        account,
        VisibilitySource::Hook(visibility),
        None,
        true,
        None,
    )
    .await
}

/// Catch-up through the same page-local routing used by production sockets.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) async fn catch_up_with_state(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    state: &SharedState,
) -> Result<neha::seq::Seq, StreamError> {
    catch_up_checked(
        reader,
        Out::Frames(out),
        cursor,
        limit,
        account,
        VisibilitySource::Hot(state),
        None,
        true,
        None,
    )
    .await
}

// Keep the historical catch_up seam stable; production adds the live session.
#[allow(clippy::too_many_arguments)]
async fn catch_up_checked(
    reader: &StoreReader,
    out: Out<'_>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    visibility: VisibilitySource<'_>,
    live: Option<LiveSession<'_>>,
    supports_space_limits: bool,
    mut revocations: Option<&mut broadcast::Receiver<Id>>,
) -> Result<neha::seq::Seq, StreamError> {
    let page_size = limit.unwrap_or(256).clamp(1, 256);
    let mut cursor = cursor;
    let mut sent = false;
    loop {
        // Hold a catchup_work permit only across the Record and routing reads;
        // always drop it before `send_checked` so slow sockets or test pauses
        // never starve other recovering subscriptions.
        let (page, routing, view) = {
            let _permit = if let Some((server, live_account, session)) = live {
                Some(
                    acquire_catchup_permit(
                        server,
                        live_account,
                        session,
                        revocations.as_deref_mut(),
                    )
                    .await?,
                )
            } else {
                None
            };
            let page =
                reader
                    .events_from(cursor, page_size)
                    .await
                    .map_err(|error| match error {
                        neha_record_sql::store::StoreError::CursorExpired { .. } => {
                            StreamError::CursorExpired
                        }
                        error => {
                            crate::metrics::install().store_error("subscription_read");
                            tracing::error!(
                                target: "neha::store",
                                event = "store.fail",
                                operation = "subscription_read",
                                error_message = scrub_error(&error.to_string()).as_str(),
                                "a subscription read failed"
                            );
                            StreamError::Store
                        }
                    })?;
            let (routing, view) = visibility.authorize(reader, account, &page.events).await?;
            (page, routing, view)
        };
        // Read the access after the page and its routing rows, not before
        // them: an event another socket wrote while those reads were in
        // flight is judged by the access that holds now.
        if page.events.is_empty() {
            if page.next > cursor {
                cursor = page.next;
                continue;
            }
            if !sent {
                send_snapshot(out, cursor, Vec::new(), &[], live).await?;
            }
            return Ok(cursor);
        }
        let full_page = page.events.len() == page_size;
        let page_next = page.next;
        // Only the account's own events and the Space-wide ones go into a
        // snapshot; a filtered event still counts as scanned, so the cursor
        // never repeats it. A sharing change rebuilds the snapshot before the
        // events after it, so a revocation in this page already hides what
        // comes next.
        let mut view = view;
        let mut events: Vec<neha::record::Event> = Vec::new();
        for event in &page.events {
            if !supports_space_limits && event.kind == neha::record::EventKind::SpaceLimitsUpdated {
                continue;
            }
            if audience::changes_audience(event.kind) {
                view = visibility.view(account, &page.events, routing.as_ref())?;
            }
            match project_for_viewer(account, event, &view) {
                Some(ProjectedEvent::Unmodified) => events.push(event.clone()),
                Some(ProjectedEvent::Custom(custom)) => events.push(custom),
                None => {}
            }
        }
        if events.is_empty() {
            cursor = page_next;
            if full_page {
                continue;
            }
            if !sent {
                send_snapshot(out, cursor, Vec::new(), &[], live).await?;
            }
            return Ok(cursor);
        }
        // Pack one page's projected events greedily into frames that fit the
        // frame limit. Every event is serialized once here and each frame is
        // assembled from those serializations, so a page larger than 1 MiB is
        // split in one O(N) pass instead of cloning and re-serializing a
        // shrinking prefix per popped event.
        let base_len = serde_json::to_string(&ServerFrame::Snapshot {
            cursor: page_next,
            events: Vec::new(),
        })
        .map_err(|_| StreamError::Store)?
        .len();
        let budget = MAX_FRAME_BYTES.saturating_sub(FRAME_HEADROOM);
        let mut chunks: Vec<(neha::seq::Seq, Vec<neha::record::Event>, Vec<String>)> = Vec::new();
        let mut chunk_events: Vec<neha::record::Event> = Vec::new();
        let mut chunk_json: Vec<String> = Vec::new();
        let mut added = 0usize;
        let mut oversized = None;
        for event in events {
            let encoded =
                serde_json::to_string(&event).map_err(|_| StreamError::Oversized(event.seq))?;
            let extra = encoded.len() + usize::from(!chunk_json.is_empty());
            if base_len + added + extra > budget {
                if chunk_json.is_empty() {
                    oversized = Some(event.seq);
                    break;
                }
                let chunk_cursor = chunk_events
                    .last()
                    .map(|last: &neha::record::Event| last.seq)
                    .unwrap_or(page_next);
                chunks.push((
                    chunk_cursor,
                    std::mem::take(&mut chunk_events),
                    std::mem::take(&mut chunk_json),
                ));
                added = 0;
            }
            let extra = encoded.len() + usize::from(!chunk_json.is_empty());
            if base_len + added + extra > budget {
                // This event cannot fit any frame; the prefix already packed
                // is delivered first, exactly like a trimmed page used to be.
                oversized = Some(event.seq);
                break;
            }
            added += extra;
            chunk_json.push(encoded);
            chunk_events.push(event);
        }
        if !chunk_json.is_empty() {
            // The final chunk contains every remaining event of the page, or
            // ends where an oversized event stopped the scan.
            let chunk_cursor = if oversized.is_some() {
                chunk_events
                    .last()
                    .map(|last: &neha::record::Event| last.seq)
                    .unwrap_or(page_next)
            } else {
                page_next
            };
            chunks.push((chunk_cursor, chunk_events, chunk_json));
        }
        for (chunk_cursor, events, encoded_events) in chunks {
            send_snapshot(out, chunk_cursor, events, &encoded_events, live).await?;
            sent = true;
        }
        if let Some(seq) = oversized {
            return Err(StreamError::Oversized(seq));
        }
        if !full_page {
            return Ok(page_next);
        }
        cursor = page_next;
    }
}

impl VisibilitySource<'_> {
    async fn authorize(
        &self,
        reader: &StoreReader,
        account: Id,
        events: &[neha::record::Event],
    ) -> Result<(Option<RoutingAuthority>, Visibility), StreamError> {
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::Hook(visibility) => Ok((None, visibility())),
            Self::Hot(state) => {
                let ids = audience::routing_ids(events);
                let has_routing = !ids.is_empty();
                let before = if has_routing {
                    let state = match state.read() {
                        Ok(state) => state,
                        Err(_) => return Err(StreamError::Closed),
                    };
                    HotPresence::observe(&state, &ids)
                } else {
                    HotPresence::default()
                };
                let routing = if has_routing {
                    Some(reader.routing_for(&ids).await.map_err(|error| {
                        crate::metrics::install().store_error("subscription_routing");
                        tracing::error!(
                            target: "neha::store",
                            event = "store.fail",
                            operation = "subscription_routing",
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "a subscription routing read failed"
                        );
                        StreamError::Store
                    })?)
                } else {
                    None
                };
                let state = match state.read() {
                    Ok(state) => state,
                    Err(_) => return Err(StreamError::Closed),
                };
                let after = HotPresence::observe(&state, &ids);
                let authority = routing.map(|routing| {
                    let mut authority = RoutingAuthority {
                        routing,
                        hot: after,
                    };
                    authority.retain_live(&before);
                    authority
                });
                let view = Visibility::for_events(
                    &AudienceContext::CatchUp {
                        state: &state,
                        authority: authority.as_ref(),
                    },
                    account,
                    events,
                );
                Ok((authority, view))
            }
        }
    }

    fn view(
        &self,
        account: Id,
        events: &[neha::record::Event],
        authority: Option<&RoutingAuthority>,
    ) -> Result<Visibility, StreamError> {
        match self {
            Self::Hot(state) => {
                let state = state.read().map_err(|_| StreamError::Closed)?;
                Ok(Visibility::for_events(
                    &AudienceContext::CatchUp {
                        state: &state,
                        authority,
                    },
                    account,
                    events,
                ))
            }
            #[cfg(any(test, feature = "test-support"))]
            Self::Hook(visibility) => Ok(visibility()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use neha::id::Id;
    use neha::record::{Author, Event, EventKind, PageAccess};
    use neha::seq::Seq;
    use neha::surface::ServerFrame;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use super::*;
    use crate::commit::CommitRoutingMeta;
    use crate::fanout::{
        BroadcastEvent, ConnectionId, FanoutRouter, LiveEvent, publish_with_routing,
    };
    use neha_record::audience::{AudienceContext, ProjectedEvent, Visibility, project_for_viewer};
    use neha_record::state::{
        ApprovalView, BoardView, BotView, ChatView, ColdAccess as _, ColdSnapshot, FatalHandlers,
        GroupView, Lookup, PageAcl, PageRecord, QuestionView, ReplayState, RunView, SharedState,
        State, TaskView, UserView,
    };
    use neha_record_sql::store::{
        ApprovalRouting, EventPage, PageRouting, Routing, RoutingIds, RunRouting, StoreError,
        TaskRouting,
    };

    /// Decodes one frame produced by the production writer path.
    fn decode_outbound(frame: OutboundFrame) -> ServerFrame {
        match frame {
            OutboundFrame::Frame(frame) => frame,
            OutboundFrame::Encoded(text) => {
                serde_json::from_str(&text).expect("a serialized frame")
            }
        }
    }

    /// An event written by the kind's author, with the data a test names.
    fn event(kind: EventKind, author: Author, data: Value) -> Event {
        Event {
            seq: Seq::ZERO,
            kind,
            version: 1,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author,
            acting: None,
            command: None,
            data,
        }
    }

    fn full_view(
        state: &dyn neha_record::audience::AudienceState,
        account: Id,
        event: &Event,
    ) -> Visibility {
        Visibility::for_events(
            &AudienceContext::FullState(state),
            account,
            std::slice::from_ref(event),
        )
    }

    /// The event one viewer receives, whichever projection kind produced it.
    fn shown(account: Id, event: &Event, view: &Visibility) -> Option<Event> {
        match project_for_viewer(account, event, view)? {
            ProjectedEvent::Unmodified => Some(event.clone()),
            ProjectedEvent::Custom(event) => Some(event),
        }
    }

    fn full_projection(
        state: &dyn neha_record::audience::AudienceState,
        account: Id,
        event: Event,
    ) -> Option<Event> {
        let view = full_view(state, account, &event);
        shown(account, &event, &view)
    }

    fn every_event_kind() -> &'static [EventKind] {
        &[
            EventKind::UserJoined,
            EventKind::UserRemoved,
            EventKind::UserUpdated,
            EventKind::UserTransferred,
            EventKind::InvitationChanged,
            EventKind::SpaceUpdated,
            EventKind::SpaceQuotasUpdated,
            EventKind::SpaceLimitsUpdated,
            EventKind::SpaceReviewModel,
            EventKind::ProviderAdded,
            EventKind::ProviderModelsUpdated,
            EventKind::ProviderUpdated,
            EventKind::ProviderKeyReplaced,
            EventKind::ProviderRemoved,
            EventKind::BotCreated,
            EventKind::BotMoved,
            EventKind::BotUpdated,
            EventKind::BotRenamed,
            EventKind::BotAccessChanged,
            EventKind::BotDeleted,
            EventKind::BotTemplateLinkPublished,
            EventKind::BotTemplateLinkRevoked,
            EventKind::ComputerCreated,
            EventKind::ComputerUpdated,
            EventKind::ComputerRenamed,
            EventKind::ComputerDeleted,
            EventKind::ComputerGrantAdded,
            EventKind::ComputerGrantRemoved,
            EventKind::LocalExecutionPolicySet,
            EventKind::ComputerAppGrantSet,
            EventKind::ComputerAppGrantRevoked,
            EventKind::ComputerAppForegroundPolicySet,
            EventKind::ChatCreated,
            EventKind::GroupCreated,
            EventKind::GroupUpdated,
            EventKind::GroupMemberAdded,
            EventKind::GroupMemberRemoved,
            EventKind::GroupArchived,
            EventKind::GroupDeleted,
            EventKind::GroupGrantSet,
            EventKind::GroupGrantRevoked,
            EventKind::GroupBotSubscriptionSet,
            EventKind::GroupStateChanged,
            EventKind::GroupBoardSet,
            EventKind::GroupCanvasSaved,
            EventKind::ThreadArchived,
            EventKind::TaskCreated,
            EventKind::TaskUpdated,
            EventKind::TaskStateChanged,
            EventKind::BoardCreated,
            EventKind::BoardUpdated,
            EventKind::BoardGrantSet,
            EventKind::BoardGrantRevoked,
            EventKind::BoardArchived,
            EventKind::BoardCanvasSaved,
            EventKind::BoardDeleted,
            EventKind::MessageAdded,
            EventKind::FileAdded,
            EventKind::FileDeleted,
            EventKind::PageCreated,
            EventKind::PageSaved,
            EventKind::PageRenamed,
            EventKind::PageAccessChanged,
            EventKind::PageDeleted,
            EventKind::PageTransferred,
            EventKind::PageArchived,
            EventKind::PagePublicLinkEnabled,
            EventKind::PagePublicLinkRevoked,
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunContext,
            EventKind::RunAccess,
            EventKind::RunFinished,
            EventKind::RunStep,
            EventKind::ActionStarted,
            EventKind::ActionFinished,
            EventKind::RunReply,
            EventKind::RunSteered,
            EventKind::SubagentAnswered,
            EventKind::ApprovalRequested,
            EventKind::ApprovalDecided,
            EventKind::ApprovalExpired,
            EventKind::RuleAdded,
            EventKind::RuleRemoved,
            EventKind::SkillAdded,
            EventKind::SkillUpdated,
            EventKind::SkillRemoved,
            EventKind::BotSkillEnabled,
            EventKind::BotSkillDisabled,
            EventKind::McpServerAdded,
            EventKind::McpServerUpdated,
            EventKind::McpServerRemoved,
            EventKind::McpServerAuthRequired,
            EventKind::McpOAuthClientSet,
            EventKind::McpOAuthClientCleared,
            EventKind::BotMcpEnabled,
            EventKind::BotMcpDisabled,
            EventKind::PluginInstalled,
            EventKind::PluginUpdated,
            EventKind::PluginRemoved,
            EventKind::PluginEnabled,
            EventKind::PluginDisabled,
            EventKind::PluginReported,
            EventKind::MemoryAdded,
            EventKind::MemoryRemoved,
            EventKind::MemoryAnswered,
            EventKind::ChatCompacted,
            EventKind::RunPlanned,
            EventKind::PlanUpdated,
            EventKind::VaultRequested,
            EventKind::VaultSaved,
            EventKind::VaultAnswered,
            EventKind::VaultDeclined,
            EventKind::CredentialExpired,
            EventKind::VaultRemoved,
            EventKind::VaultUsed,
            EventKind::VaultUpdated,
            EventKind::VaultRequestGranted,
            EventKind::ScreenControl,
            EventKind::RunWaiting,
            EventKind::RunResumed,
            EventKind::QuestionRequested,
            EventKind::QuestionDecided,
            EventKind::QuestionExpired,
            EventKind::AutomationAdded,
            EventKind::AutomationUpdated,
            EventKind::AutomationRemoved,
            EventKind::AutomationFired,
            EventKind::AutomationFingerprint,
            EventKind::AutomationAutoPaused,
            EventKind::AutomationStopped,
            EventKind::NotificationMuted,
            EventKind::SummonAdded,
            EventKind::SummonDismissed,
            EventKind::UserInFlightMode,
            EventKind::UserApprovalMode,
            EventKind::UserWebSearchSet,
            EventKind::UserPrimaryBotSet,
            EventKind::ApprovalExceptionAdded,
            EventKind::ApprovalExceptionRemoved,
            EventKind::ApprovalExceptionToggled,
            EventKind::LabsFlagSet,
        ]
    }

    /// The independent full-State visibility oracle for a complete State.
    fn full_visibility(state: &ReplayState, account: Id) -> Visibility {
        let cold = state.cold_snapshot();
        let administers = state
            .users
            .get(&account)
            .is_some_and(|user| user.role.administers());
        Visibility {
            administers,
            bot_owners: state.bots.values().map(|bot| (bot.id, bot.owner)).collect(),
            known_users: state.users.keys().copied().collect(),
            container_post_users: state
                .groups
                .values()
                .filter(|group| !group.archived)
                .flat_map(|group| {
                    let owner = group.owner;
                    group
                        .members
                        .iter()
                        .filter_map(move |member| match member.member {
                            neha::record::GroupMemberRef::User { id }
                                if member.role.includes(neha::record::GroupRole::Post) =>
                            {
                                Some((group.id, id))
                            }
                            _ => None,
                        })
                        .chain(std::iter::once((group.id, owner)))
                })
                .chain(
                    state
                        .boards
                        .values()
                        .filter(|board| board.standalone && !board.archived)
                        .flat_map(|board| {
                            let owner = board.owner;
                            board
                                .members
                                .iter()
                                .filter_map(move |member| match member.member {
                                    neha::record::GroupMemberRef::User { id }
                                        if member.role.includes(neha::record::GroupRole::Post) =>
                                    {
                                        Some((board.board, id))
                                    }
                                    _ => None,
                                })
                                .chain(std::iter::once((board.board, owner)))
                        }),
                )
                .collect(),
            public_post_containers: state
                .groups
                .values()
                .filter(|group| {
                    !group.archived
                        && group
                            .everyone
                            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                })
                .map(|group| group.id)
                .chain(
                    state
                        .boards
                        .values()
                        .filter(|board| {
                            board.standalone
                                && !board.archived
                                && board.everyone.is_some_and(|role| {
                                    role.includes(neha::record::GroupRole::Post)
                                })
                        })
                        .map(|board| board.board),
                )
                .collect(),
            container_read_users: state
                .groups
                .values()
                .flat_map(|group| {
                    let owner = group.owner;
                    group
                        .members
                        .iter()
                        .filter_map(move |member| match member.member {
                            neha::record::GroupMemberRef::User { id }
                                if member.role.includes(neha::record::GroupRole::Read) =>
                            {
                                Some((group.id, id))
                            }
                            _ => None,
                        })
                        .chain(std::iter::once((group.id, owner)))
                })
                .chain(
                    state
                        .boards
                        .values()
                        .filter(|board| board.standalone)
                        .flat_map(|board| {
                            let owner = board.owner;
                            board
                                .members
                                .iter()
                                .filter_map(move |member| match member.member {
                                    neha::record::GroupMemberRef::User { id }
                                        if member.role.includes(neha::record::GroupRole::Read) =>
                                    {
                                        Some((board.board, id))
                                    }
                                    _ => None,
                                })
                                .chain(std::iter::once((board.board, owner)))
                        }),
                )
                .collect(),
            public_read_containers: state
                .groups
                .values()
                .filter(|group| {
                    group
                        .everyone
                        .is_some_and(|role| role.includes(neha::record::GroupRole::Read))
                })
                .map(|group| group.id)
                .chain(
                    state
                        .boards
                        .values()
                        .filter(|board| {
                            board.standalone
                                && board.everyone.is_some_and(|role| {
                                    role.includes(neha::record::GroupRole::Read)
                                })
                        })
                        .map(|board| board.board),
                )
                .collect(),
            usable_bots: state
                .bots
                .values()
                .filter(|bot| bot.access.allows(bot.owner, account))
                .map(|bot| bot.id)
                .collect(),
            owned_bots: state
                .bots
                .values()
                .filter(|bot| bot.owner == account)
                .map(|bot| bot.id)
                .collect(),
            readable_chats: state
                .chats
                .values()
                .filter(|chat| state.reads_chat(chat.id, account).is_some())
                .map(|chat| chat.id)
                .collect(),
            readable_runs: state
                .runs
                .values()
                .filter(|run| run.acting == account && state.reads_conversation(run.chat, account))
                .map(|run| run.id)
                .collect(),
            readable_groups: state
                .groups
                .values()
                .filter(|group| state.user_in_group(group.id, account))
                .map(|group| group.id)
                .collect(),
            posting_groups: state
                .groups
                .values()
                .filter(|group| {
                    !group.archived
                        && state
                            .group_role(group.id, account)
                            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                })
                .map(|group| group.id)
                .collect(),
            known_groups: state.groups.keys().copied().collect(),
            known_boards: state
                .boards
                .values()
                .filter(|board| board.standalone)
                .map(|board| board.board)
                .collect(),
            posting_boards: state
                .boards
                .values()
                .filter(|board| {
                    board.standalone
                        && !board.archived
                        && neha_record::state::HasGrants::grants(*board).can_post(account)
                })
                .map(|board| board.board)
                .collect(),
            board_bots: state
                .boards
                .values()
                .filter(|board| board.standalone)
                .flat_map(|board| {
                    board
                        .members
                        .iter()
                        .filter_map(|member| match member.member {
                            neha::record::GroupMemberRef::Bot { id } => Some((board.board, id)),
                            neha::record::GroupMemberRef::User { .. } => None,
                        })
                })
                .collect(),
            group_bots: state
                .groups
                .values()
                .flat_map(|group| {
                    group
                        .members
                        .iter()
                        .filter_map(|member| match member.member {
                            neha::record::GroupMemberRef::Bot { id } => Some((group.id, id)),
                            neha::record::GroupMemberRef::User { .. } => None,
                        })
                })
                .collect(),
            approval_conversations: state
                .approvals()
                .map(|approval| (approval.approval, approval.chat))
                .collect(),
            approval_facts: state
                .approvals()
                .map(|approval| {
                    (
                        approval.approval,
                        neha_record::audience::ApprovalAudienceFacts {
                            computer: approval.computer,
                            transfer_from: (approval.tool == "transfer_file")
                                .then_some(approval.transfer_from)
                                .flatten(),
                            management: approval.reason
                                == neha::record::ApprovalReason::SpaceManagement,
                            bot: approval.bot,
                            acting: approval.acting,
                        },
                    )
                })
                .collect(),
            run_conversations: state
                .runs
                .iter()
                .map(|(run, view)| (*run, view.chat))
                .collect(),
            run_subagent_titles: state
                .runs
                .iter()
                .filter_map(|(run, view)| {
                    view.subagent_title
                        .as_ref()
                        .map(|title| (*run, title.clone()))
                })
                .collect(),
            run_review_contexts: state
                .runs
                .iter()
                .filter_map(|(run, view)| {
                    let external = neha_record::state::taint::run_external_tainted_hot(state, *run);
                    neha_record::state::approvals::review_context_for_run_with_taint(
                        view.origin,
                        external,
                    )
                    .map(|ctx| (*run, ctx))
                })
                .collect(),
            run_threads: state
                .runs
                .iter()
                .map(|(run, view)| (*run, state.run_thread_id(view)))
                .collect(),
            message_threads: cold
                .messages
                .iter_loaded()
                .filter_map(|message| message.thread_id.map(|thread| (message.id, thread)))
                .collect(),
            approval_runs: state
                .approvals()
                .map(|approval| (approval.approval, approval.run))
                .collect(),
            local_computer_owners: state
                .computers
                .values()
                .filter(|computer| computer.kind == "local")
                .map(|computer| (computer.id, computer.owner))
                .collect(),
            run_local_owners: state
                .runs
                .values()
                .filter_map(|run| {
                    let computer = state.computers.get(&run.computer?)?;
                    Some((run.id, (computer.kind == "local").then_some(computer.owner)))
                })
                .collect(),
            readable_pages: cold
                .page_acls
                .keys()
                .filter(|page| state.page_readable(**page, account))
                .copied()
                .collect(),
            page_sources: cold
                .page_acls
                .iter()
                .map(|(page, acl)| (*page, acl.source_chat))
                .collect(),
            task_groups: cold
                .tasks
                .values()
                .map(|task| (task.task, task.group))
                .collect(),
            readable_boards: state
                .boards
                .values()
                .filter(|board| crate::board::readable(state, board, account, administers))
                .map(|board| board.board)
                .collect(),
            readable_chats_known: true,
        }
    }

    struct Fixture {
        state: ReplayState,
        owner: Id,
        admin: Id,
        member: Id,
        stranger: Id,
        bot: Id,
        chat: Id,
        group: Id,
        public_group: Id,
        group_run: Id,
        approval: Id,
        question: Id,
        task: Id,
        page: Id,
        board: Id,
    }

    fn fixture() -> Fixture {
        let owner = Id::new();
        let admin = Id::new();
        let member = Id::new();
        let stranger = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let public_group = Id::new();
        let group_run = Id::new();
        let approval = Id::new();
        let question = Id::new();
        let task = Id::new();
        let page = Id::new();
        let board = Id::new();
        let mut state = State::default();
        for (id, role) in [
            (owner, "owner"),
            (admin, "admin"),
            (member, "member"),
            (stranger, "member"),
        ] {
            let user: UserView = serde_json::from_value(json!({
                "id": id,
                "display_name": role,
                "role": role,
            }))
            .unwrap();
            state.users.insert(id, user);
        }
        let bot_view: BotView = serde_json::from_value(json!({
            "id": bot,
            "owner": owner,
            "access": {"kind": "named", "users": [member]},
            "name": "Shared",
            "computer": Id::new(),
            "chat": chat,
            "response_mode": "all",
        }))
        .unwrap();
        state.bots.insert(bot, bot_view);
        let chat_view: ChatView = serde_json::from_value(json!({
            "id": chat,
            "owner": owner,
            "bot": bot,
        }))
        .unwrap();
        state.chats.insert(chat, chat_view);
        let mut group_view: GroupView = serde_json::from_value(json!({
            "id": group,
            "owner": member,
            "name": "Private",
            "members": [
                {"member": {"kind": "user", "id": member}, "role": "manage"},
                {"member": {"kind": "user", "id": admin}, "role": "post"},
                {"member": {"kind": "user", "id": owner}, "role": "read"},
            ],
        }))
        .unwrap();
        group_view.board_id = Some(board);
        state.groups.insert(group, group_view);
        let public_group_view: GroupView = serde_json::from_value(json!({
            "id": public_group,
            "owner": admin,
            "name": "Public",
            "members": [],
            "everyone": "read",
        }))
        .unwrap();
        state.groups.insert(public_group, public_group_view);
        let group_run_view: RunView = serde_json::from_value(json!({
            "id": group_run,
            "chat": group,
            "bot": bot,
            "acting": member,
            "command": Id::new(),
            "message": Id::new(),
            "seq": Seq::from_i64(2).unwrap(),
            "status": "running",
            "reply": null,
            "usage": null,
            "usage_seq": Seq::ZERO,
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
        state.runs.insert(group_run, group_run_view);
        let approval_view: ApprovalView = serde_json::from_value(json!({
            "approval": approval,
            "run": group_run,
            "bot": bot,
            "computer": Id::new(),
            "chat": group,
            "acting": member,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "shell",
            "arguments": {"command": "printf private"},
            "summary": "private",
            "reason": "rule",
            "ambiguous": false,
            "cautions": [],
            "decided": null,
            "expired": false,
            "seq": Seq::from_i64(3).unwrap(),
        }))
        .unwrap();
        let mut cold = ColdSnapshot::default();
        cold.approvals.insert(approval, approval_view);
        let question_view: QuestionView = serde_json::from_value(json!({
            "question": question,
            "message": Id::new(),
            "run": group_run,
            "chat": group,
            "bot": bot,
            "acting": member,
            "step": 1,
            "index": 0,
            "call": "call-2",
            "input": {"text": "Continue?"},
            "decision": null,
            "answer": null,
            "expired": false,
            "closed": false,
            "expires_at": null,
            "seq": Seq::from_i64(4).unwrap(),
        }))
        .unwrap();
        state.questions.insert(question, question_view);
        let page_record: PageRecord = serde_json::from_value(json!({
            "view": {
                "id": page,
                "chat": chat,
                "owner": owner,
                "bot": bot,
                "title": "Shared Page",
                "access": {"kind": "people", "users": [member]},
                "read_only": false,
                "current_version": 1,
                "media_type": "text/html",
                "size": 1,
                "sha256": "a".repeat(64),
                "created": neha::time::Timestamp::UNIX_EPOCH,
                "updated": neha::time::Timestamp::UNIX_EPOCH,
                "seq": Seq::from_i64(5).unwrap(),
            },
            "versions": {},
        }))
        .unwrap();
        cold.pages.insert(page, page_record);
        cold.page_acls.insert(
            page,
            PageAcl {
                owner,
                access: neha::record::PageAccess::People {
                    users: vec![member],
                },
                source_chat: chat,
                bot,
                read_only: false,
            },
        );
        let task_view: TaskView = serde_json::from_value(json!({
            "task": task,
            "group": group,
            "root_message": Id::new(),
            "thread": Id::new(),
            "owner": member,
            "assignee": null,
            "tags": [],
            "needs": [],
            "state": "ready",
            "active_run": null,
            "claimed_by": null,
            "created": neha::time::Timestamp::UNIX_EPOCH,
            "changed_seq": Seq::from_i64(6).unwrap(),
        }))
        .unwrap();
        cold.tasks.insert(task, task_view);
        let board_view: BoardView = serde_json::from_value(json!({
            "board": board,
            "owner": admin,
            "name": "Board",
            "claimants": [],
            "tags": [],
            "created": neha::time::Timestamp::UNIX_EPOCH,
        }))
        .unwrap();
        state.boards.insert(board, board_view);
        Fixture {
            state: ReplayState::from_snapshot(state, cold),
            owner,
            admin,
            member,
            stranger,
            bot,
            chat,
            group,
            public_group,
            group_run,
            approval,
            question,
            task,
            page,
            board,
        }
    }

    fn set_page_access(state: &mut ReplayState, page: Id, access: PageAccess) {
        let cold = state.cold_mut();
        let acl = {
            let Lookup::Loaded(record) = cold.page_mut(&page) else {
                panic!("the fixture Page");
            };
            record.view.access = access.clone();
            PageAcl {
                owner: record.view.owner,
                access,
                source_chat: record.view.chat,
                bot: record.view.bot,
                read_only: record.view.read_only,
            }
        };
        cold.insert_page_acl(page, acl);
    }

    fn fixture_routing(fixture: &Fixture) -> Routing {
        let state = fixture.state.hot();
        let cold = fixture.state.cold_snapshot();
        let mut routing = Routing::default();
        for (run, view) in &state.runs {
            routing.runs.insert(
                *run,
                RunRouting {
                    chat: view.chat,
                    acting: view.acting,
                    computer: view.computer,
                    message: view.message,
                    subagent_title: view.subagent_title.clone(),
                    thread_id: view.thread_id.or_else(|| state.run_thread_id(view)),
                },
            );
        }
        for approval in cold.approvals.values() {
            routing.approvals.insert(
                approval.approval,
                ApprovalRouting {
                    chat: approval.chat,
                    run: approval.run,
                    acting: approval.acting,
                    computer: approval.computer,
                    transfer_from: (approval.tool == "transfer_file")
                        .then_some(approval.transfer_from)
                        .flatten(),
                    management: approval.reason == neha::record::ApprovalReason::SpaceManagement,
                    bot: approval.bot,
                },
            );
        }
        for (task, view) in &cold.tasks {
            routing
                .tasks
                .insert(*task, TaskRouting { group: view.group });
        }
        for (page, record) in &cold.pages {
            routing.pages.insert(
                *page,
                PageRouting {
                    owner: record.view.owner,
                    access: record.view.access.clone(),
                    chat: record.view.chat,
                    read_only: record.view.read_only,
                },
            );
        }
        for message in cold.messages.iter_loaded() {
            if let Some(thread_id) = message.thread_id {
                routing.message_threads.insert(message.id, thread_id);
            }
        }
        routing
    }

    /// The routing a commit of this State's events would capture before eviction.
    fn commit_routing(state: &ReplayState) -> CommitRoutingMeta {
        use crate::commit::{ApprovalRoutingMeta, QuestionRoutingMeta, RunRoutingMeta};

        let hot = state.hot();
        let cold = state.cold_snapshot();
        let mut meta = CommitRoutingMeta::default();
        for (run, view) in &hot.runs {
            meta.runs.insert(
                *run,
                RunRoutingMeta {
                    chat: view.chat,
                    acting: view.acting,
                    computer: view.computer,
                    thread_id: view.thread_id.or_else(|| hot.run_thread_id(view)),
                    subagent_title: view.subagent_title.clone(),
                },
            );
        }
        for approval in cold.approvals.values() {
            meta.approvals.insert(
                approval.approval,
                ApprovalRoutingMeta {
                    chat: approval.chat,
                    run: approval.run,
                    acting: approval.acting,
                    computer: approval.computer,
                    transfer_from: (approval.tool == "transfer_file")
                        .then_some(approval.transfer_from)
                        .flatten(),
                    management: approval.reason == neha::record::ApprovalReason::SpaceManagement,
                    bot: approval.bot,
                },
            );
        }
        for (question, view) in &hot.questions {
            meta.questions.insert(
                *question,
                QuestionRoutingMeta {
                    chat: view.chat,
                    acting: view.acting,
                },
            );
        }
        for (task, view) in &cold.tasks {
            meta.tasks.insert(
                *task,
                neha_record::commit::TaskRoutingMeta { group: view.group },
            );
        }
        for (page, acl) in &cold.page_acls {
            meta.pages.insert(
                *page,
                neha_record::commit::PageRoutingMeta {
                    owner: acl.owner,
                    access: acl.access.clone(),
                    source_chat: acl.source_chat,
                    read_only: acl.read_only,
                },
            );
        }
        for message in cold.messages.iter_loaded() {
            if let Some(thread_id) = message.thread_id {
                meta.message_threads.insert(message.id, thread_id);
            }
        }
        meta
    }

    /// The event a real live connection finally receives, through queue
    /// admission and the viewer projection.
    fn live_delivery(
        state: &SharedState,
        event: &Event,
        account: Id,
        routing: Option<&Arc<CommitRoutingMeta>>,
    ) -> Option<Event> {
        let router = FanoutRouter::default();
        let connection = ConnectionId::new();
        router.register(connection, account, Id::new());
        let mut queue = router
            .subscribe(connection)
            .expect("a registered connection subscribes");
        let (internal, _) = tokio::sync::broadcast::channel(8);
        publish_with_routing(
            &internal,
            state,
            &router,
            std::slice::from_ref(event),
            routing,
        );
        match queue.receiver.try_recv() {
            Ok(LiveEvent { event, routing, .. }) => {
                let view = {
                    let state = state.read().expect("the test never poisons State");
                    Visibility::for_events(
                        &AudienceContext::Live {
                            state: &state,
                            routing: routing.as_deref(),
                        },
                        account,
                        std::slice::from_ref(&event.event),
                    )
                };
                shown(account, &event.event, &view)
            }
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                panic!("the live queue unexpectedly closed")
            }
        }
    }

    /// The event the real catch-up page path finally sends one account.
    async fn catch_up_delivery(
        state: &SharedState,
        fixture: &Fixture,
        event: Event,
        account: Id,
    ) -> Option<Event> {
        let (reader, _) = routed_reader(vec![event], fixture_routing(fixture), false);
        let (_, events) = captured_events(state, &reader, account).await;
        events.into_iter().next()
    }

    struct FakeBackend {
        pages: std::sync::Mutex<std::collections::VecDeque<EventPage>>,
        routing: Routing,
        fail_routing: bool,
        routing_calls: AtomicUsize,
        after_routing: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl neha_record_sql::store::ReadBackend for FakeBackend {
        fn total_file_bytes(&self) -> futures_util::future::BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async { Ok(0) })
        }

        fn events_from(
            &self,
            cursor: Seq,
            _limit: usize,
        ) -> futures_util::future::BoxFuture<'_, Result<EventPage, StoreError>> {
            Box::pin(async move {
                Ok(self.pages.lock().unwrap().pop_front().unwrap_or(EventPage {
                    events: Vec::new(),
                    next: cursor,
                }))
            })
        }

        fn routing_for<'a>(
            &'a self,
            _ids: &'a RoutingIds,
        ) -> futures_util::future::BoxFuture<'a, Result<Routing, StoreError>> {
            Box::pin(async move {
                self.routing_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.fail_routing {
                    Err(StoreError::Corrupt("routing read failed".to_owned()))
                } else {
                    Ok(self.routing.clone())
                }
                .inspect(|_| {
                    if let Some(after) = self.after_routing.lock().unwrap().take() {
                        after();
                    }
                })
            })
        }
    }

    fn routed_reader(
        events: Vec<Event>,
        routing: Routing,
        fail_routing: bool,
    ) -> (StoreReader, Arc<FakeBackend>) {
        routed_reader_after(events, routing, fail_routing, None)
    }

    fn routed_reader_after(
        events: Vec<Event>,
        routing: Routing,
        fail_routing: bool,
        after_routing: Option<Box<dyn FnOnce() + Send>>,
    ) -> (StoreReader, Arc<FakeBackend>) {
        let next = events.last().map(|event| event.seq).unwrap_or(Seq::ZERO);
        let backend = Arc::new(FakeBackend {
            pages: std::sync::Mutex::new(std::collections::VecDeque::from([EventPage {
                events,
                next,
            }])),
            routing,
            fail_routing,
            routing_calls: AtomicUsize::new(0),
            after_routing: std::sync::Mutex::new(after_routing),
        });
        (StoreReader::from_backend(backend.clone()), backend)
    }

    async fn captured_events(
        state: &SharedState,
        reader: &StoreReader,
        account: Id,
    ) -> (Seq, Vec<Event>) {
        let (out, mut frames) = mpsc::channel(64);
        let cursor = catch_up_with_state(reader, &out, Seq::ZERO, Some(256), account, state)
            .await
            .unwrap();
        drop(out);
        let mut events = Vec::new();
        while let Ok(ServerFrame::Snapshot { events: page, .. }) = frames.try_recv() {
            events.extend(page);
        }
        (cursor, events)
    }

    #[tokio::test]
    async fn catch_up_page_visibility_matches_the_full_oracle_for_every_kind() {
        use neha_record::state::{ColdAccess as _, MessageView};

        assert_eq!(every_event_kind(), EventKind::ALL);

        let mut fixture = fixture();
        let (run_message, run_chat) = {
            let run = fixture.state.runs.get_mut(&fixture.group_run).unwrap();
            run.subagent_title = Some("Research".to_owned());
            (run.message, run.chat)
        };
        let thread = Id::new();
        fixture.state.cold_mut().push_message(MessageView {
            task_status: None,
            id: run_message,
            chat: run_chat,
            author: Author::User(fixture.member),
            acting: None,
            text: "start".to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(1).unwrap(),
            run: Some(fixture.group_run),
            runs: vec![fixture.group_run],
            mentions: Vec::new(),
            all_bots: false,
            thread_id: Some(thread),
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,

            automation: None,
            app_context: Vec::new(),
            source_channel: None,
        });
        let routing = fixture_routing(&fixture);
        let state = neha_record::state::SharedState::from_state(fixture.state.hot().clone());
        let accounts = [
            fixture.owner,
            fixture.admin,
            fixture.member,
            fixture.stranger,
        ];
        let private_data = json!({
            "bot": fixture.bot,
            "chat": fixture.chat,
            "group": fixture.group,
            "run": fixture.group_run,
            "approval": fixture.approval,
            "question": fixture.question,
            "page": fixture.page,
            "task": fixture.task,
            "board": fixture.board,
            "owner": fixture.owner,
            "token_hash": "a".repeat(64),
            "user": fixture.member,
            "acting": fixture.member,
            "from": fixture.stranger,
            "to": fixture.admin,
            "users": [fixture.member, fixture.stranger],
            "groups": [fixture.group],
            "source_chat": fixture.group,
            "member": {"kind": "user", "id": fixture.stranger},
            "principal": {"kind": "user", "id": fixture.stranger},
            "previous": PageAccess::Space,
            "access": PageAccess::OwnerOnly,
            "was_public": false,
            "members": [fixture.owner, fixture.admin, fixture.member],
            "library": "space",
            "scope": "space",
            "picture": {"shape": "heart", "colour": "cyan", "value": 1},
        });
        let mut public_data = private_data.clone();
        public_data["groups"] = json!([fixture.group, fixture.public_group]);
        for data in [private_data, public_data] {
            for (author, acting) in [
                (Author::User(fixture.owner), Some(fixture.member)),
                (Author::Bot(fixture.bot), Some(fixture.stranger)),
                (Author::User(fixture.stranger), None),
            ] {
                let mut events = Vec::new();
                for kind in every_event_kind() {
                    let mut data = data.clone();
                    if matches!(
                        *kind,
                        EventKind::RunFinished
                            | EventKind::RunReply
                            | EventKind::ApprovalRequested
                            | EventKind::ApprovalDecided
                            | EventKind::ApprovalExpired
                            | EventKind::QuestionDecided
                            | EventKind::QuestionExpired
                    ) {
                        data.as_object_mut()
                            .expect("event data is an object")
                            .remove("chat");
                    }
                    let mut event = event(*kind, author, data);
                    event.seq = Seq::from_i64(events.len() as i64 + 1).unwrap();
                    event.acting = acting;
                    events.push(event);
                }
                let last = events.last().unwrap().seq;
                for account in accounts {
                    let full = full_visibility(&fixture.state, account);
                    let expected = events
                        .iter()
                        .filter_map(|event| shown(account, event, &full))
                        .collect::<Vec<_>>();
                    let (reader, backend) = routed_reader(events.clone(), routing.clone(), false);
                    let (cursor, actual) = captured_events(&state, &reader, account).await;
                    assert_eq!(cursor, last);
                    assert_eq!(
                        backend
                            .routing_calls
                            .load(std::sync::atomic::Ordering::SeqCst),
                        1,
                        "one page shares one routing read"
                    );
                    assert_eq!(
                        actual, expected,
                        "catch-up differs for account {account}, author {author:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn live_queue_and_catch_up_page_agree_for_every_audience_kind() {
        let fixture = fixture();
        let state = SharedState::from_state(fixture.state.hot().clone());
        let meta = Arc::new(commit_routing(&fixture.state));
        let data = json!({
            "bot": fixture.bot,
            "chat": fixture.chat,
            "group": fixture.group,
            "run": fixture.group_run,
            "approval": fixture.approval,
            "question": fixture.question,
            "request": Id::new(),
            "page": fixture.page,
            "task": fixture.task,
            "board": fixture.board,
            "owner": fixture.owner,
            "user": fixture.member,
            "acting": fixture.member,
            "from": fixture.stranger,
            "to": fixture.admin,
            "users": [fixture.member, fixture.stranger],
            "groups": [fixture.group],
            "source_chat": fixture.group,
            "member": {"kind": "user", "id": fixture.stranger},
            "principal": {"kind": "user", "id": fixture.stranger},
            "previous": PageAccess::Space,
            "access": PageAccess::OwnerOnly,
            "was_public": false,
            "members": [fixture.owner, fixture.admin, fixture.member],
            "library": "space",
            "scope": "space",
            "picture": {"shape": "heart", "colour": "cyan", "value": 1},
        });
        let without_chat = |kind: EventKind| {
            matches!(
                kind,
                EventKind::RunFinished
                    | EventKind::RunReply
                    | EventKind::ApprovalRequested
                    | EventKind::ApprovalDecided
                    | EventKind::ApprovalExpired
                    | EventKind::QuestionDecided
                    | EventKind::QuestionExpired
            )
        };
        // A non-acting Group reader: this is where queue admission and the
        // aggregate rewrite must agree with the catch-up page.
        for kind in EventKind::ALL {
            let mut data = data.clone();
            if without_chat(*kind) {
                data.as_object_mut()
                    .expect("event data is an object")
                    .remove("chat");
            }
            let mut event = event(*kind, Author::Bot(fixture.bot), data);
            event.seq = Seq::from_i64(1).unwrap();
            event.acting = Some(fixture.member);
            let live = live_delivery(&state, &event, fixture.admin, Some(&meta));
            let catch_up = catch_up_delivery(&state, &fixture, event.clone(), fixture.admin).await;
            assert_eq!(live, catch_up, "live and catch-up differ for {kind:?}");
        }
        // The Acting User on the kinds that can be rewritten to an aggregate state
        // change: the rewrite must agree on both paths.
        for kind in [
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunFinished,
            EventKind::RunWaiting,
            EventKind::RunResumed,
        ] {
            let mut event = event(kind, Author::Bot(fixture.bot), data.clone());
            event.seq = Seq::from_i64(1).unwrap();
            event.acting = Some(fixture.member);
            let live = live_delivery(&state, &event, fixture.member, Some(&meta));
            let catch_up = catch_up_delivery(&state, &fixture, event.clone(), fixture.member).await;
            assert_eq!(
                live, catch_up,
                "live and catch-up differ for acting {kind:?}"
            );
        }
    }

    #[test]
    fn recovery_observes_the_cursor_window() {
        let last = Seq::from_i64(5000).unwrap();

        assert_eq!(
            recovery(Seq::from_i64(5001).unwrap(), last),
            Recovery::Tail(last)
        );
        assert_eq!(recovery(last, last), Recovery::History);
        assert_eq!(
            recovery(Seq::from_i64(3000).unwrap(), last),
            Recovery::History
        );
        assert_eq!(
            recovery(Seq::from_i64(2999).unwrap(), last),
            Recovery::Expired
        );
    }

    #[tokio::test]
    async fn a_poisoned_state_closes_catch_up_routing() {
        let state = SharedState::new(State::default(), Arc::new(FatalHandlers::default()));
        let poisoner = state.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the Hot state");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");

        let (reader, _) = routed_reader(Vec::new(), Routing::default(), false);
        assert!(matches!(
            VisibilitySource::Hot(&state)
                .authorize(&reader, Id::new(), &[])
                .await,
            Err(StreamError::Closed)
        ));
    }

    #[tokio::test]
    async fn catch_up_skips_deleted_resources_without_losing_the_cursor() {
        let mut fixture = fixture();
        fixture.state.runs.clear();
        fixture.state.cold_mut().remove_approval(&fixture.approval);
        let events = [
            (
                EventKind::RunFinished,
                Author::Bot(fixture.bot),
                json!({"run": fixture.group_run, "status": "succeeded"}),
                Some(fixture.stranger),
            ),
            (
                EventKind::ApprovalExpired,
                Author::Bot(fixture.bot),
                json!({"approval": fixture.approval, "run": fixture.group_run}),
                Some(fixture.stranger),
            ),
            (
                EventKind::TaskUpdated,
                Author::User(fixture.owner),
                json!({"task": fixture.task, "tags": []}),
                None,
            ),
            (
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": fixture.page, "version": 2}),
                Some(fixture.stranger),
            ),
            (
                EventKind::PageDeleted,
                Author::User(fixture.owner),
                json!({"page": fixture.page, "access": {"kind": "owner_only"}}),
                None,
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data, acting))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event.acting = acting;
            event
        })
        .collect::<Vec<_>>();
        let last = events.last().unwrap().seq;
        let (reader, backend) = routed_reader(events, Routing::default(), false);
        let state = SharedState::from_state(fixture.state.hot().clone());
        let (cursor, actual) = captured_events(&state, &reader, fixture.member).await;
        assert_eq!(cursor, last);
        assert!(
            actual.is_empty(),
            "deleted resources must not leak old content"
        );
        assert_eq!(
            backend
                .routing_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn catch_up_never_revives_a_page_from_a_stale_sql_route() {
        let mut fixture = fixture();
        set_page_access(
            &mut fixture.state,
            fixture.page,
            neha::record::PageAccess::People {
                users: vec![fixture.admin],
            },
        );
        let run = fixture.group_run;
        let approval = fixture.approval;
        let task = fixture.task;
        let page = fixture.page;
        let events = [
            (
                EventKind::RunFinished,
                Author::Bot(fixture.bot),
                json!({"run": run, "status": "succeeded"}),
                Some(fixture.stranger),
            ),
            (
                EventKind::ApprovalExpired,
                Author::Bot(fixture.bot),
                json!({"approval": approval, "run": run}),
                Some(fixture.stranger),
            ),
            (
                EventKind::TaskUpdated,
                Author::User(fixture.owner),
                json!({"task": task, "tags": []}),
                None,
            ),
            (
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": page, "version": 2}),
                Some(fixture.stranger),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data, acting))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event.acting = acting;
            event
        })
        .collect::<Vec<_>>();
        let last = events.last().unwrap().seq;
        let expected = events
            .iter()
            .filter(|event| event.kind != EventKind::PageSaved)
            .filter_map(|event| full_projection(&fixture.state, fixture.admin, event.clone()))
            .collect::<Vec<_>>();
        assert_eq!(expected.len(), events.len() - 1, "{expected:?}");

        let mut hot = fixture.state.clone();
        hot.runs.clear();
        hot.cold_mut().remove_approval(&fixture.approval);
        let state = SharedState::from_state(hot.hot().clone());
        let mut routing = fixture_routing(&fixture);
        // SQL `pages` is the authoritative live Page table: a deleted
        // Page has no row in `routing.pages`.
        routing.pages.remove(&page);
        let (reader, backend) = routed_reader(events, routing, false);
        let (cursor, actual) = captured_events(&state, &reader, fixture.admin).await;
        assert_eq!(cursor, last);
        assert_eq!(actual, expected);
        assert_eq!(
            backend
                .routing_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn catch_up_discards_routes_deleted_between_sql_and_hot() {
        let fixture = fixture();
        let run = fixture.group_run;
        let approval = fixture.approval;
        let task = fixture.task;
        let page = fixture.page;
        let events = [
            (
                EventKind::RunFinished,
                Author::Bot(fixture.bot),
                json!({"run": run, "status": "succeeded"}),
                Some(fixture.stranger),
            ),
            (
                EventKind::ApprovalExpired,
                Author::Bot(fixture.bot),
                json!({"approval": approval, "run": run}),
                Some(fixture.stranger),
            ),
            (
                EventKind::TaskUpdated,
                Author::User(fixture.owner),
                json!({"task": task, "tags": []}),
                None,
            ),
            (
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": page, "version": 2}),
                Some(fixture.stranger),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data, acting))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event.acting = acting;
            event
        })
        .collect::<Vec<_>>();
        let last = events.last().unwrap().seq;
        let mut routing = fixture_routing(&fixture);
        // Approval routes come from the SQL routing snapshot; there is no Hot
        // approval directory left to fence. A route deleted before this read is
        // already absent, so the stale ApprovalExpired event has no audience.
        routing.approvals.remove(&approval);
        routing.tasks.remove(&task);
        routing.pages.remove(&page);
        let state = SharedState::from_state(fixture.state.hot().clone());
        let hook_state = state.clone();
        let after_routing = Box::new(move || {
            let mut state = hook_state.write().unwrap();
            state.runs.remove(&run);
        });
        let (reader, backend) = routed_reader_after(events, routing, false, Some(after_routing));
        let (cursor, actual) = captured_events(&state, &reader, fixture.member).await;
        assert_eq!(cursor, last);
        assert!(
            actual.is_empty(),
            "stale routes must not recreate resources deleted after the SQL read"
        );
        assert_eq!(
            backend
                .routing_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn catch_up_keeps_terminal_deletions_but_filters_their_old_content() {
        let mut fixture = fixture();
        let bot = fixture.bot;
        let group = fixture.group;
        let page = fixture.page;
        let admin = fixture.admin;
        fixture.state.bots.get_mut(&bot).unwrap().access =
            serde_json::from_value(json!({"kind": "named", "users": [admin]})).unwrap();
        set_page_access(
            &mut fixture.state,
            page,
            neha::record::PageAccess::People { users: vec![admin] },
        );
        let events = [
            (
                EventKind::BotUpdated,
                Author::User(fixture.owner),
                json!({
                    "bot": bot,
                    "picture": {"shape": "heart", "colour": "cyan", "value": 1},
                }),
            ),
            (
                EventKind::BotDeleted,
                Author::User(fixture.owner),
                json!({"bot": bot, "groups": [group]}),
            ),
            (
                EventKind::InvitationChanged,
                Author::User(fixture.owner),
                json!({}),
            ),
            (
                EventKind::UserRemoved,
                Author::User(fixture.owner),
                json!({"user": admin, "owner": fixture.owner}),
            ),
            (
                EventKind::PageSaved,
                Author::Bot(bot),
                json!({"page": page, "version": 2}),
            ),
            (
                EventKind::PageDeleted,
                Author::User(fixture.owner),
                json!({
                    "page": page,
                    "access": neha::record::PageAccess::People { users: vec![admin] },
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event.acting = (kind == EventKind::PageSaved).then_some(fixture.owner);
            event
        })
        .collect::<Vec<_>>();
        let last = events.last().unwrap().seq;
        let mut routing = fixture_routing(&fixture);
        routing.pages.remove(&page);
        fixture.state.bots.remove(&bot);
        fixture.state.users.remove(&admin);
        fixture
            .state
            .groups
            .get_mut(&group)
            .unwrap()
            .members
            .retain(|member| member.member != neha::record::GroupMemberRef::User { id: admin });
        let state = SharedState::from_state(fixture.state.hot().clone());
        let (reader, _) = routed_reader(events, routing, false);
        let (cursor, actual) = captured_events(&state, &reader, admin).await;
        assert_eq!(cursor, last);
        assert_eq!(
            actual.iter().map(|event| event.kind).collect::<Vec<_>>(),
            vec![
                EventKind::BotDeleted,
                EventKind::UserRemoved,
                EventKind::PageDeleted,
            ]
        );
    }

    #[tokio::test]
    async fn catch_up_fails_closed_when_the_routing_read_fails() {
        let fixture = fixture();
        let mut event = event(
            EventKind::RunFinished,
            Author::Bot(fixture.bot),
            json!({"run": fixture.group_run, "status": "succeeded"}),
        );
        event.seq = Seq::from_i64(1).unwrap();
        event.acting = Some(fixture.stranger);
        let (reader, backend) = routed_reader(vec![event], Routing::default(), true);
        let state = SharedState::from_state(fixture.state.hot().clone());
        let (out, mut frames) = mpsc::channel(8);
        let result =
            catch_up_with_state(&reader, &out, Seq::ZERO, Some(256), fixture.admin, &state).await;
        assert!(matches!(result, Err(StreamError::Store)));
        assert!(frames.try_recv().is_err(), "the failed page sends nothing");
        assert_eq!(
            backend
                .routing_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn catch_up_rejudges_group_and_page_acl_changes_from_hot_state() {
        let fixture = fixture();
        let group_events = [
            (
                EventKind::GroupMemberRemoved,
                Author::User(fixture.owner),
                json!({
                    "group": fixture.group,
                    "member": {"kind": "user", "id": fixture.admin},
                }),
            ),
            (
                EventKind::MessageAdded,
                Author::User(fixture.owner),
                json!({"chat": fixture.group, "message": Id::new(), "text": "hello"}),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event
        })
        .collect::<Vec<_>>();
        for removed in [false, true] {
            let mut state = fixture.state.clone();
            if removed {
                state
                    .groups
                    .get_mut(&fixture.group)
                    .unwrap()
                    .members
                    .retain(|member| {
                        member.member != neha::record::GroupMemberRef::User { id: fixture.admin }
                    });
            }
            let state = SharedState::from_state(state.hot().clone());
            let (reader, _) = routed_reader(group_events.clone(), Routing::default(), false);
            let (_, actual) = captured_events(&state, &reader, fixture.admin).await;
            let kinds = actual.iter().map(|event| event.kind).collect::<Vec<_>>();
            if removed {
                assert_eq!(kinds, vec![EventKind::GroupMemberRemoved]);
            } else {
                assert_eq!(
                    kinds,
                    vec![EventKind::GroupMemberRemoved, EventKind::MessageAdded]
                );
            }
        }

        let page_events = [
            (
                EventKind::PageAccessChanged,
                Author::User(fixture.owner),
                json!({
                    "page": fixture.page,
                    "previous": {"kind": "people", "users": [fixture.member]},
                    "access": {"kind": "owner_only"},
                }),
            ),
            (
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": fixture.page, "version": 2}),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, author, data))| {
            let mut event = event(kind, author, data);
            event.seq = Seq::from_i64(index as i64 + 1).unwrap();
            event.acting = (kind == EventKind::PageSaved).then_some(fixture.owner);
            event
        })
        .collect::<Vec<_>>();
        let base_routing = fixture_routing(&fixture);
        for revoked in [false, true] {
            let state = fixture.state.clone();
            let mut routing = base_routing.clone();
            if revoked {
                routing.pages.get_mut(&fixture.page).unwrap().access =
                    neha::record::PageAccess::OwnerOnly;
            }
            let state = SharedState::from_state(state.hot().clone());
            let (reader, backend) = routed_reader(page_events.clone(), routing, false);
            let (_, actual) = captured_events(&state, &reader, fixture.member).await;
            let kinds = actual.iter().map(|event| event.kind).collect::<Vec<_>>();
            if revoked {
                assert_eq!(kinds, vec![EventKind::PageAccessChanged]);
            } else {
                assert_eq!(
                    kinds,
                    vec![EventKind::PageAccessChanged, EventKind::PageSaved]
                );
            }
            assert_eq!(
                backend
                    .routing_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                1,
                "Page-only catch-up reads authoritative ACLs from SQL pages"
            );
        }
    }

    #[test]
    fn a_queued_page_event_is_rechecked_against_the_hot_acl_at_dequeue() {
        use neha_record::audience::AudienceContext;
        let mut fixture = fixture();
        let saved = event(
            EventKind::PageSaved,
            Author::Bot(fixture.bot),
            json!({"page": fixture.page, "version": 2}),
        );
        let (sender, mut receiver) = mpsc::channel(1);
        sender
            .try_send(LiveEvent {
                event: Arc::new(BroadcastEvent {
                    event: saved.clone(),
                    encoded: std::sync::OnceLock::new(),
                }),
                routing: None,
                contiguous_from: saved.seq,
            })
            .expect("queue the event while the member may read the Page");

        // The body may be gone and the SQL route may still be stale; only the
        // current Page ACL decides whether this queued content can be shown.
        fixture.state.cold_mut().retain_pages(|_, _| false);
        let view = Visibility::for_events(
            &AudienceContext::FullState(&fixture.state),
            fixture.member,
            std::slice::from_ref(&saved),
        );
        assert!(view.readable_pages.contains(&fixture.page));
        let mut acl = fixture
            .state
            .page_acl(fixture.page)
            .expect("the fixture Page ACL")
            .clone();
        acl.access = neha::record::PageAccess::OwnerOnly;
        fixture.state.cold_mut().insert_page_acl(fixture.page, acl);
        let LiveEvent { event: saved, .. } = receiver.try_recv().unwrap();
        let view = Visibility::for_events(
            &AudienceContext::FullState(&fixture.state),
            fixture.member,
            std::slice::from_ref(&saved.event),
        );
        assert!(!view.readable_pages.contains(&fixture.page));
        assert!(project_for_viewer(fixture.member, &saved.event, &view).is_none());
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn recovery_rechecks_session_before_any_snapshot() {
        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
        let account: crate::identity::Account =
            serde_json::from_value(signed_in["account"].clone()).unwrap();
        let session = crate::server::test_support::authenticated(
            &running,
            signed_in["token"].as_str().unwrap(),
        )
        .await
        .session;
        running.server.state.write().unwrap().users.insert(
            account.id,
            UserView {
                id: account.id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );
        let drafts = (0..300)
            .map(|_| {
                neha::record::EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account.id),
                    json!({}),
                )
            })
            .collect();
        let appended = running
            .server
            .store
            .append(AppendRequest::new(Id::new(), "seed", drafts))
            .await
            .unwrap();
        for event in &appended.events {
            running.server.state.write().unwrap().apply(event).unwrap();
        }
        let last = running.server.store.last_seq().await.unwrap();
        let reader = running.server.store.reader();
        let (out, mut frames) = mpsc::channel(8);
        let allows = || {
            let state = running.server.state.read().unwrap();
            Visibility::for_events(&AudienceContext::FullState(&*state), account.id, &[])
        };
        let context = CatchUp {
            reader: &reader,
            out: Out::Frames(&out),
            server: &running.server,
            session: &session,
            limit: Some(256),
            account: account.id,
            visibility: VisibilitySource::Hook(&allows),
            supports_space_limits: true,
        };
        crate::server::test_support::revoke_session(&running, session.id, false).await;

        // The first cursor exercises overflow recovery; the second exercises
        // the gap recovery used by an out-of-order Skipped item.
        for cursor in [Seq::ZERO, Seq::from_i64(last.as_i64() - 2).unwrap()] {
            assert!(matches!(
                recover_at(&context, None, last, cursor).await,
                Err(StreamError::SessionGone)
            ));
            assert!(frames.try_recv().is_err());
        }
        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn overflow_recovery_drains_stale_items_before_one_record_recovery() {
        use neha::record::EventDraft;
        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
        let account: crate::identity::Account =
            serde_json::from_value(signed_in["account"].clone()).unwrap();
        let session = crate::server::test_support::authenticated(
            &running,
            signed_in["token"].as_str().unwrap(),
        )
        .await
        .session;
        running.server.state.write().unwrap().users.insert(
            account.id,
            UserView {
                id: account.id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );

        let connection = crate::fanout::ConnectionId::new();
        running
            .server
            .fanout
            .register(connection, account.id, session.id);
        let queue = running.server.fanout.subscribe(connection).unwrap();
        let (out, mut frames) = mpsc::channel::<OutboundFrame>(1_024);
        let live_pause = pause_live_for_test(account.id);
        let forwarder = spawn_forwarder(
            queue,
            Arc::clone(&running.server),
            out,
            SubscriptionRequest {
                cursor: None,
                tail: true,
                limit: Some(256),
                supports_space_limits: true,
            },
            (account.id, session.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), live_pause.reached())
            .await
            .expect("the forwarder did not reach its live loop");

        let drafts = (0..320)
            .map(|_| {
                EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account.id),
                    json!({}),
                )
            })
            .collect();
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "overflow:seed".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        assert!(recovery_count_for_test(account.id) == 0);

        let recovery_pause = pause_recovery_for_test(account.id);
        live_pause.release();
        tokio::time::timeout(Duration::from_secs(5), recovery_pause.reached())
            .await
            .expect("the overflowing queue did not recover from the record");
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "overflow:during-recovery".to_owned(),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account.id),
                    json!({}),
                )],
            ))
            .await
            .unwrap();
        let appended = running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "overflow:during-recovery".to_owned(),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account.id),
                    json!({}),
                )],
            ))
            .await
            .unwrap();
        recovery_pause.release();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame =
                    decode_outbound(frames.recv().await.expect("the subscription send closed"));
                match frame {
                    ServerFrame::Event { event } => {
                        assert_eq!(event.seq, appended.events[0].seq);
                        break;
                    }
                    ServerFrame::Snapshot { events, .. } => {
                        if let Some(event) = events
                            .iter()
                            .find(|event| event.seq == appended.events[0].seq)
                        {
                            assert_eq!(event.seq, appended.events[0].seq);
                            break;
                        }
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("the subscription did not resume after overflow");
        assert_eq!(
            recovery_count_for_test(account.id),
            1,
            "one buffered arrival must not trigger repeated record recovery"
        );
        forwarder.abort();
        let _ = forwarder.await;
        running.server.fanout.unregister(connection);
        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_failure_ends_the_subscribed_socket() {
        use std::time::Duration;

        use futures_util::{SinkExt as _, StreamExt as _};
        use neha::error::ErrorCode;
        use neha::record::EventDraft;
        use neha::surface::{ClientFrame, PROTOCOL_VERSION};
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
        let token = signed_in["token"].as_str().unwrap().to_owned();
        let authenticated = crate::server::test_support::authenticated(&running, &token).await;
        let account = authenticated.account.id;
        running.server.state.write().unwrap().users.insert(
            account,
            UserView {
                id: account,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );
        let live_pause = pause_live_for_test(account);
        let mut request = format!("ws://{}/api/socket", running.addr)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let hello = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("the socket answers hello")
            .unwrap()
            .unwrap();
        assert!(matches!(hello, Message::Text(_)), "{hello:?}");
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: None,
                    tail: true,
                    limit: Some(256),
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let snapshot = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("the subscription starts")
            .unwrap()
            .unwrap();
        let snapshot: ServerFrame = serde_json::from_str(snapshot.to_text().unwrap()).unwrap();
        assert!(
            matches!(snapshot, ServerFrame::Snapshot { .. }),
            "{snapshot:?}"
        );
        tokio::time::timeout(Duration::from_secs(5), live_pause.reached())
            .await
            .expect("the live loop reaches its pause");

        // Fail the record read the overflow recovery depends on, then force
        // the live queue past its capacity so recovery is the next step.
        fail_next_subscription_read_for_test(account);
        let drafts = (0..300)
            .map(|_| {
                EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account),
                    json!({}),
                )
            })
            .collect();
        let appended = running
            .server
            .store
            .append(AppendRequest::new(Id::new(), "store-failure", drafts))
            .await
            .unwrap();
        for event in &appended.events {
            running.server.state.write().unwrap().apply(event).unwrap();
        }
        crate::server::test_support::broadcast(&running, &appended.events);
        live_pause.release();

        let mut saw_error = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        let frame: ServerFrame = serde_json::from_str(text.as_str()).unwrap();
                        match frame {
                            ServerFrame::Error {
                                id: None,
                                code: ErrorCode::Internal,
                                message,
                            } => {
                                assert_eq!(message, "the record could not be read");
                                saw_error = true;
                            }
                            ServerFrame::Heartbeat { .. } => {
                                panic!("the socket kept heartbeating without a subscription")
                            }
                            other => panic!("unexpected frame before close: {other:?}"),
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        })
        .await
        .expect("the socket closes instead of heartbeating forever");
        assert!(saw_error, "the socket reports why it is closing");
        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn private_events_for_other_user_trigger_zero_recoveries_and_deliver_later_visible_event()
    {
        use neha::record::EventDraft;
        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in_a = crate::server::test_support::sign_in(&running, "Ada").await;
        let signed_in_b = crate::server::test_support::sign_in(&running, "Bob").await;
        let account_a: crate::identity::Account =
            serde_json::from_value(signed_in_a["account"].clone()).unwrap();
        let account_b: crate::identity::Account =
            serde_json::from_value(signed_in_b["account"].clone()).unwrap();
        let session_b = crate::server::test_support::authenticated(
            &running,
            signed_in_b["token"].as_str().unwrap(),
        )
        .await
        .session;
        {
            let mut state = running.server.state.write().unwrap();
            state.users.insert(
                account_a.id,
                UserView {
                    id: account_a.id,
                    display_name: "Ada".to_owned(),
                    role: neha::role::Role::Owner,
                    authenticator: false,
                },
            );
            state.users.insert(
                account_b.id,
                UserView {
                    id: account_b.id,
                    display_name: "Bob".to_owned(),
                    role: neha::role::Role::Member,
                    authenticator: false,
                },
            );
        }

        let conn_b = ConnectionId::new();
        let session_b_id = session_b.id;
        running
            .server
            .fanout
            .register(conn_b, account_b.id, session_b_id);
        let queue_b = running.server.fanout.subscribe(conn_b).unwrap();
        let (out, mut frames) = mpsc::channel::<OutboundFrame>(16);
        let forwarder = spawn_forwarder(
            queue_b,
            Arc::clone(&running.server),
            out,
            SubscriptionRequest {
                cursor: None,
                tail: true,
                limit: Some(256),
                supports_space_limits: true,
            },
            (account_b.id, session_b),
        );
        let initial = decode_outbound(
            tokio::time::timeout(Duration::from_secs(5), frames.recv())
                .await
                .expect("initial snapshot")
                .expect("frame"),
        );
        assert!(matches!(initial, ServerFrame::Snapshot { .. }));

        // Publish 500 admin-only events (visible only to Owner A, not Member B)
        // followed by 1 Space-wide event visible to both.
        let mut drafts: Vec<EventDraft> = (0..500)
            .map(|_| {
                EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(account_a.id),
                    json!({}),
                )
            })
            .collect();
        drafts.push(EventDraft::new(
            EventKind::SpaceUpdated,
            Author::User(account_a.id),
            json!({"welcome_bot": false, "automations_paused": false}),
        ));
        let appended = running
            .server
            .store
            .append(AppendRequest::new(Id::new(), "private-burst", drafts))
            .await
            .unwrap();
        let final_seq = appended.events.last().unwrap().seq;

        let delivered = decode_outbound(
            tokio::time::timeout(Duration::from_secs(5), frames.recv())
                .await
                .expect("user B receives the visible event")
                .expect("frame"),
        );
        assert!(
            matches!(delivered, ServerFrame::Event { ref event } if event.seq == final_seq),
            "expected live Event at {final_seq}, got {delivered:?}"
        );
        assert_eq!(
            recovery_count_for_test(account_b.id),
            0,
            "contiguous private events for another user must trigger zero record recoveries"
        );

        // Immediate revocation evicts the cached 2s liveness entry and exits the forwarder.
        running.server.end_delegated_session(session_b_id).await;
        let end = tokio::time::timeout(Duration::from_secs(5), forwarder)
            .await
            .expect("revoked forwarder exits promptly")
            .unwrap();
        assert_eq!(end, ForwarderEnd::SessionGone);
        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn catchup_work_bounds_concurrent_reads_and_releases_permit_before_send_checked() {
        use neha::record::EventDraft;
        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
        let account: crate::identity::Account =
            serde_json::from_value(signed_in["account"].clone()).unwrap();
        let session = crate::server::test_support::authenticated(
            &running,
            signed_in["token"].as_str().unwrap(),
        )
        .await
        .session;
        running.server.state.write().unwrap().users.insert(
            account.id,
            UserView {
                id: account.id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "seed-catchup-permit",
                vec![EventDraft::new(
                    EventKind::SpaceUpdated,
                    Author::User(account.id),
                    json!({"welcome_bot": false, "automations_paused": false}),
                )],
            ))
            .await
            .unwrap();

        // Hold all CATCHUP_RECOVERY_PERMITS: a new catch-up must wait rather than
        // exceed the concurrency bound.
        let permits = running
            .server
            .catchup_work
            .acquire_many(crate::server::CATCHUP_RECOVERY_PERMITS as u32)
            .await
            .unwrap();
        let pause = pause_recovery_for_test(account.id);
        let (out, mut frames) = mpsc::channel(8);
        let server = Arc::clone(&running.server);
        let task = tokio::spawn(async move {
            let reader = server.store.reader();
            let context = CatchUp {
                reader: &reader,
                out: Out::Frames(&out),
                server: &server,
                session: &session,
                limit: Some(256),
                account: account.id,
                visibility: VisibilitySource::Hot(&server.state),
                supports_space_limits: true,
            };
            let mut revocations = server.revocations.subscribe();
            start_subscription(
                server.store.backend(),
                &context,
                &mut revocations,
                Some(Seq::ZERO),
                false,
            )
            .await
        });
        tokio::task::yield_now().await;
        assert!(
            !task.is_finished(),
            "catch-up must block while all catchup_work permits are held"
        );

        // Release all permits; the catch-up performs its DB reads, drops its permit,
        // and reaches pause_recovery_for_test inside send_checked with ALL permits free.
        drop(permits);
        tokio::time::timeout(Duration::from_secs(5), pause.reached())
            .await
            .expect("catch-up reaches send_checked pause");
        assert_eq!(
            running.server.catchup_work.available_permits(),
            crate::server::CATCHUP_RECOVERY_PERMITS,
            "catchup_work permit must be released before send_checked so slow clients never starve DB reads"
        );

        pause.release();
        let frame = tokio::time::timeout(Duration::from_secs(5), frames.recv())
            .await
            .expect("snapshot arrives")
            .expect("frame");
        assert!(matches!(frame, ServerFrame::Snapshot { .. }));
        task.await.unwrap().unwrap();
        running.shutdown().await;
    }

    #[tokio::test]
    async fn pruned_cursor_emits_cursor_expired() {
        use neha::record::{Author, EventDraft, EventKind};
        use neha::seq::Seq;
        use neha_record_sql::store::AppendRequest;
        use serde_json::json;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
        let account: crate::identity::Account =
            serde_json::from_value(signed_in["account"].clone()).unwrap();
        let session = crate::server::test_support::authenticated(
            &running,
            signed_in["token"].as_str().unwrap(),
        )
        .await
        .session;
        for _ in 0..4 {
            running
                .server
                .store
                .append(AppendRequest::new(
                    Id::new(),
                    format!("seed-pruned:{}", Id::new()),
                    vec![EventDraft::new(
                        EventKind::SpaceUpdated,
                        Author::User(account.id),
                        json!({"welcome_bot": false, "automations_paused": false}),
                    )],
                ))
                .await
                .unwrap();
        }
        let future_now = neha::time::Timestamp::from_microseconds(
            neha::time::Timestamp::now()
                .as_microseconds()
                .saturating_add(10 * 86_400_000_000),
        )
        .unwrap();
        let report = running
            .server
            .store
            .prune_events(7, 2, future_now)
            .await
            .unwrap();
        assert!(
            report.floor_seq >= Seq::from_i64(2).unwrap(),
            "expected floor_seq >= 2, got {:?}",
            report.floor_seq
        );
        assert!(report.deleted_events >= 2);
        let expired_cursor = Seq::from_i64(report.floor_seq.as_i64() - 1).unwrap();

        // A pruned cursor receives ErrorCode::CursorExpired and ends cleanly.
        let (out, mut frames) = mpsc::channel(8);
        let reader = running.server.store.reader();
        let context = CatchUp {
            reader: &reader,
            out: Out::Frames(&out),
            server: &running.server,
            session: &session,
            limit: Some(256),
            account: account.id,
            visibility: VisibilitySource::Hot(&running.server.state),
            supports_space_limits: true,
        };
        let mut revocations = running.server.revocations.subscribe();
        let outcome = start_subscription(
            running.server.store.backend(),
            &context,
            &mut revocations,
            Some(expired_cursor),
            false,
        )
        .await
        .unwrap();
        assert!(outcome.is_none());
        let frame = frames.recv().await.expect("cursor_expired frame");
        assert!(
            matches!(
                frame,
                ServerFrame::Error {
                    code: ErrorCode::CursorExpired,
                    ..
                }
            ),
            "expected CursorExpired frame, got {frame:?}"
        );

        // Exact `cursor == floor_seq` succeeds and catches up the retained tail.
        let (out, mut frames) = mpsc::channel(8);
        let context = CatchUp {
            reader: &reader,
            out: Out::Frames(&out),
            server: &running.server,
            session: &session,
            limit: Some(256),
            account: account.id,
            visibility: VisibilitySource::Hot(&running.server.state),
            supports_space_limits: true,
        };
        let mut revocations = running.server.revocations.subscribe();
        let outcome = start_subscription(
            running.server.store.backend(),
            &context,
            &mut revocations,
            Some(report.floor_seq),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            Some(running.server.store.last_seq().await.unwrap())
        );
        let frame = frames.recv().await.expect("history batch frame");
        assert!(
            matches!(
                frame,
                ServerFrame::Event { .. } | ServerFrame::Snapshot { .. }
            ),
            "{frame:?}"
        );

        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn live_dequeue_rechecks_sql_page_acl_after_revocation_or_deletion() {
        use neha::record::{Author, EventDraft, EventKind, PageAccess};
        use neha_record_sql::store::AppendRequest;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let owner = Id::new();
        let member = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let page = Id::new();
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "live-page-recheck:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Member", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({
                            "page": page,
                            "owner": owner,
                            "bot": bot,
                            "source_chat": chat,
                            "title": "Shared Report",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::PageAccessChanged,
                        Author::User(owner),
                        json!({
                            "page": page,
                            "previous": PageAccess::OwnerOnly,
                            "access": PageAccess::People { users: vec![member] },
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();

        let saved_committed = running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "live-page-recheck:save".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::PageSaved,
                        Author::Bot(bot),
                        json!({
                            "page": page,
                            "version": 1,
                            "sha256": "a".repeat(64),
                            "size": 10,
                            "media_type": "text/html",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        let saved_event = saved_committed.events[0].clone();
        let stale_routing = Arc::new(neha_record::commit::CommitRoutingMeta {
            pages: std::collections::HashMap::from([(
                page,
                neha_record::commit::PageRoutingMeta {
                    owner,
                    access: PageAccess::People {
                        users: vec![member],
                    },
                    source_chat: chat,
                    read_only: false,
                },
            )]),
            ..Default::default()
        });

        // Before revocation, member can read the queued live PageSaved event.
        let before_revoke =
            refresh_live_page_routing(&running.server, &saved_event, Some(stale_routing.as_ref()))
                .await
                .unwrap();
        {
            let state = running.server.state.read().unwrap();
            let view = Visibility::for_events(
                &neha_record::audience::AudienceContext::Live {
                    state: &state,
                    routing: before_revoke.as_ref(),
                },
                member,
                std::slice::from_ref(&saved_event),
            );
            assert!(
                shown(member, &saved_event, &view).is_some(),
                "member sees PageSaved while People ACL includes them"
            );
        }

        // Revoke access in SQL BEFORE the queued live event is dequeued.
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "live-page-recheck:revoke".to_owned(),
                vec![EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(owner),
                    json!({
                        "page": page,
                        "previous": PageAccess::People { users: vec![member] },
                        "access": PageAccess::OwnerOnly,
                    }),
                )],
            ))
            .await
            .unwrap();
        assert!(
            matches!(
                running.server.fanout.page_routing().get(page).1,
                Some(Some(route)) if route.access == PageAccess::OwnerOnly
            ),
            "the publisher must store the revoked Page ACL before any subscriber dequeues"
        );

        let after_revoke =
            refresh_live_page_routing(&running.server, &saved_event, Some(stale_routing.as_ref()))
                .await
                .unwrap();
        {
            let state = running.server.state.read().unwrap();
            let view = Visibility::for_events(
                &neha_record::audience::AudienceContext::Live {
                    state: &state,
                    routing: after_revoke.as_ref(),
                },
                member,
                std::slice::from_ref(&saved_event),
            );
            assert!(
                shown(member, &saved_event, &view).is_none(),
                "revoked PageSaved must be dropped at live dequeue by the published Page ACL"
            );
        }

        // Deleting the Page also drops the queued live PageSaved event.
        running
            .server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "live-page-recheck:delete".to_owned(),
                vec![EventDraft::new(
                    EventKind::PageDeleted,
                    Author::User(owner),
                    json!({
                        "page": page,
                        "access": PageAccess::OwnerOnly,
                    }),
                )],
            ))
            .await
            .unwrap();

        let after_delete =
            refresh_live_page_routing(&running.server, &saved_event, Some(stale_routing.as_ref()))
                .await
                .unwrap();
        assert!(
            !after_delete.as_ref().unwrap().pages.contains_key(&page),
            "deleted Page must be removed from live dequeue routing"
        );
        {
            let state = running.server.state.read().unwrap();
            let view = Visibility::for_events(
                &neha_record::audience::AudienceContext::Live {
                    state: &state,
                    routing: after_delete.as_ref(),
                },
                owner,
                std::slice::from_ref(&saved_event),
            );
            assert!(
                shown(owner, &saved_event, &view).is_none(),
                "deleted PageSaved must be dropped even for owner once removed from pages"
            );
        }
        running.shutdown().await;
    }

    #[test]
    fn unmodified_frames_share_one_serialization_while_custom_frames_stay_independent() {
        let fixture = fixture();
        let update = event(
            EventKind::BotUpdated,
            Author::User(fixture.owner),
            json!({"bot": fixture.bot, "description": "New", "network": "private"}),
        );
        let broadcast = Arc::new(BroadcastEvent {
            event: update.clone(),
            encoded: std::sync::OnceLock::new(),
        });

        // A shared Bot reader's projection is Custom: it serializes its own
        // frame and never touches the broadcast frame cache.
        let member_view = full_view(&fixture.state, fixture.member, &update);
        let custom = match project_for_viewer(fixture.member, &update, &member_view) {
            Some(ProjectedEvent::Custom(event)) => event,
            other => panic!("a shared Bot update must be Custom, got {other:?}"),
        };
        assert!(custom.data.get("network").is_none());
        let custom_frame = encode_event_frame(&custom).expect("the custom frame serializes");
        assert!(
            broadcast.encoded.get().is_none(),
            "a Custom projection must never initialize the shared broadcast frame"
        );

        // The owner's projection is Unmodified: its frame is serialized once
        // and the same allocation is reused for every later viewer.
        let owner_view = full_view(&fixture.state, fixture.owner, &update);
        assert_eq!(
            project_for_viewer(fixture.owner, &update, &owner_view),
            Some(ProjectedEvent::Unmodified)
        );
        let first = shared_event_frame(&broadcast).expect("the shared frame");
        let second = shared_event_frame(&broadcast).expect("the cached frame");
        assert!(
            Arc::ptr_eq(&first, &second),
            "an Unmodified frame is serialized once and shared"
        );
        let decoded: ServerFrame = serde_json::from_str(&first).expect("the shared frame decodes");
        assert_eq!(
            decoded,
            ServerFrame::Event {
                event: update.clone()
            }
        );
        assert_ne!(
            first.as_ref(),
            custom_frame.as_ref(),
            "a cropped viewer's frame is not the broadcast frame"
        );

        // Two cropped viewers of the same restricted Run event each serialize
        // their own aggregate frame; neither touches the shared broadcast cache.
        let run = event(
            EventKind::RunStarted,
            Author::Bot(fixture.bot),
            json!({"run": fixture.group_run, "chat": fixture.group}),
        );
        let broadcast_run = Arc::new(BroadcastEvent {
            event: run.clone(),
            encoded: std::sync::OnceLock::new(),
        });
        let cropped = |account: Id| {
            let view = full_view(&fixture.state, account, &run);
            match project_for_viewer(account, &run, &view) {
                Some(ProjectedEvent::Custom(event)) => event,
                other => panic!("a cropped Run event must be Custom, got {other:?}"),
            }
        };
        let admin_frame =
            encode_event_frame(&cropped(fixture.admin)).expect("the admin frame serializes");
        let owner_frame =
            encode_event_frame(&cropped(fixture.owner)).expect("the owner frame serializes");
        assert!(
            !Arc::ptr_eq(&admin_frame, &owner_frame),
            "different cropped viewers must serialize independent frames"
        );
        assert!(
            broadcast_run.encoded.get().is_none(),
            "no cropped viewer may initialize the shared broadcast frame"
        );
    }

    #[tokio::test]
    async fn catch_up_authorizes_message_only_pages_and_projects_thread_id() {
        use neha::record::EventDraft;

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let member = Id::new();
        let group = Id::new();
        let root = Id::new();
        let reply = Id::new();
        space
            .record(
                Id::new(),
                "setup-catchup-thread",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Member", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Dev"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": {"kind": "user", "id": member},
                            "added_by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": root,
                            "chat": group,
                            "text": "Root message",
                            "run": null,
                            "runs": [],
                            "mentions": [],
                            "all_bots": false,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let reply_append = space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "reply-only",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(member),
                    json!({
                        "message": reply,
                        "chat": group,
                        "text": "Thread reply",
                        "run": null,
                        "runs": [],
                        "mentions": [],
                        "all_bots": false,
                        "reply_to": root,
                    }),
                )],
            ))
            .await
            .unwrap();
        let reply_event = &reply_append.events[0];
        let reader = space.plane.store.reader();
        let (authority, view) = VisibilitySource::Hot(&space.plane.state)
            .authorize(&reader, member, std::slice::from_ref(reply_event))
            .await
            .expect("MessageAdded-only CatchUp page must authorize");
        assert!(
            authority.is_some(),
            "MessageAdded-only CatchUp page must run SQL routing"
        );
        let projected = shown(member, reply_event, &view)
            .expect("Group member receives the MessageAdded event");
        assert_eq!(projected.data["thread_id"], json!(root));
    }
}
