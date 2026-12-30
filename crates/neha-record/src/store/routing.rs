//! Record pages and the projection routing rows one page needs to place
//! its events.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Event, PageAccess};
use neha::seq::Seq;

use super::StoreError;

/// The origin facts one `TaskCreated` event recorded for a Task.
///
/// The Task projection keeps no column for either field, so the event's JSON
/// payload stays the durable source across restarts. A record written before
/// the fields existed has no origin Message and no taint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskCreatedOrigin {
    /// The verified User Message the Task was created from, when it came from
    /// one.
    pub origin_message: Option<Id>,
    /// Whether the creating Run had read external content.
    pub external_taint: bool,
}

/// A page of the record and the cursor to continue from.
#[derive(Clone, Debug)]
pub struct EventPage {
    /// The events this version can apply, in order.
    pub events: Vec<Event>,
    /// The cursor after the page.
    pub next: Seq,
}

/// One physical record row. Unknown presentation kinds decode to `None` but
/// retain their sequence so recovery can still prove the record is contiguous.
#[derive(Clone, Debug)]
pub struct RawEvent {
    pub seq: Seq,
    pub event: Option<Event>,
}

/// A page that includes physical rows skipped by the normal event reader.
#[derive(Clone, Debug)]
pub struct RawEventPage {
    pub events: Vec<RawEvent>,
    pub next: Seq,
}

/// The resource identifiers one record page needs to route its events.
#[derive(Clone, Debug, Default)]
pub struct RoutingIds {
    /// Runs named by the page.
    pub runs: Vec<Id>,
    /// Approvals named by the page.
    pub approvals: Vec<Id>,
    /// Tasks named by the page.
    pub tasks: Vec<Id>,
    /// Pages named by the page.
    pub pages: Vec<Id>,
    /// Vault credential requests named by the page.
    pub vault_requests: Vec<Id>,
    /// Messages named by `MessageAdded` events in the page.
    pub messages: Vec<Id>,
}

impl RoutingIds {
    /// Returns whether no projection routing lookup is needed for this page.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
            && self.approvals.is_empty()
            && self.tasks.is_empty()
            && self.pages.is_empty()
            && self.vault_requests.is_empty()
            && self.messages.is_empty()
    }
}

/// The small projection row needed to place one Run in its Conversation.
#[derive(Clone, Debug)]
pub struct RunRouting {
    /// The Chat or Group that holds the Run.
    pub chat: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The Run's recorded Home Computer, when it named one.
    pub computer: Option<Id>,
    /// The Message that anchors the Run.
    pub message: Id,
    /// The title of the Subagent, when the Run is one.
    pub subagent_title: Option<String>,
    /// The Thread of the anchoring Message, when it has one.
    pub thread_id: Option<Id>,
}

/// The small projection row needed to place one Approval.
#[derive(Clone, Debug)]
pub struct ApprovalRouting {
    /// The Chat or Group that holds the Approval.
    pub chat: Id,
    /// The Run that waits for the Approval.
    pub run: Id,
    /// The User the Approval acts for.
    pub acting: Id,
    /// The Computer the Approval targets.
    pub computer: Id,
    /// The source Computer of a `transfer_file` Approval, when it has one.
    pub transfer_from: Option<Id>,
    /// Whether the Approval is a Space management ask.
    pub management: bool,
    /// The Bot whose action waits for the Approval.
    pub bot: Id,
}

/// The small projection row needed to place one Task.
#[derive(Clone, Debug)]
pub struct TaskRouting {
    /// The Group that holds the Task.
    pub group: Id,
}

/// The small projection row needed to judge one Page's current ACL.
#[derive(Clone, Debug)]
pub struct PageRouting {
    /// The User who owns the Page.
    pub owner: Id,
    /// The Page's current sharing rule.
    pub access: PageAccess,
    /// The Chat or Group the Page came from.
    pub chat: Id,
    /// Whether the Page is a read-only archive.
    pub read_only: bool,
}

/// The small projection row needed to route one Vault credential request.
#[derive(Clone, Debug)]
pub struct VaultRequestRouting {
    /// The Chat or Group that holds the request.
    pub chat: Id,
    /// The Run that waits for the request.
    pub run: Id,
    /// The User the Bot acts for.
    pub acting: Id,
}

/// The projection routing rows for one record page.
///
/// A missing identifier is absent from its map. Deleted resources therefore
/// remain readable as historical deletion notifications without inventing a
/// current ACL for them.
#[derive(Clone, Debug, Default)]
pub struct Routing {
    /// The requested Runs that still exist.
    pub runs: HashMap<Id, RunRouting>,
    /// The requested Approvals that still exist.
    pub approvals: HashMap<Id, ApprovalRouting>,
    /// The requested Tasks that still exist.
    pub tasks: HashMap<Id, TaskRouting>,
    /// The requested Pages that still exist.
    pub pages: HashMap<Id, PageRouting>,
    /// The requested Vault credential requests that still exist.
    pub vault_requests: HashMap<Id, VaultRequestRouting>,
    /// The Thread identifier of each requested Message that belongs to a Thread.
    pub message_threads: HashMap<Id, Id>,
}

impl RawEventPage {
    /// Validates physical sequence continuity and returns only events this
    /// build can decode. A missing authority row is therefore indistinguishable
    /// from a corrupt record gap and is rejected before projection replay.
    pub fn into_events(self, cursor: Seq) -> Result<Vec<Event>, StoreError> {
        let mut expected = Some(cursor.next().ok_or_else(|| {
            StoreError::Corrupt("the record sequence space is exhausted".to_owned())
        })?);
        let mut events = Vec::new();
        let mut last = None;
        for raw in self.events {
            let required = expected.ok_or_else(|| {
                StoreError::Corrupt("the record sequence space is exhausted".to_owned())
            })?;
            if raw.seq != required {
                return Err(StoreError::Corrupt(format!(
                    "the record has a sequence gap after {required:?}: found {}",
                    raw.seq
                )));
            }
            last = Some(raw.seq);
            expected = raw.seq.next();
            if let Some(event) = raw.event {
                events.push(event);
            }
        }
        if let Some(last) = last
            && self.next != last
        {
            return Err(StoreError::Corrupt(
                "the record page cursor does not match its last physical row".to_owned(),
            ));
        }
        Ok(events)
    }

    /// Validates a bounded replay page. Rows beyond the authoritative cursor
    /// are rejected before their events can reach State or projection writers.
    pub fn into_events_until(self, cursor: Seq, last: Seq) -> Result<Vec<Event>, StoreError> {
        if self.next > last {
            return Err(StoreError::Corrupt(format!(
                "the record contains events beyond last_seq {last:?}: found {}",
                self.next
            )));
        }
        self.into_events(cursor)
    }
}
