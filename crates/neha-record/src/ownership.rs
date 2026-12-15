//! The backend-neutral single-writer guard.
//!
//! Runtime teardown and Worker epochs depend on this trait rather than on any
//! storage backend's representation.

use crate::store_error::StoreError;

/// The proof that this process may mutate one Space.
pub trait OwnershipGuard: Send + Sync {
    /// Fails closed after the backend observed lost ownership.
    fn assert_live(&self) -> Result<(), StoreError>;

    /// Returns the epoch understood by the Supervisor, or zero for SQLite.
    fn fencing_token(&self) -> u64 {
        0
    }
}
