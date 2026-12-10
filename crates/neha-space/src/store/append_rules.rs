//! The append orchestration both SQL record backends share.
//!
//! A backend owns its transaction, dialect, and row types. The rules that
//! decide whether a request is appendable, how its drafts become events, which
//! results a replay returns, how a confirmation is stored, and which Runs a
//! finished batch cleans up are backend-neutral and live here once.

use neha::record::{Event, EventDraft, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::Value;

use super::{AppendRequest, StoreError};

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

/// Rejects an empty or undecodable command before the transaction opens.
pub(crate) fn validate(request: &AppendRequest) -> Result<(), StoreError> {
    if request.events.is_empty() {
        return Err(StoreError::EmptyCommand);
    }
    for draft in &request.events {
        match draft.validate() {
            Ok(()) => {}
            Err(neha::record::EventDataError::Version(_)) => {
                return Err(StoreError::UpgradeRequired {
                    kind: draft.kind.as_str().to_owned(),
                });
            }
            Err(error) => return Err(StoreError::InvalidEvent(error.to_string())),
        }
    }
    Ok(())
}

/// Builds the events one append writes, starting after `last`.
pub(crate) fn event_batch(
    request: &AppendRequest,
    last: i64,
    at: Timestamp,
) -> Result<Vec<Event>, StoreError> {
    let mut events = Vec::with_capacity(request.events.len());
    for (index, draft) in request.events.iter().enumerate() {
        let seq =
            Seq::from_i64(last + index as i64 + 1).ok_or_else(|| corrupt("sequence exhausted"))?;
        events.push(Event {
            seq,
            kind: draft.kind,
            version: draft.version,
            at,
            author: draft.author,
            acting: draft.acting,
            command: Some(request.command),
            data: draft.data.clone(),
        });
    }
    Ok(events)
}

/// The Runs whose continuations a finished batch removes.
pub(crate) fn finished_runs(drafts: &[EventDraft]) -> Vec<String> {
    drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::RunFinished)
        .filter_map(|draft| {
            draft
                .data
                .get("run")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// Verifies a repeated command and returns the result it recorded before.
///
/// The caller supplies the row's stored fingerprint and result; the rule that a
/// differing fingerprint is an idempotency conflict and that a stored result is
/// JSON is shared.
pub(crate) fn replay_result(
    request: &AppendRequest,
    fingerprint: &str,
    stored: Option<&str>,
) -> Result<Option<Value>, StoreError> {
    if fingerprint != request.fingerprint {
        return Err(StoreError::IdempotencyConflict(request.command));
    }
    stored
        .map(|text| serde_json::from_str(text).map_err(|_| corrupt("command result")))
        .transpose()
}

/// Serializes the result a new command row stores.
pub(crate) fn stored_result(result: Option<&Value>) -> Result<Option<String>, StoreError> {
    result
        .map(|result| serde_json::to_string(result).map_err(|_| corrupt("command result")))
        .transpose()
}

/// Serializes the result an append confirms on an earlier command row.
pub(crate) fn confirmation_result(result: &Value) -> Result<String, StoreError> {
    serde_json::to_string(result).map_err(|_| corrupt("confirmed result"))
}

/// The cursor an append leaves in `meta`/`space_cursors`.
pub(crate) fn last_seq(events: &[Event]) -> Seq {
    events
        .last()
        .expect("an appended batch has at least one event")
        .seq
}
