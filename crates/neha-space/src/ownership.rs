//! The backend-neutral single-writer guard.
//!
//! SQLite keeps the process-wide home lock. PostgreSQL keeps a Pod heartbeat
//! and a monotonically fenced Space lease. Runtime teardown and Worker epochs
//! depend on this trait rather than on either backend's representation.

use crate::home::HomeLock;
use crate::store_error::StoreError;

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;

/// The proof that this process may mutate one Space.
pub trait OwnershipGuard: Send + Sync {
    /// Fails closed after the backend observed lost ownership.
    fn assert_live(&self) -> Result<(), StoreError>;

    /// Returns the epoch understood by the Supervisor, or zero for SQLite.
    fn fencing_token(&self) -> u64 {
        0
    }
}

impl OwnershipGuard for HomeLock {
    fn assert_live(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl OwnershipGuard for SpaceLease {
    fn assert_live(&self) -> Result<(), StoreError> {
        SpaceLease::assert_live(self)
    }

    fn fencing_token(&self) -> u64 {
        SpaceLease::fencing_token(self)
    }
}
