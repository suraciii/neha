//! The PostgreSQL single-writer guard implementation for Record stores.

use neha_record::ownership::OwnershipGuard;
use neha_record::store_error::StoreError;

use crate::postgres::lease::SpaceLease;

impl OwnershipGuard for SpaceLease {
    fn assert_live(&self) -> Result<(), StoreError> {
        SpaceLease::assert_live(self).map_err(Into::into)
    }

    fn fencing_token(&self) -> u64 {
        SpaceLease::fencing_token(self)
    }
}
