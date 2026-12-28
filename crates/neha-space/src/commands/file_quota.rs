//! Per-Space File-storage admission and in-flight byte reservations.
//!
//! The Record is the authority for retained bytes. Each admission reads its
//! deduplicated total, then atomically adds this request's capacity to the
//! process-local reservation counter. A guard holds that capacity through the
//! blob write and Record append, and releases it on success, failure,
//! cancellation, or panic.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use neha::file::MAX_FILE_BYTES;
use neha_record::store::{ReadBackend, RecordBackend};

use crate::error::ApiError;

use super::store_error;

// Older readers validate the size on every FileAdded, including socket catch-up.
const PRE_75_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub(super) async fn file_size_limit(store: &dyn RecordBackend) -> Result<u64, ApiError> {
    if store
        .schema_75_events_writable()
        .await
        .map_err(store_error)?
    {
        Ok(MAX_FILE_BYTES)
    } else {
        Ok(PRE_75_MAX_FILE_BYTES)
    }
}

pub(super) fn upgrade_required() -> ApiError {
    ApiError::unavailable(
        "this Space is mid-upgrade; finish migrate-schema --contract before adding Files over 32 MiB",
    )
}

pub(super) async fn check_file_reader(
    store: &dyn RecordBackend,
    size: u64,
) -> Result<(), ApiError> {
    if size > PRE_75_MAX_FILE_BYTES && file_size_limit(store).await? == PRE_75_MAX_FILE_BYTES {
        return Err(upgrade_required());
    }
    Ok(())
}

/// The File quota shared by every write entry point of one Space runtime.
#[derive(Debug)]
pub(crate) struct FileQuota {
    limit: RwLock<Option<u64>>,
    /// Serializes the authoritative read-and-reserve decision. The counter
    /// itself stays synchronous so RAII release never needs an executor.
    admission: tokio::sync::Mutex<()>,
    reserved: Mutex<u64>,
    /// Changes whenever a guard releases. Admission retries its authoritative
    /// read if a release raced that read, so a committed-but-just-released File
    /// can never disappear between the used-byte snapshot and the counter.
    release_revision: AtomicU64,
}

impl Default for FileQuota {
    fn default() -> Self {
        Self::new(None)
    }
}

impl FileQuota {
    /// Creates one Space's quota state from its validated startup limit.
    pub(crate) fn new(limit: Option<u64>) -> Self {
        Self {
            limit: RwLock::new(limit),
            admission: tokio::sync::Mutex::new(()),
            reserved: Mutex::new(0),
            release_revision: AtomicU64::new(0),
        }
    }

    /// Replaces the limit for a focused test or an in-process runtime update.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
    pub(crate) fn set_limit_for_test(&self, limit: Option<u64>) {
        *self
            .limit
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = limit;
    }

    /// Returns the bytes currently reserved by unfinished writes.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub(crate) fn reserved_bytes(&self) -> u64 {
        *self
            .reserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the configured limit, when this Space has one.
    pub(crate) fn limit_bytes(&self) -> Option<u64> {
        *self
            .limit
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Builds the one quota error every File write entry point returns.
    pub(crate) fn quota_error(&self) -> ApiError {
        quota_error(self.limit_bytes().unwrap_or(u64::MAX))
    }

    /// Reserves the exact capacity of one known-size File.
    pub(crate) async fn reserve(
        self: &Arc<Self>,
        store: &dyn RecordBackend,
        requested: u64,
    ) -> Result<FileReservation, ApiError> {
        check_file_reader(store, requested).await?;
        let (reservation, _) = self.reserve_capacity(store, requested, requested).await?;
        Ok(reservation)
    }

    /// Known sizes must fit in full; a stream can take any capacity from one
    /// byte up to the per-File limit.
    pub(super) async fn reserve_capacity(
        self: &Arc<Self>,
        store: &dyn ReadBackend,
        minimum: u64,
        maximum: u64,
    ) -> Result<(FileReservation, u64), ApiError> {
        let limit = *self
            .limit
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(limit) = limit else {
            return Ok((FileReservation::unlimited(), maximum));
        };

        let _admission = self.admission.lock().await;
        loop {
            let revision = self.release_revision.load(Ordering::SeqCst);
            let used = store.total_file_bytes().await.map_err(store_error)?;
            let mut reserved = self
                .reserved
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.release_revision.load(Ordering::SeqCst) != revision {
                // The release waited for this lock. Its committed bytes may be
                // newer than the snapshot, so read the authoritative total again.
                continue;
            }
            let remaining = limit.saturating_sub(used).saturating_sub(*reserved);
            if remaining < minimum {
                return Err(quota_error(limit));
            }
            let capacity = maximum.min(remaining);
            *reserved = reserved
                .checked_add(capacity)
                .expect("File quota reservation stays within its configured limit");
            drop(reserved);

            return Ok((
                FileReservation {
                    quota: Some(Arc::clone(self)),
                    bytes: capacity,
                },
                capacity,
            ));
        }
    }
}

/// One admitted File write's in-flight capacity.
///
/// The Record remains the used-byte authority. Releasing this guard after the
/// append makes the next admission observe the committed deduplicated total;
/// releasing it before an append makes a failed or cancelled write disappear
/// from the reservation counter without touching the Record.
#[derive(Debug)]
#[must_use = "keep the File reservation until the blob write and Record append finish"]
pub(crate) struct FileReservation {
    quota: Option<Arc<FileQuota>>,
    bytes: u64,
}

impl FileReservation {
    fn unlimited() -> Self {
        Self {
            quota: None,
            bytes: 0,
        }
    }
}

impl Drop for FileReservation {
    fn drop(&mut self) {
        let Some(quota) = &self.quota else {
            return;
        };
        let mut reserved = quota
            .reserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *reserved = reserved.saturating_sub(self.bytes);
        quota.release_revision.fetch_add(1, Ordering::SeqCst);
    }
}

fn quota_error(limit: u64) -> ApiError {
    ApiError::quota(format!(
        "this upload would exceed the File storage limit for this Space ({limit} bytes)"
    ))
}
