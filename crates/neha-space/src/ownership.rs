//! The backend-neutral single-writer guard and its Space implementations.

pub(crate) use neha_record::ownership::OwnershipGuard;

use crate::home::HomeLock;
use crate::store::StoreError;

impl OwnershipGuard for HomeLock {
    fn assert_live(&self) -> Result<(), StoreError> {
        Ok(())
    }
}
