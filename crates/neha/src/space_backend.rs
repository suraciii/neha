//! The narrow offline Space backend seam the hosting layer calls.
//!
//! The SQLite and PostgreSQL implementations stay in `neha-space`; the trait,
//! its pure transfer types, and its error vocabulary live here so a Control
//! Plane does not depend on the Space runtime crate.

use std::collections::HashMap;
use std::io;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::id::Id;
use crate::identity::IdentityError;
use crate::role::Role;
use crate::seq::Seq;

/// Counts of a Member's Space-side resources that leaving or removal disposes.
///
/// The preview names no Bot, Page, Group, or Standing Work: the caller only
/// learns how much will change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DepartureImpact {
    /// Bots the Member owns.
    pub owned_bots: usize,
    /// Owned Bots other Members may use.
    pub shared_bots: usize,
    /// Standing Work other Members created on those Bots.
    pub affected_other_standing_work: usize,
    /// Shared Pages that move to the Space Owner as read-only.
    pub shared_pages_to_archive: usize,
    /// Private Pages that will be deleted.
    pub private_pages_deleted: usize,
    /// Groups whose owner must choose an in-Group successor.
    pub groups_needing_successor: usize,
    /// Open Tasks the Member owns in shared containers whose workspaces they
    /// leave when they go; the departure cancels these rather than leaving
    /// them permanently unclaimable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub open_tasks_to_cancel: Option<usize>,
}

/// The offline directory facts the hosting layer reconciles.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct OfflineDirectory {
    /// Local Account ids and the roles the Record gives them.
    pub roles: Vec<(Id, Role)>,
    /// Delegated subject to local Account id for the hosting issuer.
    pub accounts: HashMap<String, Id>,
    /// The certified roster watermark read atomically with `roles`, when
    /// canonical `space_users`/`space_settings` are current and trusted.
    #[doc(hidden)]
    pub roster_seq: Option<Seq>,
}

/// Offline Space access failed.
#[derive(Debug, Error)]
#[doc(hidden)]
pub enum SpaceBackendError {
    /// The Space has no local directory.
    #[error("the Space directory is unavailable")]
    DirectoryUnavailable,
    /// The Space home cannot be used.
    #[error("{0}")]
    Home(String),
    /// The Record cannot be opened or replayed.
    #[error("{0}")]
    Store(String),
    /// The Identity tables cannot be read.
    #[error(transparent)]
    Identity(#[from] IdentityError),
    /// A PostgreSQL transaction failed.
    #[error("{0}")]
    Database(String),
    /// Legacy Worker state cannot be removed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The operations hosting needs without opening a Space runtime.
#[doc(hidden)]
pub trait SpaceBackend: Send + Sync {
    /// Returns whether one Space has a usable local directory.
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>>;

    /// Reads the roles and delegated Memberships of one cold Space.
    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>>;

    /// Reads the readable title of one Board or Group landing target, or
    /// `None` when the target was deleted or its table is unavailable.
    fn landing_title(
        &self,
        _space_id: Id,
        _kind: &str,
        _landing_id: Id,
    ) -> BoxFuture<'static, Result<Option<String>, SpaceBackendError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the Space's latest roster sequence when its entity projection
    /// is current and trusted, or `None` when a full directory read is needed.
    fn roster_watermark(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<Option<Seq>, SpaceBackendError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns certified roster watermarks for a batch of cold Spaces. Spaces
    /// whose projection is missing, stale, or unavailable are omitted so
    /// callers fall through to a full directory sync.
    fn roster_watermarks(
        &self,
        _spaces: &[Id],
    ) -> BoxFuture<'static, Result<HashMap<Id, Seq>, SpaceBackendError>> {
        Box::pin(async { Ok(HashMap::new()) })
    }

    /// Counts one delegated Member's departure effects without a runtime.
    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>>;

    /// Clears credentials that must not survive an offline restore.
    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>>;

    /// Removes persistent Space state before the hosting row is purged.
    fn purge(&self, _space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        Box::pin(async { Ok(()) })
    }

    /// Creates a cold Space Record and its delegated Owner without a runtime.
    fn provision_cold(
        &self,
        _space_id: Id,
        _subject: &str,
        _display_name: &str,
        _compute_pool: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        Box::pin(async { Err(SpaceBackendError::DirectoryUnavailable) })
    }
}
