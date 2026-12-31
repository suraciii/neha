//! Group/Board Thread archive event data.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

/// Who archived a Thread or restored it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ThreadArchiveSource {
    /// A User archived or restored the Thread by hand.
    Manual,
    /// A later automatic archive sweep archived the Thread.
    Auto,
}

/// The data of `neha.thread.archived`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ThreadArchived {
    /// The Group or standalone Board that holds the Thread.
    pub chat: Id,
    /// The Thread's root Message.
    pub thread: Id,
    /// True for archival and false for restoration.
    pub archived: bool,
    /// What triggered the change; absent on records written before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<ThreadArchiveSource>,
}
