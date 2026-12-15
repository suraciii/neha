//! The backend-neutral single-writer guard and its Space implementations.

pub(crate) use neha_record::ownership::OwnershipGuard;

use crate::home::HomeLock;
use crate::store::StoreError;

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;

impl OwnershipGuard for HomeLock {
    fn assert_live(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl OwnershipGuard for SpaceLease {
    fn assert_live(&self) -> Result<(), StoreError> {
        SpaceLease::assert_live(self).map_err(Into::into)
    }

    fn fencing_token(&self) -> u64 {
        SpaceLease::fencing_token(self)
    }
}
