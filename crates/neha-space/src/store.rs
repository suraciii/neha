//! The Space's record facade over `neha-record-sql`.
//!
//! The backend-neutral traits and DTOs live in `neha-record`; the SQLite and
//! PostgreSQL backends and the concrete [`Store`] handle live in
//! `neha-record-sql`. This module binds [`StoreDbPath`] for [`Home`] and
//! re-exports the store surface under `crate::store`.

use std::borrow::Cow;
use std::path::Path;

use crate::home::Home;

pub use neha_record_sql::store::{
    AppendPlanner, AppendRequest, AppendResult, ApprovalRouting, CommandRecord, CommitReactor,
    Confirmation, ContinuationWrite, EventPage, EventPublisher, FileSearchMatch, InboundClaim,
    MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, MemberQuotaWrite, PageLibraryRows,
    PageRouting, PlannedAppend, ProjectedStore, Projection, QuotaPolicyWrite, RawEvent,
    RawEventPage, ReadBackend, ReasoningRow, ReasoningSummary, ReasoningWrite, RecordBackend,
    Routing, RoutingIds, RunMetadataWrite, RunRouting, SecretWrite, SqlError, Store, StoreDbPath,
    StoreError, StoreReader, StoredChannelConnection, StoredPushSubscription, StoredReasoning,
    StoredRunMetadata, StoredSecret, StoredVaultValue, TaskRouting, ThreadSnapshot,
    VaultValueWrite, WakeupBaseProvider, WakeupContext, append, append_rules, archive, auxiliary,
    background, billing, channel, cold_read, projected, projection_metadata, read, reads, rows,
    sql_error, sqlite, thinking_level_from_text, thinking_level_to_text,
};

#[cfg(feature = "postgres")]
pub use neha_record_sql::store::{ProjectedStorePostgresExt, postgres};

#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_record_sql::store::raw_store;
#[cfg(test)]
pub(crate) use neha_record_sql::store::refuse_next_background_insert_for_test;

impl StoreDbPath for Home {
    fn store_db_path(&self) -> Cow<'_, Path> {
        Cow::Owned(self.db_path())
    }
}

#[cfg(all(test, feature = "test-support"))]
mod contract;
