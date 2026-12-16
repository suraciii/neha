//! Per-visitor-address hourly transfer accounting.
//!
//! The limiter holds one hour's buckets in a bounded map. When the hour rolls
//! over, the previous hour's buckets are dropped in one clear. Once the map is
//! full, the oldest tracked address is evicted to make room for a new one: a
//! flood of addresses can reset one old counter, but memory stays bounded and
//! no new visitor is globally refused.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::protocol::canonical_ip;

/// The most visitor addresses one hour's map holds.
const MAX_ADDRESS_BUCKETS: usize = 4096;

/// The hourly transfer cap shared by every request and tunnel body.
#[derive(Clone)]
pub struct TrafficLimiter {
    limit_bytes: u64,
    buckets: Arc<Mutex<HourBuckets>>,
}

struct HourBuckets {
    hour: u64,
    bytes: HashMap<IpAddr, u64>,
    order: VecDeque<IpAddr>,
}

impl HourBuckets {
    fn roll_to(&mut self, hour: u64) {
        if self.hour != hour {
            self.bytes.clear();
            self.order.clear();
            self.hour = hour;
        }
    }

    fn tracked(&mut self, address: IpAddr) -> &mut u64 {
        if !self.bytes.contains_key(&address) {
            while self.bytes.len() >= MAX_ADDRESS_BUCKETS {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.bytes.remove(&oldest);
            }
            self.order.push_back(address);
        }
        self.bytes.entry(address).or_insert(0)
    }
}

impl TrafficLimiter {
    /// Builds a limiter from a MiB-per-hour cap; zero disables the cap.
    #[must_use]
    pub fn new(max_mb_per_address_per_hour: u64) -> Self {
        Self {
            limit_bytes: max_mb_per_address_per_hour.saturating_mul(1024 * 1024),
            buckets: Arc::new(Mutex::new(HourBuckets {
                hour: current_hour(),
                bytes: HashMap::new(),
                order: VecDeque::new(),
            })),
        }
    }

    /// Returns whether the address has any budget left in this hour.
    #[must_use]
    pub fn allow(&self, address: IpAddr) -> bool {
        let address = canonical_ip(address);
        if self.limit_bytes == 0 {
            return true;
        }
        let mut buckets = self
            .buckets
            .lock()
            .expect("the limiter lock is not poisoned");
        buckets.roll_to(current_hour());
        match buckets.bytes.get(&address) {
            Some(used) => *used < self.limit_bytes,
            None => true,
        }
    }

    /// Charges `bytes` to an address and returns whether it stays within budget.
    ///
    /// A transfer that already crossed the cap returns `false`; the caller
    /// closes that body or tunnel so the hour's bandwidth stays bounded. When
    /// the address map is full, the oldest bucket makes room for a new address.
    #[must_use]
    pub fn charge(&self, address: IpAddr, bytes: u64) -> bool {
        let address = canonical_ip(address);
        if self.limit_bytes == 0 {
            return true;
        }
        let mut buckets = self
            .buckets
            .lock()
            .expect("the limiter lock is not poisoned");
        buckets.roll_to(current_hour());
        let used = buckets.tracked(address);
        *used = used.saturating_add(bytes);
        *used <= self.limit_bytes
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

    #[test]
    fn the_bucket_map_is_bounded_and_keeps_serving_new_addresses() {
        let limiter = TrafficLimiter::new(1);
        let address = |index: u32| IpAddr::V4(Ipv4Addr::from(0x0a00_0000_u32 + index));
        for index in 0_u32..u32::try_from(MAX_ADDRESS_BUCKETS).expect("the cap fits u32") {
            assert!(
                limiter.charge(address(index), 1024 * 1024),
                "address {index} is tracked"
            );
        }
        let extra = address(MAX_ADDRESS_BUCKETS as u32);
        assert!(
            limiter.charge(extra, 1),
            "a new visitor still gets its budget when the map is full"
        );
        assert!(limiter.allow(extra));
        // The oldest bucket was evicted to make room; the next one was not.
        assert!(limiter.allow(address(0)));
        assert!(!limiter.allow(address(1)));
        let buckets = limiter
            .buckets
            .lock()
            .expect("the limiter lock is not poisoned");
        assert_eq!(buckets.bytes.len(), MAX_ADDRESS_BUCKETS);
        assert_eq!(buckets.order.len(), MAX_ADDRESS_BUCKETS);
    }

    #[test]
    fn a_new_hour_clears_the_previous_buckets() {
        let limiter = TrafficLimiter::new(1);
        let address = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5));
        assert!(!limiter.charge(address, 2 * 1024 * 1024));
        assert!(!limiter.allow(address));
        {
            let mut buckets = limiter
                .buckets
                .lock()
                .expect("the limiter lock is not poisoned");
            buckets.hour = buckets.hour.wrapping_sub(1);
        }
        assert!(limiter.allow(address));
        assert!(limiter.charge(address, 1024 * 1024));
    }

    #[test]
    fn an_ipv4_mapped_address_shares_the_ipv4_bucket() {
        let limiter = TrafficLimiter::new(1);
        let v4 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5));
        let mapped = IpAddr::V6(Ipv4Addr::new(203, 0, 113, 5).to_ipv6_mapped());
        assert!(limiter.charge(mapped, 600 * 1024));
        assert!(limiter.allow(v4));
        assert!(!limiter.charge(v4, 600 * 1024));
        assert!(!limiter.allow(mapped));
    }
}
