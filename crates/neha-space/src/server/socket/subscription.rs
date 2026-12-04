//! Client event subscriptions, heartbeat frames, and cursor catch-up.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::EventKind;
use neha::surface::{
    BOT_MANAGEMENT_CAPABILITY, BOT_PICTURE_CAPABILITY, BOT_RESPONSE_CAPABILITY, MAX_FRAME_BYTES,
    MODEL_METADATA_CAPABILITY, MODEL_METADATA_FIELDS_CAPABILITY, ServerFrame, THINKING_CAPABILITY,
    VAULT_UPDATE_CAPABILITY,
};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::diagnostics::scrub_error;
use crate::store::StoreReader;

use super::{SpaceServer, send};

pub(super) const HEARTBEAT: Duration = Duration::from_secs(30);

pub(super) async fn send_heartbeat(
    server: &SpaceServer,
    account: Id,
    session: Id,
    out: &mpsc::Sender<ServerFrame>,
) -> Result<(), ()> {
    match server.session_is_live(account, session).await {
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

pub(crate) fn broadcast(server: &SpaceServer, events: &[neha::record::Event]) {
    for event in events {
        let _ = server.events.send(event.clone());
    }
}

pub(super) fn spawn_forwarder(
    mut receiver: broadcast::Receiver<neha::record::Event>,
    server: Arc<SpaceServer>,
    out: mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    (account, session): (Id, Id),
    capabilities: HashSet<String>,
) -> JoinHandle<()> {
    let capabilities = Arc::new(capabilities);
    tokio::spawn(async move {
        // The socket ends a removed session too; the forwarder checks on its
        // own so a lost end cannot leave events streaming to it.
        let mut revocations = server.revocations.subscribe();
        if !server
            .session_is_live(account, session)
            .await
            .unwrap_or(false)
        {
            return;
        }
        let reader = server.store.reader();
        let allows = || visibility(&server, account);
        let mut cursor = match catch_up(
            &reader,
            &out,
            cursor,
            limit,
            account,
            &capabilities,
            &allows,
        )
        .await
        {
            Ok(cursor) => cursor,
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
            Err(StreamError::Store | StreamError::Closed) => {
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
        loop {
            let received = tokio::select! {
                revoked = revocations.recv() => {
                    let removed = match revoked {
                        Ok(id) => id == session,
                        Err(broadcast::error::RecvError::Lagged(_)) => !server
                            .session_is_live(account, session)
                            .await
                            .unwrap_or(false),
                        Err(broadcast::error::RecvError::Closed) => false,
                    };
                    if removed {
                        return;
                    }
                    continue;
                }
                event = receiver.recv() => event,
            };
            match received {
                Ok(event) => {
                    if event.seq <= cursor {
                        continue;
                    }
                    if !server
                        .session_is_live(account, session)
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
                        match catch_up(
                            &reader,
                            &out,
                            cursor,
                            limit,
                            account,
                            &capabilities,
                            &|| visibility(&server, account),
                        )
                        .await
                        {
                            Ok(next) => cursor = next,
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
                    let view = visibility(&server, account);
                    let Some(event) = event_for_account(account, event, &view, &capabilities)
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
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    crate::metrics::install().ws_events_lagged();
                    let allows = || visibility(&server, account);
                    match catch_up(
                        &reader,
                        &out,
                        cursor,
                        limit,
                        account,
                        &capabilities,
                        &allows,
                    )
                    .await
                    {
                        Ok(next) => cursor = next,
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
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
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
    // The catalog-first metadata was added to Provider events after the base
    // vocabulary. A reader that did not name the capability still decodes the
    // shape it published; the current client reads these fields.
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
    let mut event = project_event(event, capabilities);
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
        EventKind::ApprovalRequested | EventKind::ApprovalDecided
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
        event.data = approval_audience_data(event.kind, &event.data, conversation, can_answer);
    }
    Some(event)
}

/// The Approval shape a Group reader other than the Acting User receives.
fn approval_audience_data(
    kind: EventKind,
    data: &Value,
    conversation: Id,
    can_answer: bool,
) -> Value {
    let field = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
    match kind {
        EventKind::ApprovalRequested => serde_json::json!({
            "approval": field("approval"),
            "conversation": conversation,
            "bot": field("bot"),
            "computer": field("computer"),
            "action": field("action"),
            "tool": field("tool"),
            "arguments": field("arguments"),
            "summary": field("summary"),
            "reason": field("reason"),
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
            "decided": field("allow"),
            "can_answer": false,
        }),
        _ => data.clone(),
    }
}

fn frame_fits(frame: &ServerFrame) -> bool {
    serde_json::to_vec(frame).is_ok_and(|bytes| bytes.len() + 4096 <= MAX_FRAME_BYTES)
}

/// Sends every recorded page that fits a frame, then returns the cursor.
pub(crate) async fn catch_up(
    reader: &StoreReader,
    out: &mpsc::Sender<ServerFrame>,
    cursor: neha::seq::Seq,
    limit: Option<usize>,
    account: Id,
    capabilities: &HashSet<String>,
    visibility: &(dyn Fn() -> Visibility + Send + Sync),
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
        // Read the access after the page, not before it: an event another
        // socket wrote while this read was in flight is judged by the access
        // that holds now, not by the one that held before the read.
        let view = visibility();
        if page.events.is_empty() {
            if page.next > cursor {
                cursor = page.next;
                continue;
            }
            if !sent {
                out.send(ServerFrame::Snapshot {
                    cursor,
                    events: Vec::new(),
                })
                .await
                .map_err(|_| StreamError::Closed)?;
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
        for event in page.events {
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
                view = visibility();
            }
            if let Some(event) = event_for_account(account, event, &view, capabilities) {
                events.push(event);
            }
        }
        if events.is_empty() {
            cursor = page_next;
            if full_page {
                continue;
            }
            if !sent {
                out.send(ServerFrame::Snapshot {
                    cursor,
                    events: Vec::new(),
                })
                .await
                .map_err(|_| StreamError::Closed)?;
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
        out.send(ServerFrame::Snapshot {
            cursor: next,
            events,
        })
        .await
        .map_err(|_| StreamError::Closed)?;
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
/// This milestone has no Groups: an event belongs to the User who wrote it, to
/// the User a Bot wrote it for, or to the Space itself. A Space-wide event is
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

/// Reads the visibility snapshot one account has now.
fn visibility(server: &SpaceServer, account: Id) -> Visibility {
    match server.state.lock() {
        Ok(state) => Visibility {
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
            readable_pages: state
                .pages
                .values()
                .filter(|page| state.reads_page(page.view.id, account).is_some())
                .map(|page| page.view.id)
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
        },
        Err(_) => Visibility {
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
            readable_pages: HashSet::new(),
            task_groups: HashMap::new(),
            readable_boards: HashSet::new(),
            readable_chats_known: false,
        },
    }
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

/// Whether one account may see an event, given what the projection lets it
/// read now.
pub(crate) fn visible_to(account: Id, event: &neha::record::Event, view: &Visibility) -> bool {
    use neha::record::EventKind;

    let administers = view.administers;
    // The file access a run pinned is the Computer's instruction, not a User's
    // event: it names the owner's machine paths and no client reads it. Keep it
    // out of every account's stream, including the acting User's.
    if event.kind == EventKind::RunAccess {
        return false;
    }
    if event.kind == EventKind::BotDeleted {
        return true;
    }
    if matches!(
        event.kind,
        EventKind::TaskCreated | EventKind::TaskUpdated | EventKind::TaskStateChanged
    ) {
        let task = event
            .data
            .get("task")
            .and_then(Value::as_str)
            .and_then(|task| task.parse::<Id>().ok());
        return task
            .and_then(|task| view.task_groups.get(&task))
            .is_some_and(|group| view.readable_groups.contains(group));
    }
    if event.kind == EventKind::GroupBoardSet {
        let group = event
            .data
            .get("group")
            .and_then(Value::as_str)
            .and_then(|group| group.parse::<Id>().ok());
        return group.is_some_and(|group| view.readable_groups.contains(&group));
    }
    if matches!(
        event.kind,
        EventKind::BoardCreated | EventKind::BoardUpdated | EventKind::BoardDeleted
    ) {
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
                return view.administers
                    || matches!(&event.author, neha::record::Author::User(author) if *author == account);
            };
            if owner == account.to_string() || view.administers {
                return true;
            }
            return event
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
                });
        }
        return board.is_some_and(|board| view.readable_boards.contains(&board));
    }
    if matches!(
        event.kind,
        EventKind::MemoryAdded
            | EventKind::MemoryAnswered
            | EventKind::RuleAdded
            | EventKind::SkillAdded
            | EventKind::SkillUpdated
    ) && let Some(bot) = event
        .data
        .get("bot")
        .and_then(Value::as_str)
        .and_then(|bot| bot.parse::<Id>().ok())
        && !view.usable_bots.contains(&bot)
    {
        return false;
    }
    if event.kind == EventKind::GroupDeleted {
        if event
            .data
            .get("was_public")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return true;
        }
        return event
            .data
            .get("members")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|member| member.parse::<Id>().ok() == Some(account))
            });
    }
    if matches!(
        event.kind,
        EventKind::GroupGrantSet | EventKind::GroupGrantRevoked
    ) {
        let Some(group) = event
            .data
            .get("group")
            .and_then(Value::as_str)
            .and_then(|group| group.parse::<Id>().ok())
        else {
            return false;
        };
        let principal = event.data.get("principal").and_then(|principal| {
            serde_json::from_value::<neha::record::GroupPrincipal>(principal.clone()).ok()
        });
        return match principal {
            Some(neha::record::GroupPrincipal::Everyone) => true,
            Some(neha::record::GroupPrincipal::User { id }) if id == account => true,
            _ => view.readable_groups.contains(&group),
        };
    }
    if event.kind == EventKind::GroupBotSubscriptionSet {
        let Some(group) = event
            .data
            .get("group")
            .and_then(Value::as_str)
            .and_then(|group| group.parse::<Id>().ok())
        else {
            return false;
        };
        return view.readable_groups.contains(&group);
    }
    if matches!(
        event.kind,
        EventKind::GroupCreated | EventKind::GroupMemberAdded | EventKind::GroupMemberRemoved
    ) {
        let Some(group) = event
            .data
            .get("group")
            .and_then(Value::as_str)
            .and_then(|group| group.parse::<Id>().ok())
        else {
            return false;
        };
        if event.kind == EventKind::GroupCreated {
            return matches!(event.author, neha::record::Author::User(id) if id == account);
        }
        let member = event.data.get("member").and_then(|member| {
            serde_json::from_value::<neha::record::GroupMemberRef>(member.clone()).ok()
        });
        return view.readable_groups.contains(&group)
            || matches!(member, Some(neha::record::GroupMemberRef::User { id }) if id == account);
    }
    if matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided
    ) && let Some(conversation) = conversation_of_event(event, view)
        && view.known_groups.contains(&conversation)
    {
        return view.readable_groups.contains(&conversation);
    }
    // The stream of a Chat belongs to the User who owns it, and only while the
    // Bot still lets them use it: revoking access takes the Chat, its messages,
    // and its Cards out of the record that User reads, not only out of its
    // commands. The projection keeps the Chat; the reader may not.
    if view.readable_chats_known
        && let Some(conversation) = conversation_of_event(event, view)
    {
        if view.known_groups.contains(&conversation) {
            if !view.readable_groups.contains(&conversation) {
                return false;
            }
            if matches!(event.kind, EventKind::MessageAdded | EventKind::FileAdded) {
                return true;
            }
        } else if !view.readable_chats.contains(&conversation) {
            return false;
        }
    }
    // A Run's stream is the Chat's stream: its replies, steps, actions, and
    // replies name work the reader only follows while the Chat is readable.
    // The event carries the Run, and the projection maps it to that Chat.
    if view.readable_chats_known
        && !matches!(
            event.kind,
            EventKind::QuestionDecided | EventKind::QuestionExpired
        )
        && let Some(run) = event
            .data
            .get("run")
            .and_then(Value::as_str)
            .and_then(|run| run.parse::<Id>().ok())
        && !view.readable_runs.contains(&run)
    {
        return false;
    }
    if matches!(
        event.kind,
        EventKind::QuestionDecided | EventKind::QuestionExpired
    ) {
        return conversation_of_event(event, view).is_some_and(|conversation| {
            if view.known_groups.contains(&conversation) {
                view.readable_groups.contains(&conversation)
            } else {
                view.readable_chats.contains(&conversation)
            }
        });
    }
    // The invitation change belongs to the account's current role, not to the
    // author: a demoted Admin stops seeing it, including changes it made.
    if event.kind == EventKind::InvitationChanged {
        return administers;
    }
    // So do a package's installation, update, enablement, and report: their payloads
    // name the package's source, digest, contents, and skipped parts, which
    // only an Admin reads. Every Admin sees them, and a demoted Admin stops
    // seeing the ones it wrote.
    if matches!(
        event.kind,
        EventKind::PluginInstalled
            | EventKind::PluginUpdated
            | EventKind::PluginEnabled
            | EventKind::PluginDisabled
            | EventKind::PluginReported
    ) {
        return administers;
    }
    // Page content is read through its own ACL, not through the source Chat
    // or the Bot that authored it. A Page event names no Chat once it has been
    // saved, so the projection's readable Pages decide.
    if matches!(
        event.kind,
        EventKind::PageCreated
            | EventKind::PageSaved
            | EventKind::PageRenamed
            | EventKind::PageArchived
    ) {
        return event
            .data
            .get("page")
            .and_then(Value::as_str)
            .and_then(|page| page.parse::<Id>().ok())
            .is_some_and(|page| view.readable_pages.contains(&page));
    }
    // A sharing change tells both the People who lost access and those who
    // gained it, so either side of the change admits it. The event carries no
    // Page title or content.
    if event.kind == EventKind::PageAccessChanged {
        let neha::record::Author::User(owner) = event.author else {
            return false;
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
        return owner == account
            || previous.is_some_and(|access| access.allows(owner, account))
            || access.is_some_and(|access| access.allows(owner, account));
    }
    // A deletion reaches the owner and the readers the Page had when it was
    // deleted. A reader whose access ended earlier already dropped the Page
    // when that change arrived.
    if event.kind == EventKind::PageDeleted {
        let neha::record::Author::User(owner) = event.author else {
            return false;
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
            return true;
        }
        return owner == account || access.is_some_and(|access| access.allows(owner, account));
    }
    if event.kind == EventKind::PageTransferred {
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
        return to == Some(account)
            || from == Some(account)
            || from.is_some_and(|from| access.is_some_and(|access| access.allows(from, account)));
    }
    if matches!(event.author, neha::record::Author::User(author) if author == account) {
        return true;
    }
    if event.acting == Some(account) {
        return true;
    }

    match event.kind {
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::ProviderAdded
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved => true,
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
        // A User who may use a Bot needs its current name and Computer.
        EventKind::BotRenamed | EventKind::BotMoved => {
            event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot))
        }
        _ => false,
    }
}
