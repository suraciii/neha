//! Shared catalog configuration and cache-status vocabulary.
//!
//! The models.dev catalog address, refresh interval, and the wire status
//! shapes a Space reports about its cache live in the domain kernel so the
//! Model client, the Space runtime, and the wire contracts share one source.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The address the catalog is normally fetched from.
pub const DEFAULT_URL: &str = "https://models.dev/api.json";

/// The default refresh interval of a cached catalog, in hours.
const DEFAULT_REFRESH_HOURS: u64 = 24;

/// The models.dev catalog.
#[derive(Clone, Debug)]
pub struct CatalogConfig {
    /// The address the catalog is fetched from.
    pub url: String,
    /// How many hours a cached catalog stays fresh; 0 disables background refresh.
    pub refresh_hours: u64,
}

impl Default for CatalogConfig {
    fn default() -> Self {
        Self {
            url: DEFAULT_URL.to_owned(),
            refresh_hours: DEFAULT_REFRESH_HOURS,
        }
    }
}

/// The cache state of one Space's catalog.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "catalog.ts")]
pub struct CatalogStatus {
    /// `"builtin"` when the seed is in use, otherwise the cache's source URL.
    pub source: String,
    /// Whether the seed is in use instead of a cache.
    pub builtin: bool,
    /// The entity tag of the cached catalog, when the server named one.
    pub etag: Option<String>,
    /// When the cached catalog was fetched, in unix seconds.
    pub fetched_at: Option<i64>,
    /// When the cache was last confirmed current, in unix seconds.
    pub checked_at: Option<i64>,
    /// How long ago the cache was last confirmed, in seconds.
    pub age_seconds: Option<u64>,
    /// Whether the cache is older than the configured refresh interval.
    pub stale: bool,
    /// How many Providers the in-use catalog names.
    pub provider_count: usize,
    /// How many Models the in-use catalog names.
    pub model_count: usize,
    /// The cache file the store reads and writes.
    pub cache_path: String,
}

/// The result of one refresh.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "catalog.ts")]
pub struct CatalogRefresh {
    /// The cache state after the refresh.
    pub status: CatalogStatus,
    /// Whether the fetch replaced the catalog.
    pub changed: bool,
}
