//! Batch-scoped cold state consumed by the event reducer.
//!
//! Hot [`crate::state::State`] keeps only bounded control data. Large
//! historical families a reducer validates against are read from a projection
//! snapshot for one batch, written into an overlay delta, and discarded with
//! the plan. The same types back a complete replay oracle when
//! [`crate::state::ReadSet::all`] permits every point read.

mod access;
mod log;
mod replay;
mod snapshot;
mod store;

pub use access::ColdAccess;
pub use log::{
    FileLog, HistoryChange, HistoryDelta, HistoryEntity, HistoryError, HistoryIter, HistoryKey,
    HistoryLog, HistoryOrder, HistoryProjectionChange, MessageLog,
};
pub use replay::ReplayState;
pub use snapshot::{
    BotWorkspaceDirReservationWrite, ColdDelta, ColdSnapshot, MemoryTombstoneChange,
    MemoryTombstoneKey, MemoryTombstoneRetire,
};
pub use store::ColdStore;

pub use super::access::required;

use neha::id::Id;

use super::access::{EntityKind, ReadEntity};

/// A typed key in the Memory collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memories;

impl EntityKind for Memories {
    type Key = Id;
    const NAME: &'static str = "Memories";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Memory(*key))
    }
}

/// A typed key in the Vault request collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultRequests;

impl EntityKind for VaultRequests {
    type Key = Id;
    const NAME: &'static str = "VaultRequests";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::VaultRequest(*key))
    }
}

/// A typed key in the Approval collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Approvals;

impl EntityKind for Approvals {
    type Key = Id;
    const NAME: &'static str = "Approvals";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Approval(*key))
    }
}

/// A typed key in the Compaction collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compactions;

impl EntityKind for Compactions {
    type Key = (Id, Option<Id>, Id);
    const NAME: &'static str = "Compactions";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Compaction(*key))
    }
}

/// A typed key in the Automation firing-history collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationFirings;

impl EntityKind for AutomationFirings {
    type Key = Id;
    const NAME: &'static str = "AutomationFirings";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::AutomationFirings(*key))
    }
}

/// A typed key in the Message history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Messages;

impl EntityKind for Messages {
    type Key = (Id, Id);
    const NAME: &'static str = "Messages";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Message(*key))
    }
}

/// A typed key in the File history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Files;

impl EntityKind for Files {
    type Key = HistoryKey;
    const NAME: &'static str = "Files";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::File(*key))
    }
}

/// The typed key for one Group Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupThreads;

impl EntityKind for GroupThreads {
    type Key = (Id, Id);
    const NAME: &'static str = "group_threads";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::GroupThread {
            group: key.0,
            thread: key.1,
        })
    }
}

/// A typed key in the Page collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages;

impl EntityKind for Pages {
    type Key = Id;
    const NAME: &'static str = "Pages";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Page(*key))
    }
}

/// A typed key in the Page ACL collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageAcls;

impl EntityKind for PageAcls {
    type Key = Id;
    const NAME: &'static str = "PageAcls";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::PageAcl(*key))
    }
}

/// A typed key in the Task collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tasks;

impl EntityKind for Tasks {
    type Key = Id;
    const NAME: &'static str = "Tasks";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Task(*key))
    }
}

/// A typed key in the terminal Run snapshot.
///
/// Kept separate from the Hot `Runs` collection key so Hot active Runs never
/// require a cold read-set entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalRuns;

impl EntityKind for TerminalRuns {
    type Key = Id;
    const NAME: &'static str = "TerminalRuns";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::TerminalRun(*key))
    }
}

/// A typed key in the historical Question snapshot.
///
/// Kept separate from the Hot `Questions` collection key so active-run and
/// pending Questions stay readable without a cold read-set entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoricalQuestions;

impl EntityKind for HistoricalQuestions {
    type Key = Id;
    const NAME: &'static str = "HistoricalQuestions";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Question(*key))
    }
}
