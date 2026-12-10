//! Client event subscriptions, heartbeat frames, and cursor catch-up.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::EventKind;
use neha::surface::{
    BOT_INSTRUCTIONS_CAPABILITY, BOT_MANAGEMENT_CAPABILITY, BOT_PICTURE_CAPABILITY,
    BOT_PICTURE_UPDATE_CAPABILITY, BOT_RESPONSE_CAPABILITY, CURSOR_EXPIRY_CAPABILITY,
    MAX_FRAME_BYTES, MODEL_METADATA_CAPABILITY, MODEL_METADATA_FIELDS_CAPABILITY, ServerFrame,
    THINKING_CAPABILITY, VAULT_UPDATE_CAPABILITY,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::state::{SharedState, State};
use crate::store::{Routing, RoutingIds, Store, StoreReader};
use neha::diagnostics::scrub_error;

use super::super::fanout::{LiveItem, SubscriptionQueue};
use super::{SpaceServer, send};

pub(super) const HEARTBEAT: Duration = Duration::from_secs(30);

#[cfg(any(test, feature = "test-support"))]
type LivePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static LIVE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, LivePause>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
static RECOVERY_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, LivePause>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
static RECOVERY_CALLS: std::sync::Mutex<Option<std::collections::HashMap<Id, usize>>> =
    std::sync::Mutex::new(None);

/// Pauses the next live loop for one Account after its initial catch-up.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_live_for_test(account: Id) -> LivePause {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    LIVE_PAUSES
        .lock()
        .expect("live subscription pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, (Arc::clone(&reached), Arc::clone(&release)));
    (reached, release)
}

#[cfg(any(test, feature = "test-support"))]
async fn live_pause(account: Id) {
    let pause = LIVE_PAUSES
        .lock()
        .expect("live subscription pauses")
        .as_mut()
        .and_then(|pauses| pauses.remove(&account));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses the next recovery send for one Account before its liveness check.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_recovery_for_test(account: Id) -> LivePause {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    RECOVERY_PAUSES
        .lock()
        .expect("recovery pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, (Arc::clone(&reached), Arc::clone(&release)));
    (reached, release)
}

#[cfg(any(test, feature = "test-support"))]
async fn recovery_pause(account: Id) {
    let pause = RECOVERY_PAUSES
        .lock()
        .expect("recovery pauses")
        .as_mut()
        .and_then(|pauses| pauses.remove(&account));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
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
}

struct CatchUp<'a> {
    reader: &'a StoreReader,
    out: &'a mpsc::Sender<ServerFrame>,
    server: &'a SpaceServer,
    session: &'a crate::identity::Session,
    limit: Option<usize>,
    account: Id,
    capabilities: &'a HashSet<String>,
    visibility: VisibilitySource<'a>,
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
    out: &mpsc::Sender<ServerFrame>,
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
    out: mpsc::Sender<ServerFrame>,
    request: SubscriptionRequest,
    (account, session): (Id, crate::identity::Session),
    capabilities: HashSet<String>,
) -> JoinHandle<()> {
    let capabilities = Arc::new(capabilities);
    tokio::spawn(async move {
        let SubscriptionRequest {
            cursor,
            tail,
            limit,
        } = request;
        // The socket ends a removed session too; the forwarder checks on its
        // own so a lost end cannot leave events streaming to it.
        let mut revocations = server.revocations.subscribe();
        if !server
            .session_is_live_with_source(account, &session)
            .await
            .unwrap_or(false)
        {
            return;
        }
        let reader = server.store.reader();
        let context = CatchUp {
            reader: &reader,
            out: &out,
            server: &server,
            session: &session,
            limit,
            account,
            capabilities: &capabilities,
            visibility: VisibilitySource::Hot(&server.state),
        };
        let mut cursor = match start_subscription(&server.store, &context, cursor, tail).await {
            Ok(Some(cursor)) => cursor,
            Ok(None) => return,
            Err(StreamError::Oversized(event)) => {
                let _ = out
                    .send(ServerFrame::ProtocolError {
                        message: format!("event {event} is larger than the frame limit"),
                        code: None,
                        release: None,
                    })
                    .await;
                return;
            }
            Err(StreamError::Closed) => return,
            Err(StreamError::Store) => {
                let _ = out
                    .send(ServerFrame::Error {
                        id: None,
                        code: ErrorCode::Internal,
                        message: "the record could not be read".to_owned(),
                    })
                    .await;
                return;
            }
        };
        #[cfg(any(test, feature = "test-support"))]
        live_pause(account).await;
        loop {
            if !queue.is_current() {
                return;
            }
            if queue.take_overflow() {
                crate::metrics::install().ws_events_lagged();
                match recover_subscription(&server.store, &context, cursor).await {
                    Ok(Some(next)) => cursor = next,
                    Ok(None) => return,
                    Err(StreamError::Oversized(event)) => {
                        let _ = out
                            .send(ServerFrame::ProtocolError {
                                message: format!("event {event} is larger than the frame limit"),
                                code: None,
                                release: None,
                            })
                            .await;
                        break;
                    }
                    Err(StreamError::Store | StreamError::Closed) => break,
                }
                continue;
            }
            let received = tokio::select! {
                revoked = revocations.recv() => {
                    if super::super::sessions::revocation_ends(&server, account, &session, revoked).await {
                        return;
                    }
                    continue;
                }
                event = queue.receiver.recv() => event,
                _ = queue.notify.notified() => continue,
            };
            match received {
                Some(LiveItem::Skipped(seq)) => {
                    if seq <= cursor {
                        continue;
                    }
                    if cursor.next() != Some(seq) {
                        match recover_subscription(&server.store, &context, cursor).await {
                            Ok(Some(next)) => cursor = next,
                            Ok(None) => return,
                            Err(StreamError::Oversized(event)) => {
                                let _ = out
                                    .send(ServerFrame::ProtocolError {
                                        message: format!(
                                            "event {event} is larger than the frame limit"
                                        ),
                                        code: None,
                                        release: None,
                                    })
                                    .await;
                                break;
                            }
                            Err(StreamError::Store | StreamError::Closed) => break,
                        }
                        continue;
                    }
                    cursor = seq;
                }
                Some(LiveItem::Event(event, routing)) => {
                    if event.seq <= cursor {
                        continue;
                    }
                    if !server
                        .session_is_live_with_source(account, &session)
                        .await
                        .unwrap_or(false)
                    {
                        break;
                    }
                    // Publishers append and then broadcast independently, so a
                    // later sequence may arrive first. Drain the ordered record
                    // instead of advancing the cursor over an earlier event the
                    // client may still be shown: a skipped event must never
                    // hide a visible one that precedes it.
                    if cursor.next() != Some(event.seq) {
                        match recover_subscription(&server.store, &context, cursor).await {
                            Ok(Some(next)) => cursor = next,
                            Ok(None) => return,
                            Err(StreamError::Oversized(event)) => {
                                let _ = out
                                    .send(ServerFrame::ProtocolError {
                                        message: format!(
                                            "event {event} is larger than the frame limit"
                                        ),
                                        code: None,
                                        release: None,
                                    })
                                    .await;
                                break;
                            }
                            Err(StreamError::Store | StreamError::Closed) => break,
                        }
                        continue;
                    }
                    let seq = event.seq;
                    // A client sees its own events and the Space-wide ones,
                    // and a later kind only when it named the capability that
                    // admits it. A skipped event still advances the cursor, so
                    // a later reconnect neither repeats nor misses it.
                    let view = match server.state.read() {
                        Ok(state) => sparse_visibility(&state, account, &event, routing.as_deref()),
                        // A poisoned Hot state is fatal and already closing the
                        // Space; this connection must not keep judging events.
                        Err(_) => break,
                    };
                    let Some(event) =
                        event_for_account(account, (*event).clone(), &view, &capabilities)
                    else {
                        cursor = seq;
                        continue;
                    };
                    let frame = ServerFrame::Event { event };
                    if !frame_fits(&frame) {
                        let _ = out
                            .send(ServerFrame::ProtocolError {
                                message: format!("event {seq} is larger than the frame limit"),
                                code: None,
                                release: None,
                            })
                            .await;
                        break;
                    }
                    if out.send(frame).await.is_err() {
                        break;
                    }
                    cursor = seq;
                }
                None => break,
            }
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recovery {
    History,
    Tail(neha::seq::Seq),
    Expired,
}

fn recovery(
    cursor: neha::seq::Seq,
    last_seq: neha::seq::Seq,
    capabilities: &HashSet<String>,
) -> Recovery {
    if cursor > last_seq {
        return Recovery::Tail(last_seq);
    }
    if last_seq.as_i64().saturating_sub(cursor.as_i64()) <= MAX_CATCHUP {
        return Recovery::History;
    }
    if capabilities.contains(CURSOR_EXPIRY_CAPABILITY) {
        Recovery::Expired
    } else {
        Recovery::Tail(last_seq)
    }
}

async fn record_last_seq(store: &Store) -> Result<neha::seq::Seq, StreamError> {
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
    out: &mpsc::Sender<ServerFrame>,
    frame: ServerFrame,
    live: Option<LiveSession<'_>>,
) -> Result<(), StreamError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some((_, account, _)) = live {
        recovery_pause(account).await;
    }
    if let Some((server, account, session)) = live
        && !server
            .session_is_live_with_source(account, session)
            .await
            .unwrap_or(false)
    {
        return Err(StreamError::Closed);
    }
    out.send(frame).await.map_err(|_| StreamError::Closed)
}

async fn send_tail(
    out: &mpsc::Sender<ServerFrame>,
    last_seq: neha::seq::Seq,
    live: Option<LiveSession<'_>>,
) -> Result<neha::seq::Seq, StreamError> {
    send_checked(
        out,
        ServerFrame::Snapshot {
            cursor: last_seq,
            events: Vec::new(),
        },
        live,
    )
    .await?;
    Ok(last_seq)
}

async fn recover_at(
    context: &CatchUp<'_>,
    last_seq: neha::seq::Seq,
    cursor: neha::seq::Seq,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    match recovery(cursor, last_seq, context.capabilities) {
        Recovery::History => catch_up_checked(
            context.reader,
            context.out,
            cursor,
            context.limit,
            context.account,
            context.capabilities,
            context.visibility,
            Some((context.server, context.account, context.session)),
        )
        .await
        .map(Some),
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
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::CursorExpired,
                    message: format!(
                        "the subscription cursor is more than {MAX_CATCHUP} events behind"
                    ),
                },
                Some((context.server, context.account, context.session)),
            )
            .await?;
            Ok(None)
        }
    }
}

async fn start_subscription(
    store: &Store,
    context: &CatchUp<'_>,
    cursor: Option<neha::seq::Seq>,
    tail: bool,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    let last_seq = record_last_seq(store).await?;
    if tail {
        return send_tail(
            context.out,
            last_seq,
            Some((context.server, context.account, context.session)),
        )
        .await
        .map(Some);
    }
    match cursor {
        Some(cursor) => recover_at(context, last_seq, cursor).await,
        None => catch_up_checked(
            context.reader,
            context.out,
            neha::seq::Seq::ZERO,
            context.limit,
            context.account,
            context.capabilities,
            context.visibility,
            Some((context.server, context.account, context.session)),
        )
        .await
        .map(Some),
    }
}

async fn recover_subscription(
    store: &Store,
    context: &CatchUp<'_>,
    cursor: neha::seq::Seq,
) -> Result<Option<neha::seq::Seq>, StreamError> {
    note_recovery(context.account);
    let last_seq = record_last_seq(store).await?;
    recover_at(context, last_seq, cursor).await
}

#[derive(Debug)]
pub(crate) enum StreamError {
    Store,
    Oversized(neha::seq::Seq),
    Closed,
}

/// Projects a recorded event onto the shape a reader without the thinking
/// capability decodes.
///
/// A caller that names the thinking capability reads the recorded payload; a
/// caller that does not reads the shape written before the mapping existed.
/// Its `ModelData` rejects the new `thinking` field, and its level vocabulary
/// has no `off`, so the keys are removed for that reader alone. Events are
/// notifications either way: a current client refetches the Providers and Bots
/// it cares about, and the command surface (`model_list`, `provider_list`,
/// `bot_show`) carries a Model's thinking mapping. Only the wire frame
/// changes; the recorded event stays as written.
pub(crate) fn project_event(
    mut event: neha::record::Event,
    capabilities: &HashSet<String>,
) -> neha::record::Event {
    let kind = event.kind;
    let Some(data) = event.data.as_object_mut() else {
        return event;
    };
    // A client that declared only the original `vault` capability reads the
    // event shape it published: its `VaultSaved` decoder has no `sealed` field
    // and rejects unknown keys, so the generation reference is absent for that
    // reader alone. A caller that named `vault_update` reads the generation
    // (replacement events only reach such callers). The recorded event keeps
    // it either way.
    if kind == EventKind::VaultSaved && !capabilities.contains(VAULT_UPDATE_CAPABILITY) {
        data.remove("sealed");
    }
    // The picture was added to the create event after the base vocabulary. A
    // reader that did not name the capability still decodes the shape it
    // published; the current client reads the field.
    if kind == EventKind::BotCreated && !capabilities.contains(BOT_PICTURE_CAPABILITY) {
        data.remove("picture");
    }
    if kind == EventKind::BotUpdated && !capabilities.contains(BOT_PICTURE_UPDATE_CAPABILITY) {
        data.remove("picture");
    }
    if matches!(kind, EventKind::BotCreated | EventKind::BotUpdated)
        && !capabilities.contains(BOT_RESPONSE_CAPABILITY)
    {
        data.remove("response_mode");
    }
    if matches!(kind, EventKind::BotCreated | EventKind::BotUpdated)
        && !capabilities.contains(BOT_MANAGEMENT_CAPABILITY)
    {
        data.remove("manage_bots");
    }
    if matches!(kind, EventKind::BotCreated | EventKind::BotUpdated)
        && !capabilities.contains(BOT_INSTRUCTIONS_CAPABILITY)
    {
        data.remove("instructions");
        data.remove("clear_instructions");
    }
    // The catalog-first metadata was added to Provider events after the base
    // vocabulary. A reader that did not name the capability still decodes the
    // shape it published; the current client reads these fields.
    if !capabilities.contains(neha::surface::MODEL_PRICING_CAPABILITY)
        && kind == EventKind::SpaceUpdated
    {
        data.remove("allow_personal_providers");
    }
    if !capabilities.contains(neha::surface::MODEL_PRICING_CAPABILITY)
        && matches!(
            kind,
            EventKind::ProviderAdded
                | EventKind::ProviderModelsUpdated
                | EventKind::ProviderKeyReplaced
                | EventKind::ProviderRemoved
        )
    {
        data.remove("owner");
        if let Some(models) = data.get_mut("models").and_then(Value::as_array_mut) {
            for model in models {
                if let Some(model) = model.as_object_mut() {
                    model.remove("pricing");
                    if let Some(overrides) =
                        model.get_mut("overrides").and_then(Value::as_object_mut)
                    {
                        overrides.remove("pricing");
                    }
                    if let Some(sources) = model
                        .get_mut("field_sources")
                        .and_then(Value::as_object_mut)
                    {
                        sources.remove("pricing");
                    }
                }
            }
        }
    }
    if !capabilities.contains(MODEL_METADATA_CAPABILITY)
        && matches!(
            kind,
            EventKind::ProviderAdded | EventKind::ProviderModelsUpdated
        )
    {
        data.remove("metadata_vendor");
        data.remove("discovery_mode");
        if let Some(models) = data.get_mut("models").and_then(Value::as_array_mut) {
            for model in models {
                if let Some(model) = model.as_object_mut() {
                    model.remove("source");
                    model.remove("overrides");
                    model.remove("display_name");
                    model.remove("status");
                    model.remove("release_date");
                    model.remove("metadata_unavailable");
                    model.remove("field_sources");
                }
            }
        }
    }
    if !capabilities.contains(neha::surface::PROVIDER_MANAGEMENT_CAPABILITY)
        && matches!(
            kind,
            EventKind::ProviderAdded | EventKind::ProviderModelsUpdated
        )
        && let Some(models) = data.get_mut("models").and_then(Value::as_array_mut)
    {
        for model in models {
            if let Some(overrides) = model.get_mut("overrides").and_then(Value::as_object_mut) {
                overrides.remove("enabled");
            }
        }
    }
    if !capabilities.contains(MODEL_METADATA_FIELDS_CAPABILITY)
        && matches!(
            kind,
            EventKind::ProviderAdded | EventKind::ProviderModelsUpdated
        )
        && let Some(models) = data.get_mut("models").and_then(Value::as_array_mut)
    {
        for model in models {
            if let Some(model) = model.as_object_mut() {
                model.remove("metadata_unavailable");
                model.remove("field_sources");
            }
        }
    }
    if capabilities.contains(THINKING_CAPABILITY) {
        return event;
    }
    if matches!(
        kind,
        EventKind::ProviderAdded | EventKind::ProviderModelsUpdated
    ) && let Some(models) = data.get_mut("models").and_then(Value::as_array_mut)
    {
        for model in models {
            if let Some(model) = model.as_object_mut() {
                // The accepted-level list beside it is what the older reader
                // understands; the mapping is not.
                model.remove("thinking");
            }
        }
    }
    // A level the older vocabulary cannot name is absent for it: a Provider
    // keeps its protocol default, and a Bot inherits its Model's level.
    if data.get("thinking").is_some_and(|level| level == "off") {
        data.remove("thinking");
        if kind == EventKind::BotUpdated {
            // The older vocabulary clears a level with `reset_thinking`;
            // without it the reader would keep the level it already had.
            data.insert("reset_thinking".to_owned(), Value::Bool(true));
        }
    }
    event
}

pub(crate) fn event_for_account(
    account: Id,
    event: neha::record::Event,
    view: &Visibility,
    capabilities: &HashSet<String>,
) -> Option<neha::record::Event> {
    if matches!(
        event.kind,
        EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunFinished
            | EventKind::RunWaiting
            | EventKind::RunResumed
    ) && let Some(run) = event
        .data
        .get("run")
        .and_then(Value::as_str)
        .and_then(|run| run.parse::<Id>().ok())
        && let Some(group) = view.run_conversations.get(&run).copied()
        && view.readable_groups.contains(&group)
        && !view.readable_runs.contains(&run)
    {
        let mut projected = event;
        projected.kind = EventKind::GroupStateChanged;
        projected.data = serde_json::json!({"group": group});
        projected.acting = None;
        return Some(projected);
    }
    if !visible_to(account, &event, view) || !admits(capabilities, event.kind) {
        return None;
    }
    // A shared Reader learns that a Bot's picture changed, but none of the
    // private settings that may share the same update. The owner keeps the
    // full event; capability projection may still remove the picture from an
    // older Reader below.
    let shared_picture_update = event.kind == EventKind::BotUpdated
        && event.data.get("picture").is_some()
        && event_bot(&event).is_some_and(|bot| !view.owned_bots.contains(&bot));
    let mut event = project_event(event, capabilities);
    if shared_picture_update && let Some(data) = event.data.as_object_mut() {
        data.retain(|key, _| matches!(key.as_str(), "bot" | "picture"));
    }
    if event.kind == EventKind::BoardDeleted
        && let Some(data) = event.data.as_object_mut()
    {
        // The audience travels in the record so the server can filter the
        // event after the projection removed the Board; it is not client data.
        data.remove("owner");
        data.remove("groups");
    }
    if event.kind == EventKind::BotDeleted
        && let Some(groups) = event.data.get_mut("groups").and_then(Value::as_array_mut)
    {
        groups.retain(|group| {
            group
                .as_str()
                .and_then(|group| group.parse::<Id>().ok())
                .is_some_and(|group| view.readable_groups.contains(&group))
        });
    }
    if matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided | EventKind::ApprovalExpired
    ) && event.acting != Some(account)
        && let Some(conversation) = conversation_of_event(&event, view)
        && view.known_groups.contains(&conversation)
    {
        let management =
            event.data.get("reason").and_then(Value::as_str) == Some("space_management");
        let can_answer = if management {
            let id = |field: &str| {
                event
                    .data
                    .get(field)
                    .and_then(Value::as_str)
                    .and_then(|id| id.parse::<Id>().ok())
            };
            id("acting") == Some(account)
                || id("bot").is_some_and(|bot| view.owned_bots.contains(&bot))
        } else {
            view.posting_groups.contains(&conversation)
        };
        let approval = event
            .data
            .get("approval")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok());
        let run = event
            .data
            .get("run")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok())
            .or_else(|| approval.and_then(|approval| view.approval_runs.get(&approval).copied()));
        let title = run.and_then(|run| view.run_subagent_titles.get(&run));
        let thread = run.and_then(|run| view.run_threads.get(&run).copied().flatten());
        event.data = approval_audience_data(
            event.kind,
            &event.data,
            conversation,
            can_answer,
            title.map(String::as_str),
            thread,
        );
    }
    Some(event)
}

/// The Approval shape a Group reader other than the Acting User receives.
fn approval_audience_data(
    kind: EventKind,
    data: &Value,
    conversation: Id,
    can_answer: bool,
    subagent_title: Option<&str>,
    thread: Option<Id>,
) -> Value {
    let field = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
    match kind {
        EventKind::ApprovalRequested => serde_json::json!({
            "approval": field("approval"),
            "conversation": conversation,
            "bot": field("bot"),
            "computer": field("computer"),
            // The Subagent whose Run asks, so a member who cannot read the
            // acting User's private Card still names the source.
            "subagent_title": subagent_title,
            "thread": thread,
            "action": field("action"),
            "tool": field("tool"),
            "arguments": field("arguments"),
            "summary": field("summary"),
            "reason": field("reason"),
            "review_reason": field("review_reason"),
            "cautions": field("cautions"),
            "lasting_scope": field("lasting_scope"),
            "cwd": field("cwd"),
            "path_style": field("path_style"),
            "waiting_on": field("acting"),
            "decided": Value::Null,
            "expires_at": field("expires_at"),
            "expired": data.get("expired").cloned().unwrap_or(Value::Bool(false)),
            "can_answer": can_answer,
        }),
        EventKind::ApprovalDecided => serde_json::json!({
            "approval": field("approval"),
            "conversation": conversation,
            "subagent_title": subagent_title,
            "thread": thread,
            "decided": field("allow"),
            "can_answer": false,
        }),
        EventKind::ApprovalExpired => serde_json::json!({
            "approval": field("approval"),
            "conversation": conversation,
            "subagent_title": subagent_title,
            "thread": thread,
            "expired": true,
            "can_answer": false,
        }),
        _ => data.clone(),
    }
}

fn frame_fits(frame: &ServerFrame) -> bool {
    serde_json::to_vec(frame).is_ok_and(|bytes| bytes.len() + 4096 <= MAX_FRAME_BYTES)
}

/// Sends every recorded page that fits a frame, then returns the cursor.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn catch_up(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    capabilities: &HashSet<String>,
    visibility: &(dyn Fn() -> Visibility + Send + Sync),
) -> Result<neha::seq::Seq, StreamError> {
    catch_up_checked(
        reader,
        out,
        cursor,
        limit,
        account,
        capabilities,
        VisibilitySource::Hook(visibility),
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
    capabilities: &HashSet<String>,
    state: &SharedState,
) -> Result<neha::seq::Seq, StreamError> {
    catch_up_checked(
        reader,
        out,
        cursor,
        limit,
        account,
        capabilities,
        VisibilitySource::Hot(state),
        None,
    )
    .await
}

// Keep the historical catch_up seam stable; production adds the live session.
#[allow(clippy::too_many_arguments)]
async fn catch_up_checked(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    capabilities: &HashSet<String>,
    visibility: VisibilitySource<'_>,
    live: Option<LiveSession<'_>>,
) -> Result<neha::seq::Seq, StreamError> {
    let page_size = limit.unwrap_or(256).clamp(1, 256);
    let mut cursor = cursor;
    let mut sent = false;
    loop {
        let page = reader
            .events_from(cursor, page_size)
            .await
            .map_err(|error| {
                crate::metrics::install().store_error("subscription_read");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "subscription_read",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "a subscription read failed"
                );
                StreamError::Store
            })?;
        let (routing, view) = visibility.authorize(reader, account, &page.events).await?;
        // Read the access after the page and its routing rows, not before
        // them: an event another socket wrote while those reads were in
        // flight is judged by the access that holds now.
        if page.events.is_empty() {
            if page.next > cursor {
                cursor = page.next;
                continue;
            }
            if !sent {
                send_checked(
                    out,
                    ServerFrame::Snapshot {
                        cursor,
                        events: Vec::new(),
                    },
                    live,
                )
                .await?;
            }
            return Ok(cursor);
        }
        let full_page = page.events.len() == page_size;
        let first = page.events[0].seq;
        let page_next = page.next;
        // Only the account's own events and the Space-wide ones go into a
        // snapshot, and a later kind only to a caller that named its
        // capability; a filtered event still counts as scanned, so the cursor
        // never repeats it. A sharing change rebuilds the snapshot before the
        // events after it, so a revocation in this page already hides what
        // comes next.
        let mut view = view;
        let mut events: Vec<neha::record::Event> = Vec::new();
        for event in &page.events {
            if matches!(
                event.kind,
                neha::record::EventKind::BotAccessChanged
                    | neha::record::EventKind::GroupCreated
                    | neha::record::EventKind::GroupMemberAdded
                    | neha::record::EventKind::GroupMemberRemoved
                    | neha::record::EventKind::GroupGrantSet
                    | neha::record::EventKind::GroupGrantRevoked
                    | neha::record::EventKind::GroupDeleted
                    | neha::record::EventKind::BotDeleted
                    | neha::record::EventKind::PageAccessChanged
                    | neha::record::EventKind::PageDeleted
                    | neha::record::EventKind::PageTransferred
                    | neha::record::EventKind::PageArchived
                    | neha::record::EventKind::UserRemoved
            ) {
                view = visibility.view(account, &page.events, routing.as_ref())?;
            }
            if let Some(event) = event_for_account(account, event.clone(), &view, capabilities) {
                events.push(event);
            }
        }
        if events.is_empty() {
            cursor = page_next;
            if full_page {
                continue;
            }
            if !sent {
                send_checked(
                    out,
                    ServerFrame::Snapshot {
                        cursor,
                        events: Vec::new(),
                    },
                    live,
                )
                .await?;
            }
            return Ok(cursor);
        }
        let complete = events.len();
        while !events.is_empty() {
            let candidate = if events.len() == complete {
                page_next
            } else {
                events.last().map(|event| event.seq).unwrap_or(cursor)
            };
            let frame = ServerFrame::Snapshot {
                cursor: candidate,
                events: events.clone(),
            };
            if frame_fits(&frame) {
                break;
            }
            events.pop();
        }
        if events.is_empty() {
            return Err(StreamError::Oversized(first));
        }
        let next = events.last().map(|event| event.seq).unwrap_or(page_next);
        // The chunk's cursor is where scanning resumes: the whole page when
        // its events fit, otherwise the last event the chunk holds.
        let next = if complete == events.len() {
            page_next
        } else {
            next
        };
        send_checked(
            out,
            ServerFrame::Snapshot {
                cursor: next,
                events,
            },
            live,
        )
        .await?;
        sent = true;
        // A full page or a trimmed page leaves more to read.
        if !full_page && next >= page_next {
            return Ok(next);
        }
        cursor = next;
    }
}

/// Returns whether a caller's declared capabilities admit one event kind.
///
/// A kind the protocol version already carries needs no capability; a later
/// Presentation kind reaches only a caller that named the capability the
/// command surface gives it.
fn admits(capabilities: &HashSet<String>, kind: neha::record::EventKind) -> bool {
    neha::surface::event_capability(kind).is_none_or(|capability| capabilities.contains(capability))
}

/// Returns whether one account may see an event.
///
/// An event belongs to its author or acting User, a Conversation or Page
/// audience, an Admin-only surface, or the whole Space. A Space-wide event is
/// one every account can already read through `provider list` or `model list`:
/// the Provider's address and its Models are not per-account secrets, so a
/// settings page open in another account follows them too. What the Space
/// offers every member is also Space-wide: a Space MCP server or skill, and the
/// changes to them. A personal credential, a personal server, a Bot's skill,
/// and a package's installation stay with the account they belong to. A
/// package's removal is every account's: the payload is only the package's
/// identifier, and a member whose open views still show the package's servers
/// and skills must refresh when the Admin takes it away.
///
/// The record is what decides: an event that names no scope is a historical
/// one, and a reader treats it the way the command surface treats a personal
/// resource, so it never widens what an older record lets a member read.
/// What the projection lets one account read right now.
///
/// The filter is rebuilt when a page starts, never held across a send: a
/// record page is filtered from a snapshot, and an event that changed the
/// snapshot reaches the next page.
#[derive(Clone, Default)]
pub(crate) struct Visibility {
    /// Whether the account administers the Space.
    pub(crate) administers: bool,
    /// The Bots the account may use.
    pub(crate) usable_bots: HashSet<Id>,
    /// The Bots the account owns.
    pub(crate) owned_bots: HashSet<Id>,
    /// The Chats the account owns and may still open.
    pub(crate) readable_chats: HashSet<Id>,
    /// The Groups the account currently belongs to.
    pub(crate) readable_groups: HashSet<Id>,
    /// The Groups the account may write in.
    pub(crate) posting_groups: HashSet<Id>,
    /// Every Group the projection knows.
    pub(crate) known_groups: HashSet<Id>,
    /// The Runs the account acts for.
    pub(crate) readable_runs: HashSet<Id>,
    /// The Conversation that holds each Approval.
    pub(crate) approval_conversations: HashMap<Id, Id>,
    /// The Conversation that holds each Run.
    pub(crate) run_conversations: HashMap<Id, Id>,
    /// The Subagent title of each Run that has one.
    pub(crate) run_subagent_titles: HashMap<Id, String>,
    /// The Thread that holds each Run, derived from its anchor Message.
    pub(crate) run_threads: HashMap<Id, Option<Id>>,
    /// The Run each Approval belongs to.
    pub(crate) approval_runs: HashMap<Id, Id>,
    /// The Pages the account may read.
    pub(crate) readable_pages: HashSet<Id>,
    /// The Group that holds each Task.
    pub(crate) task_groups: HashMap<Id, Id>,
    /// The Boards the account may read: its own, an admin's, or one attached
    /// to a Group it can read.
    pub(crate) readable_boards: HashSet<Id>,
    /// Whether `readable_chats` and `readable_runs` are the projection's answer
    /// rather than a test hook's role-only filter.
    pub(crate) readable_chats_known: bool,
}

/// Which requested resources Hot owned at one observation.
#[derive(Default)]
struct HotPresence {
    runs: HashSet<Id>,
    approvals: HashSet<Id>,
    tasks: HashSet<Id>,
    pages: HashSet<Id>,
}

/// Routing rows plus the Hot presence observed at their linearization point.
struct RoutingAuthority {
    routing: Routing,
    hot: HotPresence,
}

fn hot_presence(state: &State, ids: &RoutingIds) -> HotPresence {
    let requested_approvals = ids.approvals.iter().copied().collect::<HashSet<_>>();
    HotPresence {
        runs: ids
            .runs
            .iter()
            .filter(|run| state.runs.contains_key(run))
            .copied()
            .collect(),
        approvals: if requested_approvals.is_empty() {
            HashSet::new()
        } else {
            state
                .approvals
                .iter()
                .filter(|approval| requested_approvals.contains(&approval.approval))
                .map(|approval| approval.approval)
                .collect()
        },
        tasks: ids
            .tasks
            .iter()
            .filter(|task| state.tasks.contains_key(task))
            .copied()
            .collect(),
        pages: ids
            .pages
            .iter()
            .filter(|page| state.page_acls.contains_key(page))
            .copied()
            .collect(),
    }
}

fn retain_routes(routing: &mut Routing, before: &HotPresence, after: &HotPresence) {
    // A resource present before SQL but absent afterwards was deleted inside the
    // read window, so its old route must not resurrect it. A resource absent at
    // both observations is historical/evicted state and keeps its route. Deletes
    // committed in an earlier page rely on the projection writer deleting the
    // corresponding row in the same transaction; 1B-2 owns tombstone/generation
    // semantics beyond that contract.
    routing
        .runs
        .retain(|run, _| !before.runs.contains(run) || after.runs.contains(run));
    routing.approvals.retain(|approval, _| {
        !before.approvals.contains(approval) || after.approvals.contains(approval)
    });
    routing
        .tasks
        .retain(|task, _| !before.tasks.contains(task) || after.tasks.contains(task));
    routing
        .pages
        .retain(|page, _| !before.pages.contains(page) || after.pages.contains(page));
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
                let ids = routing_ids(events);
                let has_routing =
                    !ids.runs.is_empty() || !ids.approvals.is_empty() || !ids.tasks.is_empty();
                let before = if has_routing {
                    let state = match state.read() {
                        Ok(state) => state,
                        Err(_) => return Err(StreamError::Closed),
                    };
                    hot_presence(&state, &ids)
                } else {
                    HotPresence::default()
                };
                let mut routing = if has_routing {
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
                let after = hot_presence(&state, &ids);
                if let Some(routing) = &mut routing {
                    retain_routes(routing, &before, &after);
                }
                let authority = routing.map(|routing| RoutingAuthority {
                    routing,
                    hot: after,
                });
                let view = page_visibility_with_state(&state, account, events, authority.as_ref());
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
            Self::Hot(state) => page_visibility(state, account, events, authority),
            #[cfg(any(test, feature = "test-support"))]
            Self::Hook(visibility) => Ok(visibility()),
        }
    }
}

/// The original full-State visibility oracle, kept only for tests.
#[cfg(test)]
fn full_visibility(state: &State, account: Id) -> Visibility {
    Visibility {
        administers: state
            .users
            .get(&account)
            .is_some_and(|user| user.role.administers()),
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
            .filter(|run| {
                run.acting == account
                    && (state.reads_chat(run.chat, account).is_some()
                        || state.reads_group(run.chat, account).is_some())
            })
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
                state
                    .group_role(group.id, account)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
            })
            .map(|group| group.id)
            .collect(),
        known_groups: state.groups.keys().copied().collect(),
        approval_conversations: state
            .approvals
            .iter()
            .map(|approval| (approval.approval, approval.chat))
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
        run_threads: state
            .runs
            .iter()
            .map(|(run, view)| (*run, state.run_thread_id(view)))
            .collect(),
        approval_runs: state
            .approvals
            .iter()
            .map(|approval| (approval.approval, approval.run))
            .collect(),
        readable_pages: state
            .page_acls
            .keys()
            .filter(|page| state.page_readable(**page, account))
            .copied()
            .collect(),
        task_groups: state
            .tasks
            .values()
            .map(|task| (task.task, task.group))
            .collect(),
        readable_boards: state
            .boards
            .values()
            .filter(|board| {
                board.owner == account
                    || state
                        .users
                        .get(&account)
                        .is_some_and(|user| user.role.administers())
                    || state.groups.values().any(|group| {
                        group.board_id == Some(board.board)
                            && state.reads_group(group.id, account).is_some()
                    })
            })
            .map(|board| board.board)
            .collect(),
        readable_chats_known: true,
    }
}

fn routing_ids(events: &[neha::record::Event]) -> RoutingIds {
    let mut runs = HashSet::new();
    let mut approvals = HashSet::new();
    let mut tasks = HashSet::new();
    let mut pages = HashSet::new();
    for event in events {
        for (key, ids) in [
            ("run", &mut runs),
            ("approval", &mut approvals),
            ("task", &mut tasks),
            ("page", &mut pages),
        ] {
            if let Some(id) = event_id(event, key) {
                ids.insert(id);
            }
        }
    }
    let sorted = |ids: HashSet<Id>| {
        let mut ids = ids.into_iter().collect::<Vec<_>>();
        ids.sort();
        ids
    };
    RoutingIds {
        runs: sorted(runs),
        approvals: sorted(approvals),
        tasks: sorted(tasks),
        pages: sorted(pages),
    }
}

/// The Hot Approval rows requested by one record page.
#[derive(Default)]
struct HotApprovalPage {
    conversations: HashMap<Id, Id>,
    runs: HashMap<Id, Id>,
}

fn hot_approval_page(state: &State, requested: &HashSet<Id>) -> (HashSet<Id>, HotApprovalPage) {
    let mut ids = HashSet::new();
    let mut page = HotApprovalPage::default();
    if requested.is_empty() {
        return (ids, page);
    }
    for approval in state
        .approvals
        .iter()
        .filter(|approval| requested.contains(&approval.approval))
    {
        ids.insert(approval.approval);
        page.conversations.insert(approval.approval, approval.chat);
        page.runs.insert(approval.approval, approval.run);
    }
    (ids, page)
}

fn approval_page(
    state: &State,
    events: &[neha::record::Event],
    authority: Option<&RoutingAuthority>,
) -> HotApprovalPage {
    let requested = routing_ids(events)
        .approvals
        .into_iter()
        .collect::<HashSet<_>>();
    let (_, mut page) = hot_approval_page(state, &requested);
    if let Some(authority) = authority {
        for approval in requested {
            if page.conversations.contains_key(&approval)
                || authority.hot.approvals.contains(&approval)
            {
                continue;
            }
            if let Some(route) = authority.routing.approvals.get(&approval) {
                page.conversations.insert(approval, route.chat);
                page.runs.insert(approval, route.run);
            }
        }
    }
    page
}

/// Builds the Visibility entries shared by one record page.
///
/// Hot control rows are authoritative. Routing fills resources already absent
/// from Hot and contributes fields Hot does not index, such as a Run's Thread.
/// The Board-to-Group audience lookup is a narrow scan for Board creates and
/// updates, for which Hot has no reverse index yet.
fn page_visibility(
    state: &SharedState,
    account: Id,
    events: &[neha::record::Event],
    authority: Option<&RoutingAuthority>,
) -> Result<Visibility, StreamError> {
    let state = state.read().map_err(|_| StreamError::Closed)?;
    Ok(page_visibility_with_state(
        &state, account, events, authority,
    ))
}

fn page_visibility_with_state(
    state: &State,
    account: Id,
    events: &[neha::record::Event],
    authority: Option<&RoutingAuthority>,
) -> Visibility {
    let approval_page = approval_page(state, events, authority);
    let mut view = Visibility {
        administers: state
            .users
            .get(&account)
            .is_some_and(|user| user.role.administers()),
        readable_chats_known: true,
        ..Visibility::default()
    };
    let mut conversations = HashSet::new();
    let mut runs = HashSet::new();
    let mut tasks = HashSet::new();
    let mut pages = HashSet::new();
    let mut bots = HashSet::new();
    let mut boards = HashSet::new();
    for event in events {
        for key in ["chat", "source_chat", "group"] {
            if let Some(conversation) = event_id(event, key) {
                conversations.insert(conversation);
            }
        }
        if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
            for group in groups.iter().filter_map(Value::as_str) {
                if let Ok(group) = group.parse() {
                    conversations.insert(group);
                }
            }
        }
        for (key, ids) in [
            ("run", &mut runs),
            ("task", &mut tasks),
            ("page", &mut pages),
            ("bot", &mut bots),
        ] {
            if let Some(id) = event_id(event, key) {
                ids.insert(id);
            }
        }
        if matches!(
            event.kind,
            EventKind::BoardCreated | EventKind::BoardUpdated
        ) && let Some(board) = event_id(event, "board")
        {
            boards.insert(board);
        }
    }

    for (approval, conversation) in &approval_page.conversations {
        view.approval_conversations.insert(*approval, *conversation);
        conversations.insert(*conversation);
        if let Some(run) = approval_page.runs.get(approval) {
            view.approval_runs.insert(*approval, *run);
            runs.insert(*run);
        }
    }

    for run in runs {
        let route = authority.and_then(|authority| authority.routing.runs.get(&run));
        let was_hot = authority.is_some_and(|authority| authority.hot.runs.contains(&run));
        let (chat, acting, title, thread) = if let Some(run_view) = state.runs.get(&run) {
            (
                run_view.chat,
                run_view.acting,
                run_view.subagent_title.clone(),
                route.and_then(|route| route.thread_id),
            )
        } else if let Some(route) = route
            && !was_hot
        {
            (
                route.chat,
                route.acting,
                route.subagent_title.clone(),
                route.thread_id,
            )
        } else {
            continue;
        };
        view.run_conversations.insert(run, chat);
        view.run_threads.insert(run, thread);
        conversations.insert(chat);
        if let Some(title) = title {
            view.run_subagent_titles.insert(run, title);
        }
        if acting == account
            && (state.reads_chat(chat, account).is_some()
                || state.reads_group(chat, account).is_some())
        {
            view.readable_runs.insert(run);
        }
    }

    for task in tasks {
        let group = if let Some(task) = state.tasks.get(&task) {
            Some(task.group)
        } else if !authority.is_some_and(|authority| authority.hot.tasks.contains(&task)) {
            authority
                .and_then(|authority| authority.routing.tasks.get(&task))
                .map(|task| task.group)
        } else {
            None
        };
        let Some(group) = group else {
            continue;
        };
        view.task_groups.insert(task, group);
        conversations.insert(group);
    }

    for conversation in conversations {
        if let Some(chat) = state.chats.get(&conversation) {
            if state.reads_chat(conversation, account).is_some() {
                view.readable_chats.insert(chat.id);
            }
        } else if state.groups.contains_key(&conversation) {
            view.known_groups.insert(conversation);
            if state.user_in_group(conversation, account) {
                view.readable_groups.insert(conversation);
            }
            if state
                .group_role(conversation, account)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
            {
                view.posting_groups.insert(conversation);
            }
        }
    }

    for bot in bots {
        if let Some(bot) = state.bots.get(&bot) {
            if bot.access.allows(bot.owner, account) {
                view.usable_bots.insert(bot.id);
            }
            if bot.owner == account {
                view.owned_bots.insert(bot.id);
            }
        }
    }

    for page in pages {
        if state.page_readable(page, account) {
            view.readable_pages.insert(page);
        }
    }

    for board in &boards {
        if state
            .boards
            .get(board)
            .is_some_and(|board| board.owner == account || view.administers)
        {
            view.readable_boards.insert(*board);
        }
    }
    if boards
        .iter()
        .any(|board| !view.readable_boards.contains(board))
    {
        for group in state.groups.values() {
            if group.board_id.is_some_and(|board| boards.contains(&board))
                && state.user_in_group(group.id, account)
                && let Some(board) = group.board_id
            {
                view.readable_boards.insert(board);
            }
        }
    }
    view
}

/// Builds only the Visibility entries one event can inspect.
///
/// This is deliberately not a second ACL implementation: the ordered rules
/// below remain authoritative. The event names a small set of resource ids, and
/// every rule reads only those resources or their Conversation mapping.
fn sparse_visibility(
    state: &State,
    account: Id,
    event: &neha::record::Event,
    routing: Option<&crate::commit::CommitRoutingMeta>,
) -> Visibility {
    let mut view = Visibility {
        administers: state
            .users
            .get(&account)
            .is_some_and(|user| user.role.administers()),
        readable_chats_known: true,
        ..Visibility::default()
    };
    let mut conversations = HashSet::new();
    for key in ["chat", "source_chat", "group"] {
        if let Some(conversation) = event_id(event, key) {
            conversations.insert(conversation);
        }
    }
    if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
        for group in groups.iter().filter_map(Value::as_str) {
            if let Ok(group) = group.parse() {
                conversations.insert(group);
            }
        }
    }
    if let Some(approval) = event_id(event, "approval") {
        let resolved = state
            .approvals
            .iter()
            .find(|approval_view| approval_view.approval == approval)
            .map(|approval_view| (approval_view.chat, approval_view.run))
            .or_else(|| {
                routing
                    .and_then(|meta| meta.approvals.get(&approval))
                    .map(|approval_meta| (approval_meta.chat, approval_meta.run))
            });
        if let Some((conversation, run)) = resolved {
            view.approval_conversations.insert(approval, conversation);
            view.approval_runs.insert(approval, run);
            conversations.insert(conversation);
        }
    }
    if let Some(run) = event_id(event, "run") {
        let resolved = state
            .runs
            .get(&run)
            .map(|run_view| {
                (
                    run_view.chat,
                    run_view.acting,
                    run_view.subagent_title.clone(),
                    state.run_thread_id(run_view),
                )
            })
            .or_else(|| {
                routing
                    .and_then(|meta| meta.runs.get(&run))
                    .map(|run_meta| {
                        (
                            run_meta.chat,
                            run_meta.acting,
                            run_meta.subagent_title.clone(),
                            run_meta.thread_id,
                        )
                    })
            });
        if let Some((chat, acting, title, thread)) = resolved {
            view.run_conversations.insert(run, chat);
            if let Some(title) = title {
                view.run_subagent_titles.insert(run, title);
            }
            view.run_threads.insert(run, thread);
            conversations.insert(chat);
            if acting == account
                && (state.reads_chat(chat, account).is_some()
                    || state.reads_group(chat, account).is_some())
            {
                view.readable_runs.insert(run);
            }
        }
    }
    if let Some(task) = event_id(event, "task")
        && let Some(task_view) = state.tasks.get(&task)
    {
        view.task_groups.insert(task, task_view.group);
        conversations.insert(task_view.group);
    }
    for conversation in conversations {
        if let Some(chat) = state.chats.get(&conversation) {
            if state.reads_chat(conversation, account).is_some() {
                view.readable_chats.insert(chat.id);
            }
        } else if state.groups.contains_key(&conversation) {
            view.known_groups.insert(conversation);
            if state.user_in_group(conversation, account) {
                view.readable_groups.insert(conversation);
            }
            if state
                .group_role(conversation, account)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
            {
                view.posting_groups.insert(conversation);
            }
        }
    }
    if let Some(bot) = event_id(event, "bot")
        && let Some(bot_view) = state.bots.get(&bot)
    {
        if bot_view.access.allows(bot_view.owner, account) {
            view.usable_bots.insert(bot);
        }
        if bot_view.owner == account {
            view.owned_bots.insert(bot);
        }
    }
    if let Some(page) = event_id(event, "page")
        && state.page_readable(page, account)
    {
        view.readable_pages.insert(page);
    }
    if let Some(board) = event_id(event, "board")
        && let Some(board_view) = state.boards.get(&board)
        && (board_view.owner == account
            || view.administers
            || state.groups.values().any(|group| {
                group.board_id == Some(board) && state.reads_group(group.id, account).is_some()
            }))
    {
        view.readable_boards.insert(board);
    }
    view
}

fn event_id(event: &neha::record::Event, key: &str) -> Option<Id> {
    event
        .data
        .get(key)
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
}

/// Returns the Bot an event is about, when it names one.
fn event_bot(event: &neha::record::Event) -> Option<Id> {
    event
        .data
        .get("bot")
        .and_then(Value::as_str)
        .and_then(|bot| bot.parse().ok())
}

fn conversation_of_event(event: &neha::record::Event, view: &Visibility) -> Option<Id> {
    event
        .data
        .get("chat")
        .and_then(Value::as_str)
        .and_then(|chat| chat.parse().ok())
        .or_else(|| {
            event
                .data
                .get("approval")
                .and_then(Value::as_str)
                .and_then(|approval| approval.parse::<Id>().ok())
                .and_then(|approval| view.approval_conversations.get(&approval).copied())
        })
        .or_else(|| {
            event
                .data
                .get("run")
                .and_then(Value::as_str)
                .and_then(|run| run.parse::<Id>().ok())
                .and_then(|run| view.run_conversations.get(&run).copied())
        })
}

/// What one visibility rule decides, when it applies.
///
/// A rule that does not apply says so with `None`; one that applies answers
/// for good. The order of [`RULES`] is the policy, so a rule never reorders
/// another: a specific denial runs before a general admission, and the last
/// rule always answers.
type Rule = fn(Id, &neha::record::Event, &Visibility) -> Option<bool>;

/// The rules that decide which account reads an event, in the order that is
/// the policy.
const RULES: &[Rule] = &[
    never_run_access,
    every_bot_deletion,
    task_in_a_readable_group,
    group_change_for_readers,
    board_in_its_audience,
    revoked_bot_restriction,
    group_deletion_audience,
    group_grant_audience,
    group_bot_subscription_audience,
    group_membership_audience,
    approval_in_a_readable_group,
    chat_stream_acl,
    run_stream_acl,
    question_terminal_conversation,
    invitation_change_is_admin,
    package_change_is_admin,
    page_content_by_page_acl,
    page_sharing_change,
    page_deletion_audience,
    page_transfer_audience,
    author_sees_own_event,
    acting_sees_own_event,
    kind_default_visibility,
];

/// Whether one account may see an event, given what the projection lets it
/// read now.
pub(crate) fn visible_to(account: Id, event: &neha::record::Event, view: &Visibility) -> bool {
    RULES
        .iter()
        .find_map(|rule| rule(account, event, view))
        .unwrap_or(false)
}

/// The file access a run pinned is the Computer's instruction, not a User's
/// event: it names the owner's machine paths and no client reads it. Keep it
/// out of every account's stream, including the acting User's.
fn never_run_access(_account: Id, event: &neha::record::Event, _view: &Visibility) -> Option<bool> {
    (event.kind == EventKind::RunAccess).then_some(false)
}

/// A deletion says only that the Bot is gone; every User drops it.
fn every_bot_deletion(
    _account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    (event.kind == EventKind::BotDeleted).then_some(true)
}

fn task_in_a_readable_group(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::TaskCreated | EventKind::TaskUpdated | EventKind::TaskStateChanged
    ) {
        return None;
    }
    let task = event
        .data
        .get("task")
        .and_then(Value::as_str)
        .and_then(|task| task.parse::<Id>().ok());
    Some(
        task.and_then(|task| view.task_groups.get(&task))
            .is_some_and(|group| view.readable_groups.contains(group)),
    )
}

/// A Group's Board choice and Canvas belong to the Group's record: every
/// reader of the Group receives it, and no one else does.
fn group_change_for_readers(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::GroupBoardSet | EventKind::GroupCanvasSaved
    ) {
        return None;
    }
    let group = event
        .data
        .get("group")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok());
    Some(group.is_some_and(|group| view.readable_groups.contains(&group)))
}

fn board_in_its_audience(
    account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::BoardCreated | EventKind::BoardUpdated | EventKind::BoardDeleted
    ) {
        return None;
    }
    let board = event
        .data
        .get("board")
        .and_then(Value::as_str)
        .and_then(|board| board.parse::<Id>().ok());
    if event.kind == EventKind::BoardDeleted {
        // The projection removes the Board before subscribers filter the
        // event, so the deletion carries the audience it had when it was
        // committed. A record from before that audience existed was
        // readable by every account, and a deletion names no new content.
        let Some(owner) = event.data.get("owner").and_then(Value::as_str) else {
            return Some(
                view.administers
                    || matches!(&event.author, neha::record::Author::User(author) if *author == account),
            );
        };
        if owner == account.to_string() || view.administers {
            return Some(true);
        }
        return Some(
            event
                .data
                .get("groups")
                .and_then(Value::as_array)
                .is_some_and(|groups| {
                    groups.iter().any(|group| {
                        group
                            .as_str()
                            .and_then(|group| group.parse::<Id>().ok())
                            .is_some_and(|group| view.readable_groups.contains(&group))
                    })
                }),
        );
    }
    Some(board.is_some_and(|board| view.readable_boards.contains(&board)))
}

fn revoked_bot_restriction(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::MemoryAdded
            | EventKind::MemoryAnswered
            | EventKind::RuleAdded
            | EventKind::SkillAdded
            | EventKind::SkillUpdated
    ) {
        return None;
    }
    let bot = event
        .data
        .get("bot")
        .and_then(Value::as_str)
        .and_then(|bot| bot.parse::<Id>().ok())?;
    (!view.usable_bots.contains(&bot)).then_some(false)
}

fn group_deletion_audience(
    account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    if event.kind != EventKind::GroupDeleted {
        return None;
    }
    if event
        .data
        .get("was_public")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Some(true);
    }
    Some(
        event
            .data
            .get("members")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|member| member.parse::<Id>().ok() == Some(account))
            }),
    )
}

fn group_grant_audience(
    account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::GroupGrantSet | EventKind::GroupGrantRevoked
    ) {
        return None;
    }
    let Some(group) = event
        .data
        .get("group")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok())
    else {
        return Some(false);
    };
    let principal = event.data.get("principal").and_then(|principal| {
        serde_json::from_value::<neha::record::GroupPrincipal>(principal.clone()).ok()
    });
    Some(match principal {
        Some(neha::record::GroupPrincipal::Everyone) => true,
        Some(neha::record::GroupPrincipal::User { id }) if id == account => true,
        _ => view.readable_groups.contains(&group),
    })
}

fn group_bot_subscription_audience(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if event.kind != EventKind::GroupBotSubscriptionSet {
        return None;
    }
    let Some(group) = event
        .data
        .get("group")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok())
    else {
        return Some(false);
    };
    Some(view.readable_groups.contains(&group))
}

fn group_membership_audience(
    account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::GroupCreated | EventKind::GroupMemberAdded | EventKind::GroupMemberRemoved
    ) {
        return None;
    }
    let Some(group) = event
        .data
        .get("group")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok())
    else {
        return Some(false);
    };
    if event.kind == EventKind::GroupCreated {
        return Some(matches!(event.author, neha::record::Author::User(id) if id == account));
    }
    let member = event.data.get("member").and_then(|member| {
        serde_json::from_value::<neha::record::GroupMemberRef>(member.clone()).ok()
    });
    Some(
        view.readable_groups.contains(&group)
            || matches!(member, Some(neha::record::GroupMemberRef::User { id }) if id == account),
    )
}

fn approval_in_a_readable_group(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided | EventKind::ApprovalExpired
    ) {
        return None;
    }
    let conversation = conversation_of_event(event, view)?;
    if !view.known_groups.contains(&conversation) {
        return None;
    }
    Some(view.readable_groups.contains(&conversation))
}

/// The live stream of a Chat follows act visibility: its owner receives Chat
/// Events only while the Bot still lets them use it. Revoking access removes
/// the Chat from the stream, not from retained reads through `owned_chat`.
fn chat_stream_acl(_account: Id, event: &neha::record::Event, view: &Visibility) -> Option<bool> {
    if !view.readable_chats_known {
        return None;
    }
    let conversation = conversation_of_event(event, view)?;
    if view.known_groups.contains(&conversation) {
        if !view.readable_groups.contains(&conversation) {
            return Some(false);
        }
        if matches!(event.kind, EventKind::MessageAdded | EventKind::FileAdded) {
            return Some(true);
        }
    } else if !view.readable_chats.contains(&conversation) {
        return Some(false);
    }
    None
}

/// A Run's stream is the Chat's stream: its replies, steps, actions, and
/// replies name work the reader only follows while the Chat is readable.
/// The event carries the Run, and the projection maps it to that Chat.
fn run_stream_acl(_account: Id, event: &neha::record::Event, view: &Visibility) -> Option<bool> {
    if !view.readable_chats_known
        || matches!(
            event.kind,
            EventKind::QuestionDecided | EventKind::QuestionExpired
        )
    {
        return None;
    }
    let run = event
        .data
        .get("run")
        .and_then(Value::as_str)
        .and_then(|run| run.parse::<Id>().ok())?;
    (!view.readable_runs.contains(&run)).then_some(false)
}

fn question_terminal_conversation(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::QuestionDecided | EventKind::QuestionExpired
    ) {
        return None;
    }
    Some(
        conversation_of_event(event, view).is_some_and(|conversation| {
            if view.known_groups.contains(&conversation) {
                view.readable_groups.contains(&conversation)
            } else {
                view.readable_chats.contains(&conversation)
            }
        }),
    )
}

/// The invitation change belongs to the account's current role, not to the
/// author: a demoted Admin stops seeing it, including changes it made.
fn invitation_change_is_admin(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    (event.kind == EventKind::InvitationChanged).then_some(view.administers)
}

/// So does a package's installation, update, enablement, and report: their
/// payloads name the package's source, digest, contents, and skipped parts,
/// which only an Admin reads. Every Admin sees them, and a demoted Admin stops
/// seeing the ones it wrote.
fn package_change_is_admin(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    matches!(
        event.kind,
        EventKind::PluginInstalled
            | EventKind::PluginUpdated
            | EventKind::PluginEnabled
            | EventKind::PluginDisabled
            | EventKind::PluginReported
    )
    .then_some(view.administers)
}

/// Page content is read through its own ACL, not through the source Chat
/// or the Bot that authored it. A Page event names no Chat once it has been
/// saved, so the projection's readable Pages decide.
fn page_content_by_page_acl(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if !matches!(
        event.kind,
        EventKind::PageCreated
            | EventKind::PageSaved
            | EventKind::PageRenamed
            | EventKind::PageArchived
    ) {
        return None;
    }
    Some(
        event
            .data
            .get("page")
            .and_then(Value::as_str)
            .and_then(|page| page.parse::<Id>().ok())
            .is_some_and(|page| view.readable_pages.contains(&page)),
    )
}

/// A sharing change tells both the People who lost access and those who
/// gained it, so either side of the change admits it. The event carries no
/// Page title or content.
fn page_sharing_change(
    account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    if event.kind != EventKind::PageAccessChanged {
        return None;
    }
    let neha::record::Author::User(owner) = event.author else {
        return Some(false);
    };
    let previous = event
        .data
        .get("previous")
        .cloned()
        .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
    let access = event
        .data
        .get("access")
        .cloned()
        .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
    Some(
        owner == account
            || previous.is_some_and(|access| access.allows(owner, account))
            || access.is_some_and(|access| access.allows(owner, account)),
    )
}

/// A deletion reaches the owner and the readers the Page had when it was
/// deleted. A reader whose access ended earlier already dropped the Page
/// when that change arrived.
fn page_deletion_audience(
    account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    if event.kind != EventKind::PageDeleted {
        return None;
    }
    let neha::record::Author::User(owner) = event.author else {
        return Some(false);
    };
    let access = event
        .data
        .get("access")
        .cloned()
        .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
    let group = event
        .data
        .get("source_chat")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok());
    if matches!(access, Some(neha::record::PageAccess::Group))
        && group.is_some_and(|group| view.readable_groups.contains(&group))
    {
        return Some(true);
    }
    Some(owner == account || access.is_some_and(|access| access.allows(owner, account)))
}

fn page_transfer_audience(
    account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    if event.kind != EventKind::PageTransferred {
        return None;
    }
    let from = event
        .data
        .get("from")
        .and_then(Value::as_str)
        .and_then(|from| from.parse::<Id>().ok());
    let to = event
        .data
        .get("to")
        .and_then(Value::as_str)
        .and_then(|to| to.parse::<Id>().ok());
    let access = event
        .data
        .get("access")
        .cloned()
        .and_then(|value| serde_json::from_value::<neha::record::PageAccess>(value).ok());
    Some(
        to == Some(account)
            || from == Some(account)
            || from.is_some_and(|from| access.is_some_and(|access| access.allows(from, account))),
    )
}

fn author_sees_own_event(
    account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    matches!(event.author, neha::record::Author::User(author) if author == account).then_some(true)
}

fn acting_sees_own_event(
    account: Id,
    event: &neha::record::Event,
    _view: &Visibility,
) -> Option<bool> {
    (event.acting == Some(account)).then_some(true)
}

/// What the rest of the Space reads: the event kinds whose audience is the
/// whole Space, and the few whose payload carries the scope that decides.
fn kind_default_visibility(
    _account: Id,
    event: &neha::record::Event,
    view: &Visibility,
) -> Option<bool> {
    let administers = view.administers;
    Some(match event.kind {
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated => true,
        // Space Providers are every Member's; Personal Providers belong to
        // their owner alone (never broadcast to other Members or Admins).
        EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved => event.data.get("owner").is_none_or(Value::is_null),
        // The pending invitation belongs to the Space Owner and the Admins, so
        // only they learn that another Admin changed it.
        EventKind::InvitationChanged => administers,
        // A Space server is every member's; a personal one is its owner's.
        EventKind::McpServerAdded => {
            event.data.get("scope").and_then(Value::as_str) == Some("space")
        }
        // Only a Space server's change is every member's: the update payload
        // names no person, so the scope the writer recorded decides. A
        // personal credential's change records the User scope even on a Space
        // server, so attaching a credential never reveals who did it.
        EventKind::McpServerUpdated | EventKind::McpServerRemoved => {
            event.data.get("scope").and_then(Value::as_str) == Some("space")
        }
        // A Space skill is every member's; a Bot's is its owner's.
        EventKind::SkillAdded | EventKind::SkillUpdated => {
            event.data.get("library").and_then(Value::as_str) == Some("space")
        }
        EventKind::SkillRemoved => {
            event.data.get("library").and_then(Value::as_str) == Some("space")
        }
        // A removal carries only the package id, so every member may learn
        // that the package left and refresh what it offered. An installation
        // and an enabled/disabled change carry source, commit, and digest
        // metadata and stay the Admin's, as do the package events of a record
        // this rule does not name.
        EventKind::PluginRemoved => true,
        // Who may use a Bot is not a secret between its Users: every User of
        // the Space learns a sharing change, so a revoked User drops the Bot
        // and a newly allowed one lists it.
        EventKind::BotAccessChanged => true,
        EventKind::BotUpdated if event.data.get("picture").is_some() => {
            event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot))
        }
        // A User who may use a Bot needs its current name and Computer.
        EventKind::BotRenamed | EventKind::BotMoved => {
            event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{EventPage, StoreError};
    use neha::record::{Author, Event, EventDraft, PageAccess};
    use neha::seq::Seq;
    use serde_json::json;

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

    #[tokio::test]
    async fn a_poisoned_state_closes_page_visibility() {
        use crate::state::{FatalHandlers, SharedState, State};
        use std::sync::Arc;

        let state = SharedState::new(State::default(), Arc::new(FatalHandlers::default()));
        let poisoner = state.clone();
        std::thread::spawn(move || {
            let _guard = poisoner.write().expect("an unpoisoned state");
            panic!("poison the Hot state");
        })
        .join()
        .expect_err("the writer panicked while holding the lock");

        assert!(matches!(
            page_visibility(&state, Id::new(), &[], None),
            Err(StreamError::Closed)
        ));
    }

    /// The account every test reads as.
    fn reader() -> Id {
        Id::new()
    }

    /// A projection where the reader administers nothing and reads nothing.
    fn view() -> Visibility {
        Visibility {
            administers: false,
            usable_bots: HashSet::new(),
            owned_bots: HashSet::new(),
            readable_chats: HashSet::new(),
            readable_groups: HashSet::new(),
            posting_groups: HashSet::new(),
            known_groups: HashSet::new(),
            readable_runs: HashSet::new(),
            approval_conversations: HashMap::new(),
            run_conversations: HashMap::new(),
            run_subagent_titles: HashMap::new(),
            run_threads: HashMap::new(),
            approval_runs: HashMap::new(),
            readable_pages: HashSet::new(),
            task_groups: HashMap::new(),
            readable_boards: HashSet::new(),
            readable_chats_known: true,
        }
    }

    struct FakeBackend {
        pages: std::sync::Mutex<std::collections::VecDeque<EventPage>>,
        routing: Routing,
        fail_routing: bool,
        routing_calls: std::sync::atomic::AtomicUsize,
        after_routing: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl crate::store::ReadBackend for FakeBackend {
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

    fn fixture_routing(fixture: &Fixture) -> Routing {
        use crate::store::{ApprovalRouting, PageRouting, RunRouting, TaskRouting};

        let mut routing = Routing::default();
        for (run, view) in &fixture.state.runs {
            routing.runs.insert(
                *run,
                RunRouting {
                    chat: view.chat,
                    acting: view.acting,
                    message: view.message,
                    subagent_title: view.subagent_title.clone(),
                    thread_id: fixture
                        .state
                        .message(view.message, view.chat)
                        .and_then(|message| message.thread_id),
                },
            );
        }
        for approval in &fixture.state.approvals {
            routing.approvals.insert(
                approval.approval,
                ApprovalRouting {
                    chat: approval.chat,
                    run: approval.run,
                },
            );
        }
        for (task, view) in &fixture.state.tasks {
            routing
                .tasks
                .insert(*task, TaskRouting { group: view.group });
        }
        for (page, record) in &fixture.state.pages {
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
        routing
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
            routing_calls: std::sync::atomic::AtomicUsize::new(0),
            after_routing: std::sync::Mutex::new(after_routing),
        });
        (StoreReader::from_backend(backend.clone()), backend)
    }

    async fn captured_events(
        state: &SharedState,
        reader: &StoreReader,
        account: Id,
        capabilities: &HashSet<String>,
    ) -> (Seq, Vec<Event>) {
        let (out, mut frames) = mpsc::channel(64);
        let cursor = catch_up_with_state(
            reader,
            &out,
            Seq::ZERO,
            Some(256),
            account,
            capabilities,
            state,
        )
        .await
        .unwrap();
        drop(out);
        let mut events = Vec::new();
        while let Ok(ServerFrame::Snapshot { events: page, .. }) = frames.try_recv() {
            events.extend(page);
        }
        (cursor, events)
    }

    #[test]
    fn recovery_observes_the_cursor_window_and_expiry_capability() {
        let last = Seq::from_i64(5000).unwrap();
        let capable = HashSet::from([CURSOR_EXPIRY_CAPABILITY.to_owned()]);
        let legacy = HashSet::new();

        assert_eq!(
            recovery(Seq::from_i64(5001).unwrap(), last, &capable),
            Recovery::Tail(last)
        );
        assert_eq!(recovery(last, last, &capable), Recovery::History);
        assert_eq!(
            recovery(Seq::from_i64(3000).unwrap(), last, &capable),
            Recovery::History
        );
        assert_eq!(
            recovery(Seq::from_i64(2999).unwrap(), last, &capable),
            Recovery::Expired
        );
        assert_eq!(
            recovery(Seq::from_i64(2999).unwrap(), last, &legacy),
            Recovery::Tail(last)
        );
    }

    #[test]
    fn run_access_names_no_client_even_its_acting_user() {
        // The reader acts for the Run and may read it, so every later rule
        // would admit the event: only the first rule keeps it out.
        let account = reader();
        let run = Id::new();
        let mut event = event(
            EventKind::RunAccess,
            Author::Bot(Id::new()),
            json!({"run": run, "file": "a.txt"}),
        );
        event.acting = Some(account);
        let mut view = view();
        view.readable_runs.insert(run);
        assert!(!visible_to(account, &event, &view));
    }

    #[test]
    fn a_question_decision_reads_its_conversation_not_the_run_acl() {
        // The Run is not among the reader's readable Runs, but the Question
        // belongs to a Chat the reader owns: the terminal Question event
        // follows the Chat, not the Run.
        let account = reader();
        let chat = Id::new();
        let mut view = view();
        view.readable_chats.insert(chat);
        let event = event(
            EventKind::QuestionDecided,
            Author::Bot(Id::new()),
            json!({"question": Id::new(), "run": Id::new(), "chat": chat}),
        );
        assert!(visible_to(account, &event, &view));
    }

    #[test]
    fn a_group_audience_approval_names_the_subagent_that_asked() {
        // The reader is a Group member who is not the acting User: the bounded
        // Card names the Subagent whose Run asks, so the member can place the
        // source inside the Thread without the acting User's private details.
        let account = reader();
        let group = Id::new();
        let acting = Id::new();
        let mut view = view();
        view.known_groups.insert(group);
        view.readable_groups.insert(group);
        view.posting_groups.insert(group);
        let run = Id::new();
        let thread = Id::new();
        view.run_subagent_titles.insert(run, "Research".to_owned());
        view.run_threads.insert(run, Some(thread));
        let approval = Id::new();
        view.approval_runs.insert(approval, run);
        let mut event = event(
            EventKind::ApprovalRequested,
            Author::Bot(Id::new()),
            json!({
                "approval": approval,
                "run": run,
                "bot": Id::new(),
                "computer": Id::new(),
                "chat": group,
                "acting": acting,
                "action": Id::new(),
                "tool": "shell",
                "summary": "list the folder",
                "reason": "first_use_local",
                "cautions": [],
            }),
        );
        event.acting = Some(acting);
        let shown = event_for_account(account, event, &view, &HashSet::new())
            .expect("a Group member reads the audience Approval");
        assert_eq!(shown.data["subagent_title"], json!("Research"));
        assert_eq!(shown.data["thread"], json!(thread));
        assert_eq!(shown.data["conversation"], json!(group));
        // The private action details stay out of the member's copy.
        assert!(shown.data.get("chat").is_none());
    }

    #[test]
    fn an_expired_group_approval_reaches_members_as_terminal_and_redacted() {
        let account = reader();
        let group = Id::new();
        let run = Id::new();
        let approval = Id::new();
        let mut view = view();
        view.known_groups.insert(group);
        view.readable_groups.insert(group);
        view.approval_conversations.insert(approval, group);
        view.approval_runs.insert(approval, run);
        let event = event(
            EventKind::ApprovalExpired,
            Author::Bot(Id::new()),
            json!({
                "approval": approval,
                "run": run,
                "arguments": {"command": "private"},
            }),
        );
        assert!(visible_to(account, &event, &view));
        let shown = event_for_account(
            account,
            event,
            &view,
            &HashSet::from([neha::surface::EXPIRY_CAPABILITY.to_owned()]),
        )
        .expect("a Group member reads the expiry");
        assert_eq!(shown.data["conversation"], json!(group));
        assert_eq!(shown.data["expired"], json!(true));
        assert_eq!(shown.data["can_answer"], json!(false));
        assert!(shown.data.get("arguments").is_none());
    }

    #[test]
    fn sparse_visibility_carries_the_subagent_source() {
        let mut fixture = fixture();
        fixture
            .state
            .runs
            .get_mut(&fixture.group_run)
            .unwrap()
            .subagent_title = Some("Research".to_owned());
        let event = event(
            EventKind::ApprovalRequested,
            Author::Bot(fixture.bot),
            json!({
                "approval": fixture.approval,
                "run": fixture.group_run,
                "bot": fixture.bot,
                "chat": fixture.group,
            }),
        );
        let view = sparse_visibility(&fixture.state, fixture.member, &event, None);
        assert_eq!(
            view.run_subagent_titles
                .get(&fixture.group_run)
                .map(String::as_str),
            Some("Research")
        );
        assert_eq!(
            view.approval_runs.get(&fixture.approval).copied(),
            Some(fixture.group_run)
        );
        assert!(view.run_threads.contains_key(&fixture.group_run));
    }

    #[test]
    fn an_old_board_deletion_reaches_its_author_and_admins() {
        // A record from before the deletion carried its audience names no
        // owner: only the Admin and the User who deleted it learn of it.
        let account = reader();
        let board = Id::new();
        let by_reader = event(
            EventKind::BoardDeleted,
            Author::User(account),
            json!({"board": board}),
        );
        assert!(visible_to(account, &by_reader, &view()));
        let by_someone_else = event(
            EventKind::BoardDeleted,
            Author::User(Id::new()),
            json!({"board": board}),
        );
        assert!(!visible_to(account, &by_someone_else, &view()));
        let mut admin = view();
        admin.administers = true;
        assert!(visible_to(account, &by_someone_else, &admin));
    }

    #[test]
    fn a_group_creation_reaches_only_its_author() {
        // The reader belongs to the Group and may read it, so a rule that
        // admitted members would pass: only the author rule keeps it out.
        let account = reader();
        let group = Id::new();
        let mut view = view();
        view.known_groups.insert(group);
        view.readable_groups.insert(group);
        let theirs = event(
            EventKind::GroupCreated,
            Author::User(Id::new()),
            json!({"group": group}),
        );
        assert!(!visible_to(account, &theirs, &view));
        let mine = event(
            EventKind::GroupCreated,
            Author::User(account),
            json!({"group": group}),
        );
        assert!(visible_to(account, &mine, &view));
    }

    #[test]
    fn a_page_sharing_change_reaches_both_sides_of_the_change() {
        let account = reader();
        let owner = Id::new();
        let page = Id::new();
        let mut view = view();
        view.readable_pages.insert(page);
        // The reader gains access: the new access admits them.
        let gained = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            json!({"page": page, "previous": PageAccess::OwnerOnly, "access": PageAccess::Space}),
        );
        assert!(visible_to(account, &gained, &view));
        // The reader loses it: the previous access still admits them.
        let lost = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            json!({"page": page, "previous": PageAccess::Space, "access": PageAccess::Group}),
        );
        assert!(visible_to(account, &lost, &view));
    }

    #[test]
    fn a_revoked_bot_hides_its_memory_from_its_users() {
        // The Bot wrote it for the reader (the acting rule would admit it),
        // but the Bot restriction runs first: a revoked Bot hides its memory
        // even from the User it acted for.
        let account = reader();
        let bot = Id::new();
        let chat = Id::new();
        let mut event = event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({"bot": bot, "memory": Id::new(), "chat": chat}),
        );
        event.acting = Some(account);
        // The Bot restriction runs before the Chat ACL and the acting rule.
        let mut revoked = view();
        revoked.readable_chats.insert(chat);
        assert!(!visible_to(account, &event, &revoked));
        let mut usable = view();
        usable.readable_chats.insert(chat);
        usable.usable_bots.insert(bot);
        assert!(visible_to(account, &event, &usable));
    }

    #[test]
    fn a_plugin_change_reaches_only_admins() {
        let account = reader();
        let event = event(
            EventKind::PluginInstalled,
            Author::User(account),
            json!({"package": "demo"}),
        );
        assert!(!visible_to(account, &event, &view()));
        let mut admin = view();
        admin.administers = true;
        assert!(visible_to(account, &event, &admin));
    }

    #[test]
    fn a_space_event_reaches_every_member_and_a_personal_one_does_not() {
        let account = reader();
        let space = event(
            EventKind::McpServerAdded,
            Author::User(Id::new()),
            json!({"scope": "space"}),
        );
        assert!(visible_to(account, &space, &view()));
        let personal = event(
            EventKind::McpServerAdded,
            Author::User(Id::new()),
            json!({"scope": "user"}),
        );
        assert!(!visible_to(account, &personal, &view()));
    }

    #[test]
    fn provider_management_follows_the_readers_capability() {
        let admin = Id::new();
        let member = Id::new();
        let provider = Id::new();
        let model = Id::new();
        // A client that predates Provider management still knows the Model
        // metadata fields, so the `overrides` object reaches it.
        let baseline: HashSet<String> = [
            MODEL_METADATA_CAPABILITY.to_owned(),
            MODEL_METADATA_FIELDS_CAPABILITY.to_owned(),
        ]
        .into_iter()
        .collect();
        let capable: HashSet<String> = baseline
            .iter()
            .cloned()
            .chain([neha::surface::PROVIDER_MANAGEMENT_CAPABILITY.to_owned()])
            .collect();

        let models = json!([{
            "id": model,
            "name": "atlas",
            "context_limit": 128_000,
            "max_output": 8_192,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "thinking_levels": [],
            "overrides": {"enabled": false, "context_limit": 4_096},
        }]);
        for kind in [EventKind::ProviderAdded, EventKind::ProviderModelsUpdated] {
            let mut data = json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9/v1",
                "models": models.clone(),
                "default_model": model,
            });
            if kind == EventKind::ProviderModelsUpdated {
                data.as_object_mut().unwrap().remove("protocol");
                data.as_object_mut().unwrap().remove("base_url");
            }
            let projected =
                project_event(event(kind, Author::User(admin), data.clone()), &baseline);
            let overrides = &projected.data["models"][0]["overrides"];
            assert!(
                overrides.get("enabled").is_none(),
                "{kind:?} hides the enabled override from a reader without the capability"
            );
            assert_eq!(
                overrides["context_limit"],
                json!(4_096),
                "{kind:?} keeps the other overrides"
            );

            let projected = project_event(event(kind, Author::User(admin), data), &capable);
            assert_eq!(
                projected.data["models"][0]["overrides"]["enabled"],
                json!(false),
                "{kind:?} delivers the enabled override to a capable reader"
            );
        }

        // A Space Provider edit is every member's, and only a reader that
        // named the capability receives it.
        let space = event(
            EventKind::ProviderUpdated,
            Author::User(admin),
            json!({"provider": provider, "name": "Atlas", "enabled": false}),
        );
        assert!(!admits(&baseline, EventKind::ProviderUpdated));
        assert!(admits(&capable, EventKind::ProviderUpdated));
        let view = view();
        assert!(
            event_for_account(member, space.clone(), &view, &baseline).is_none(),
            "an older reader never receives a Provider edit"
        );
        let delivered = event_for_account(member, space, &view, &capable)
            .expect("every member reads a Space Provider edit");
        assert_eq!(delivered.data["name"], json!("Atlas"));
        assert_eq!(delivered.data["enabled"], json!(false));

        // A Personal Provider edit stays with its owner.
        let personal = event(
            EventKind::ProviderUpdated,
            Author::User(admin),
            json!({"provider": provider, "owner": admin, "enabled": false}),
        );
        assert!(
            event_for_account(member, personal.clone(), &view, &capable).is_none(),
            "another member never learns a Personal Provider edit"
        );
        assert!(
            event_for_account(admin, personal, &view, &capable).is_some(),
            "the owner reads their Personal Provider edit"
        );
    }

    struct Fixture {
        state: State,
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
        page: Id,
        task: Id,
        board: Id,
    }

    fn fixture() -> Fixture {
        use crate::state::{
            ApprovalView, BoardView, BotView, ChatView, GroupView, PageRecord, QuestionView,
            RunView, TaskView, UserView,
        };

        let owner = Id::new();
        let admin = Id::new();
        let member = Id::new();
        let stranger = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let public_group = Id::new();
        let run = Id::new();
        let group_run = Id::new();
        let approval = Id::new();
        let question = Id::new();
        let page = Id::new();
        let task = Id::new();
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
        let run_view: RunView = serde_json::from_value(json!({
            "id": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "command": Id::new(),
            "message": Id::new(),
            "seq": Seq::from_i64(1).unwrap(),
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
        state.runs.insert(run, run_view);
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
        state.approvals.push(approval_view);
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
        state.pages.insert(page, page_record);
        state.rebuild_page_acls();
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
        state.tasks.insert(task, task_view);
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
            state,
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
            page,
            task,
            board,
        }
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
            EventKind::ComputerCreated,
            EventKind::ComputerUpdated,
            EventKind::ComputerRenamed,
            EventKind::ComputerDeleted,
            EventKind::ChatCreated,
            EventKind::GroupCreated,
            EventKind::GroupMemberAdded,
            EventKind::GroupMemberRemoved,
            EventKind::GroupDeleted,
            EventKind::GroupGrantSet,
            EventKind::GroupGrantRevoked,
            EventKind::GroupBotSubscriptionSet,
            EventKind::GroupStateChanged,
            EventKind::GroupBoardSet,
            EventKind::GroupCanvasSaved,
            EventKind::TaskCreated,
            EventKind::TaskUpdated,
            EventKind::TaskStateChanged,
            EventKind::BoardCreated,
            EventKind::BoardUpdated,
            EventKind::BoardDeleted,
            EventKind::MessageAdded,
            EventKind::FileAdded,
            EventKind::PageCreated,
            EventKind::PageSaved,
            EventKind::PageRenamed,
            EventKind::PageAccessChanged,
            EventKind::PageDeleted,
            EventKind::PageTransferred,
            EventKind::PageArchived,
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
            EventKind::VaultRequested,
            EventKind::VaultSaved,
            EventKind::VaultAnswered,
            EventKind::VaultDeclined,
            EventKind::CredentialExpired,
            EventKind::VaultRemoved,
            EventKind::VaultUsed,
            EventKind::VaultUpdated,
            EventKind::ScreenControl,
            EventKind::RunWaiting,
            EventKind::RunResumed,
            EventKind::QuestionRequested,
            EventKind::QuestionDecided,
            EventKind::QuestionExpired,
            EventKind::StandingWorkAdded,
            EventKind::StandingWorkUpdated,
            EventKind::StandingWorkRemoved,
            EventKind::StandingWorkFired,
            EventKind::StandingWorkFingerprint,
            EventKind::StandingWorkAutoPaused,
            EventKind::StandingWorkStopped,
            EventKind::NotificationMuted,
            EventKind::UserInFlightMode,
            EventKind::UserApprovalMode,
            EventKind::UserPrimaryBotSet,
        ]
    }

    fn all_capabilities() -> HashSet<String> {
        [
            neha::surface::MEMORY_CAPABILITY,
            neha::surface::COMPACTION_CAPABILITY,
            neha::surface::PLAN_CAPABILITY,
            neha::surface::PACKAGE_REPORT_CAPABILITY,
            neha::surface::VAULT_CAPABILITY,
            neha::surface::VAULT_UPDATE_CAPABILITY,
            neha::surface::SCREEN_CAPABILITY,
            neha::surface::PAGE_CAPABILITY,
            neha::surface::QUESTION_CAPABILITY,
            neha::surface::NOTIFICATION_MUTE_CAPABILITY,
            neha::surface::IN_FLIGHT_MODE_CAPABILITY,
            neha::surface::APPROVAL_MODE_CAPABILITY,
            neha::surface::PRIMARY_BOT_CAPABILITY,
            neha::surface::EXPIRY_CAPABILITY,
            neha::surface::STANDING_WORK_CAPABILITY,
            neha::surface::THINKING_CAPABILITY,
            neha::surface::BOT_PICTURE_CAPABILITY,
            neha::surface::BOT_PICTURE_UPDATE_CAPABILITY,
            neha::surface::BOT_MANAGEMENT_CAPABILITY,
            neha::surface::BOT_RESPONSE_CAPABILITY,
            neha::surface::MODEL_METADATA_CAPABILITY,
            neha::surface::MODEL_METADATA_FIELDS_CAPABILITY,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn sparse_visibility_and_candidate_audience_match_the_full_oracle_for_every_kind() {
        assert_eq!(every_event_kind(), EventKind::ALL);
        let fixture = fixture();
        let accounts = [
            fixture.owner,
            fixture.admin,
            fixture.member,
            fixture.stranger,
        ];
        let capability_sets = [HashSet::new(), all_capabilities()];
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
            for kind in every_event_kind() {
                for (author, acting) in [
                    (Author::User(fixture.owner), Some(fixture.member)),
                    (Author::Bot(fixture.bot), Some(fixture.stranger)),
                    (Author::User(fixture.stranger), None),
                ] {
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
                    event.acting = acting;
                    let candidates =
                        super::super::super::fanout::candidate_accounts(&event, &fixture.state);
                    for account in accounts {
                        let full = full_visibility(&fixture.state, account);
                        let sparse = sparse_visibility(&fixture.state, account, &event, None);
                        assert_eq!(
                            visible_to(account, &event, &full),
                            visible_to(account, &event, &sparse),
                            "visibility differs for {kind:?}, account {account}"
                        );
                        for capabilities in &capability_sets {
                            let expected =
                                event_for_account(account, event.clone(), &full, capabilities);
                            let actual =
                                event_for_account(account, event.clone(), &sparse, capabilities);
                            assert_eq!(
                                actual, expected,
                                "projection differs for {kind:?}, account {account}"
                            );
                            if expected.is_some() {
                                assert!(
                                    candidates
                                        .as_ref()
                                        .is_none_or(|accounts| accounts.contains(&account)),
                                    "candidate audience misses {kind:?} for account {account}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn catch_up_page_visibility_matches_the_full_oracle_for_every_kind() {
        use crate::state::MessageView;

        let mut fixture = fixture();
        let run = fixture.state.runs.get_mut(&fixture.group_run).unwrap();
        run.subagent_title = Some("Research".to_owned());
        let thread = Id::new();
        fixture.state.messages.push(MessageView {
            id: run.message,
            chat: run.chat,
            author: Author::User(fixture.member),
            acting: None,
            text: "start".to_owned(),
            file: None,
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

            app_context: Vec::new(),
        });
        let routing = fixture_routing(&fixture);
        let state = crate::state::SharedState::from_state(fixture.state.clone());
        let accounts = [
            fixture.owner,
            fixture.admin,
            fixture.member,
            fixture.stranger,
        ];
        let capability_sets = [HashSet::new(), all_capabilities()];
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
                    for capabilities in &capability_sets {
                        let expected = events
                            .iter()
                            .filter_map(|event| {
                                event_for_account(account, event.clone(), &full, capabilities)
                            })
                            .collect::<Vec<_>>();
                        let (reader, backend) =
                            routed_reader(events.clone(), routing.clone(), false);
                        let (cursor, actual) =
                            captured_events(&state, &reader, account, capabilities).await;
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
    }

    #[tokio::test]
    async fn catch_up_skips_deleted_resources_without_losing_the_cursor() {
        let mut fixture = fixture();
        fixture.state.runs.clear();
        fixture.state.approvals.clear();
        fixture.state.tasks.clear();
        fixture.state.pages.clear();
        fixture.state.page_acls.clear();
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
                json!({"page": fixture.page, "access": PageAccess::OwnerOnly}),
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
        let state = crate::state::SharedState::from_state(fixture.state);
        let (cursor, actual) =
            captured_events(&state, &reader, fixture.member, &all_capabilities()).await;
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
        fixture
            .state
            .pages
            .get_mut(&fixture.page)
            .unwrap()
            .view
            .access = PageAccess::People {
            users: vec![fixture.admin],
        };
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
        let full = full_visibility(&fixture.state, fixture.admin);
        let expected = events
            .iter()
            .filter(|event| event.kind != EventKind::PageSaved)
            .filter_map(|event| {
                event_for_account(fixture.admin, event.clone(), &full, &all_capabilities())
            })
            .collect::<Vec<_>>();
        assert_eq!(expected.len(), events.len() - 1, "{expected:?}");

        let mut hot = fixture.state.clone();
        hot.runs.clear();
        hot.approvals.clear();
        hot.tasks.clear();
        hot.pages.clear();
        hot.page_acls.clear();
        let state = crate::state::SharedState::from_state(hot);
        let (reader, backend) = routed_reader(events, fixture_routing(&fixture), false);
        let (cursor, actual) =
            captured_events(&state, &reader, fixture.admin, &all_capabilities()).await;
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
        let routing = fixture_routing(&fixture);
        let state = crate::state::SharedState::from_state(fixture.state);
        let hook_state = state.clone();
        let after_routing = Box::new(move || {
            let mut state = hook_state.write().unwrap();
            state.runs.remove(&run);
            state.approvals.retain(|known| known.approval != approval);
            state.tasks.remove(&task);
            state.pages.remove(&page);
            state.page_acls.remove(&page);
        });
        let (reader, backend) = routed_reader_after(events, routing, false, Some(after_routing));
        let (cursor, actual) =
            captured_events(&state, &reader, fixture.member, &all_capabilities()).await;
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
        fixture.state.pages.get_mut(&page).unwrap().view.access =
            PageAccess::People { users: vec![admin] };
        fixture.state.page_acls.get_mut(&page).unwrap().access =
            PageAccess::People { users: vec![admin] };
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
                    "access": PageAccess::People { users: vec![admin] },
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
        let routing = fixture_routing(&fixture);
        fixture.state.bots.remove(&bot);
        fixture.state.users.remove(&admin);
        fixture
            .state
            .groups
            .get_mut(&group)
            .unwrap()
            .members
            .retain(|member| member.member != neha::record::GroupMemberRef::User { id: admin });
        fixture.state.pages.remove(&page);
        fixture.state.page_acls.remove(&page);
        let state = crate::state::SharedState::from_state(fixture.state);
        let (reader, _) = routed_reader(events, routing, false);
        let (cursor, actual) = captured_events(&state, &reader, admin, &all_capabilities()).await;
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
        let state = crate::state::SharedState::from_state(fixture.state);
        let (out, mut frames) = mpsc::channel(8);
        let result = catch_up_with_state(
            &reader,
            &out,
            Seq::ZERO,
            Some(256),
            fixture.admin,
            &all_capabilities(),
            &state,
        )
        .await;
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
            let state = crate::state::SharedState::from_state(state);
            let (reader, _) = routed_reader(group_events.clone(), Routing::default(), false);
            let (_, actual) =
                captured_events(&state, &reader, fixture.admin, &all_capabilities()).await;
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
                    "previous": PageAccess::People { users: vec![fixture.member] },
                    "access": PageAccess::OwnerOnly,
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
        let stale_routing = fixture_routing(&fixture);
        for revoked in [false, true] {
            let mut state = fixture.state.clone();
            if revoked {
                state.pages.get_mut(&fixture.page).unwrap().view.access = PageAccess::OwnerOnly;
                state.page_acls.get_mut(&fixture.page).unwrap().access = PageAccess::OwnerOnly;
            }
            let state = crate::state::SharedState::from_state(state);
            let (reader, backend) =
                routed_reader(page_events.clone(), stale_routing.clone(), false);
            let (_, actual) =
                captured_events(&state, &reader, fixture.member, &all_capabilities()).await;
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
                0,
                "Page-only catch-up authorizes from Hot ACLs without a SQL route"
            );
        }
    }

    #[test]
    fn page_change_candidates_include_both_sides_of_the_audience() {
        let fixture = fixture();
        let changed = event(
            EventKind::PageAccessChanged,
            Author::User(fixture.owner),
            json!({
                "page": fixture.page,
                "previous": PageAccess::People { users: vec![fixture.stranger] },
                "access": PageAccess::People { users: vec![fixture.member] },
            }),
        );
        let candidates = super::super::super::fanout::candidate_accounts(&changed, &fixture.state)
            .expect("a People audience is bounded");
        assert!(candidates.contains(&fixture.owner));
        assert!(candidates.contains(&fixture.stranger));
        assert!(candidates.contains(&fixture.member));

        let deleted = event(
            EventKind::PageDeleted,
            Author::User(fixture.owner),
            json!({
                "page": Id::new(),
                "access": PageAccess::Space,
            }),
        );
        assert!(
            super::super::super::fanout::candidate_accounts(&deleted, &fixture.state).is_none()
        );

        let transferred = event(
            EventKind::PageTransferred,
            Author::User(fixture.stranger),
            json!({
                "page": fixture.page,
                "from": fixture.stranger,
                "to": fixture.admin,
                "access": PageAccess::People { users: vec![fixture.member] },
            }),
        );
        let candidates =
            super::super::super::fanout::candidate_accounts(&transferred, &fixture.state)
                .expect("a People audience is bounded");
        assert!(candidates.contains(&fixture.stranger));
        assert!(candidates.contains(&fixture.admin));
        assert!(candidates.contains(&fixture.member));

        let public_grant = event(
            EventKind::GroupGrantRevoked,
            Author::User(fixture.member),
            json!({
                "group": fixture.group,
                "principal": {"kind": "everyone"},
            }),
        );
        assert!(
            super::super::super::fanout::candidate_accounts(&public_grant, &fixture.state)
                .is_none()
        );

        let public_deletion = event(
            EventKind::GroupDeleted,
            Author::User(fixture.member),
            json!({
                "group": fixture.public_group,
                "members": [],
                "was_public": true,
            }),
        );
        assert!(
            super::super::super::fanout::candidate_accounts(&public_deletion, &fixture.state)
                .is_none()
        );

        let board_deleted = event(
            EventKind::BoardDeleted,
            Author::User(fixture.admin),
            json!({
                "board": fixture.board,
                "owner": fixture.admin,
                "groups": [fixture.group],
            }),
        );
        let candidates =
            super::super::super::fanout::candidate_accounts(&board_deleted, &fixture.state)
                .expect("a private Group audience is bounded");
        assert!(candidates.contains(&fixture.member));
        assert!(!candidates.contains(&fixture.stranger));
    }

    #[test]
    fn a_queued_page_event_is_rechecked_against_the_hot_acl_at_dequeue() {
        let mut fixture = fixture();
        let saved = event(
            EventKind::PageSaved,
            Author::Bot(fixture.bot),
            json!({"page": fixture.page, "version": 2}),
        );
        let (sender, mut receiver) = mpsc::channel(1);
        sender
            .try_send(LiveItem::Event(Arc::new(saved.clone()), None))
            .expect("queue the event while the member may read the Page");

        // The body may be gone and the SQL route may still be stale; only the
        // current Hot ACL decides whether this queued content can be shown.
        fixture.state.pages.clear();
        assert!(
            sparse_visibility(&fixture.state, fixture.member, &saved, None)
                .readable_pages
                .contains(&fixture.page)
        );
        fixture
            .state
            .page_acls
            .get_mut(&fixture.page)
            .unwrap()
            .access = PageAccess::OwnerOnly;
        let LiveItem::Event(saved, _) = receiver.try_recv().unwrap() else {
            panic!("the queued item is an event");
        };
        let view = sparse_visibility(&fixture.state, fixture.member, &saved, None);
        assert!(!view.readable_pages.contains(&fixture.page));
        assert!(
            event_for_account(fixture.member, (*saved).clone(), &view, &all_capabilities())
                .is_none()
        );
    }

    #[test]
    fn private_and_missing_scope_candidates_are_bounded_conservatively() {
        let fixture = fixture();
        for kind in [
            EventKind::GroupGrantSet,
            EventKind::GroupGrantRevoked,
            EventKind::GroupStateChanged,
            EventKind::GroupBoardSet,
            EventKind::GroupCanvasSaved,
        ] {
            let event = event(
                kind,
                Author::User(fixture.admin),
                json!({
                    "group": fixture.group,
                    "principal": {"kind": "user", "id": fixture.member},
                }),
            );
            let candidates =
                super::super::super::fanout::candidate_accounts(&event, &fixture.state)
                    .expect("a private Group audience is bounded");
            assert!(candidates.contains(&fixture.owner), "{kind:?}");
            assert!(candidates.contains(&fixture.admin), "{kind:?}");
            assert!(candidates.contains(&fixture.member), "{kind:?}");
            assert!(!candidates.contains(&fixture.stranger), "{kind:?}");
        }

        let message = event(
            EventKind::MessageAdded,
            Author::User(fixture.admin),
            json!({"chat": fixture.group, "message": Id::new(), "text": "hello"}),
        );
        let candidates = super::super::super::fanout::candidate_accounts(&message, &fixture.state)
            .expect("a private Group message is bounded");
        assert!(candidates.contains(&fixture.member));
        assert!(!candidates.contains(&fixture.stranger));

        for (access, source_chat) in [
            (
                PageAccess::People {
                    users: vec![fixture.member],
                },
                Value::Null,
            ),
            (PageAccess::Group, json!(fixture.group)),
        ] {
            let deleted = event(
                EventKind::PageDeleted,
                Author::User(fixture.owner),
                json!({
                    "page": Id::new(),
                    "access": access,
                    "source_chat": source_chat,
                }),
            );
            let candidates =
                super::super::super::fanout::candidate_accounts(&deleted, &fixture.state)
                    .expect("a bounded Page deletion is not Space-wide");
            assert!(candidates.contains(&fixture.owner));
            assert!(candidates.contains(&fixture.member));
            assert!(!candidates.contains(&fixture.stranger));
        }

        let personal_mcp = event(
            EventKind::McpServerAdded,
            Author::User(fixture.admin),
            json!({"scope": "user", "user": fixture.admin}),
        );
        let candidates =
            super::super::super::fanout::candidate_accounts(&personal_mcp, &fixture.state)
                .expect("a personal MCP server is bounded");
        assert!(candidates.contains(&fixture.admin));
        assert!(!candidates.contains(&fixture.member));
        assert!(!candidates.contains(&fixture.stranger));

        let personal_skill = event(
            EventKind::SkillAdded,
            Author::User(fixture.admin),
            json!({"library": "bot", "bot": fixture.bot}),
        );
        let candidates =
            super::super::super::fanout::candidate_accounts(&personal_skill, &fixture.state)
                .expect("a Bot skill is bounded");
        assert!(candidates.contains(&fixture.owner));
        assert!(candidates.contains(&fixture.member));
        assert!(!candidates.contains(&fixture.stranger));

        let bot_principal = event(
            EventKind::GroupGrantSet,
            Author::User(fixture.admin),
            json!({
                "group": fixture.group,
                "principal": {"kind": "bot", "id": fixture.bot},
            }),
        );
        let candidates =
            super::super::super::fanout::candidate_accounts(&bot_principal, &fixture.state)
                .expect("a Bot principal is bounded");
        assert!(candidates.contains(&fixture.owner));
        assert!(!candidates.contains(&fixture.stranger));

        let missing = event(
            EventKind::MessageAdded,
            Author::User(fixture.admin),
            json!({"chat": Id::new(), "message": Id::new(), "text": "unknown"}),
        );
        assert!(
            super::super::super::fanout::candidate_accounts(&missing, &fixture.state).is_none()
        );
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn recovery_rechecks_session_before_any_snapshot() {
        use crate::store::AppendRequest;
        use crate::store::Projection as _;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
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
            crate::state::UserView {
                id: account.id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );
        let drafts = (0..300)
            .map(|_| {
                EventDraft::new(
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
        let capabilities = HashSet::new();
        let allows = || {
            let state = running.server.state.read().unwrap();
            full_visibility(&state, account.id)
        };
        let context = CatchUp {
            reader: &reader,
            out: &out,
            server: &running.server,
            session: &session,
            limit: Some(256),
            account: account.id,
            capabilities: &capabilities,
            visibility: VisibilitySource::Hook(&allows),
        };
        crate::server::test_support::revoke_session(&running, session.id, false).await;

        // The first cursor exercises overflow recovery; the second exercises
        // the gap recovery used by an out-of-order Skipped item.
        for cursor in [Seq::ZERO, Seq::from_i64(last.as_i64() - 2).unwrap()] {
            assert!(matches!(
                recover_at(&context, last, cursor).await,
                Err(StreamError::Closed)
            ));
            assert!(frames.try_recv().is_err());
        }
        running.shutdown().await;
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn overflow_recovery_drains_stale_items_before_one_record_recovery() {
        use crate::store::AppendRequest;
        use neha::record::EventDraft;
        use neha::surface::ServerFrame;
        use serde_json::json;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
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
            crate::state::UserView {
                id: account.id,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );

        let connection = super::super::super::fanout::ConnectionId::new();
        running.server.fanout.register(
            connection,
            account.id,
            session.id,
            Arc::new(HashSet::new()),
        );
        let queue = running
            .server
            .fanout
            .subscribe(connection, Arc::new(HashSet::new()))
            .unwrap();
        let (out, mut frames) = mpsc::channel(1_024);
        let (live_reached, live_release) = pause_live_for_test(account.id);
        let forwarder = spawn_forwarder(
            queue,
            Arc::clone(&running.server),
            out,
            SubscriptionRequest {
                cursor: None,
                tail: true,
                limit: Some(256),
            },
            (account.id, session.clone()),
            HashSet::new(),
        );
        tokio::time::timeout(Duration::from_secs(5), live_reached.notified())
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

        let (recovery_reached, recovery_release) = pause_recovery_for_test(account.id);
        live_release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), recovery_reached.notified())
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
        recovery_release.notify_one();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame = frames.recv().await.expect("the subscription send closed");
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
    }
}
