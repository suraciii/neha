//! Per-visitor-address hourly transfer accounting.
//!
//! One bucket per address holds the bytes transferred in the current UTC hour.
//! A bucket resets when the hour rolls over; stale buckets are pruned when the
//! map grows past a small bound, so the map cannot grow without limit.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Prune expired buckets once the map holds this many addresses.
const PRUNE_AT: usize = 4096;

/// The hourly transfer cap shared by every request and tunnel body.
#[derive(Clone)]
pub struct TrafficLimiter {
    limit_bytes: u64,
    buckets: Arc<Mutex<HashMap<IpAddr, Bucket>>>,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    hour: u64,
    bytes: u64,
}

impl TrafficLimiter {
    /// Builds a limiter from a MiB-per-hour cap; zero disables the cap.
    #[must_use]
    pub fn new(max_mb_per_address_per_hour: u64) -> Self {
        Self {
            limit_bytes: max_mb_per_address_per_hour.saturating_mul(1024 * 1024),
            buckets: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns whether the address has any budget left in this hour.
    #[must_use]
    pub fn allow(&self, address: IpAddr) -> bool {
        if self.limit_bytes == 0 {
            return true;
        }
        let hour = current_hour();
        let buckets = self
            .buckets
            .lock()
            .expect("the limiter lock is not poisoned");
        buckets
            .get(&address)
            .filter(|bucket| bucket.hour == hour)
            .is_none_or(|bucket| bucket.bytes < self.limit_bytes)
    }

    /// Charges `bytes` to an address and returns whether it stays within budget.
    ///
    /// A transfer that already crossed the cap returns `false`; the caller
    /// closes that body or tunnel so the hour's bandwidth stays bounded.
    #[must_use]
    pub fn charge(&self, address: IpAddr, bytes: u64) -> bool {
        if self.limit_bytes == 0 {
            return true;
        }
        let hour = current_hour();
        let mut buckets = self
            .buckets
            .lock()
            .expect("the limiter lock is not poisoned");
        if buckets.len() >= PRUNE_AT {
            buckets.retain(|_, bucket| bucket.hour == hour);
        }
        let bucket = buckets.entry(address).or_insert(Bucket { hour, bytes: 0 });
        if bucket.hour != hour {
            bucket.hour = hour;
            bucket.bytes = 0;
        }
        bucket.bytes = bucket.bytes.saturating_add(bytes);
        bucket.bytes <= self.limit_bytes
    }
}

fn current_hour() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() / 3600)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn a_address_is_refused_once_its_hour_budget_is_spent() {
        let limiter = TrafficLimiter::new(1);
        let address = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5));
        assert!(limiter.allow(address));
        assert!(limiter.charge(address, 600 * 1024));
        assert!(limiter.allow(address));
        assert!(!limiter.charge(address, 600 * 1024));
        assert!(!limiter.allow(address));
        // Another address keeps its own budget.
        let other = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 6));
        assert!(limiter.charge(other, 600 * 1024));
        assert!(limiter.allow(other));
    }

    #[test]
    fn zero_disables_the_cap() {
        let limiter = TrafficLimiter::new(0);
        let address = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(limiter.charge(address, u64::MAX));
        assert!(limiter.allow(address));
    }
}
