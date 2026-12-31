//! Centralized registry of PostgreSQL advisory lock keys across Neha.
//!
//! Every PostgreSQL advisory lock in the `734_220_xxx` namespace MUST be
//! defined here and referenced by name so production and test lock keys can
//! never collide across crates or parallel test processes.
//!
//! `scripts/check_test_hygiene.py` enforces this invariant statically with a
//! zero-allowlist scan across `crates/*/{src,tests}/**/*.rs`.
//!
//! # Rolling-upgrade compatibility
//!
//! Production lock key integers are wire contracts shared across rolling
//! N / N-1 deployments. Never renumber an existing production constant;
//! allocate a fresh unused key from this registry when adding a new lock.

/// Schema initialization advisory lock (`neha-record-sql`).
///
/// Acquired as 1-arg `pg_advisory_xact_lock(SCHEMA_INIT_LOCK)` on `public`
/// and 2-arg `pg_advisory_xact_lock(SCHEMA_INIT_LOCK, hashtext(schema))` on
/// non-`public` schemas.
pub const SCHEMA_INIT_LOCK: i64 = 734_220_001;

/// Session-level advisory lock serializing `migrate-schema` and post-commit
/// `CREATE/DROP INDEX CONCURRENTLY` work on one schema (`neha-record-sql`,
/// `neha-deployment`).
///
/// Acquired as 1-arg `pg_advisory_lock(key)` on `public` and 2-arg
/// `pg_advisory_lock(key, hashtext(schema))` on non-`public` schemas.
pub const CONCURRENT_INDEX_SESSION_LOCK_KEY: i64 = 734_220_002;

/// Test-only advisory lock serializing creation of the shared `neha_runtime`
/// test role (`neha-sql`, `neha-deployment`).
pub const TEST_RUNTIME_ROLE_LOCK: i64 = 734_220_003;

/// Transaction-scoped advisory lock electing one wakeup scanner per schema /
/// compute pool (`neha-record-sql`, 2-arg).
pub const WAKE_SCANNER_LOCK: i32 = 734_220_004;

/// Test-only advisory lock serializing creation of the shared `neha_gateway`
/// test role (`neha-record-sql`, `neha-deployment`, `neha-app`).
pub const TEST_GATEWAY_ROLE_LOCK: i64 = 734_220_005;

/// Test-only advisory lock serializing initialization of the shared Space
/// test schema (`neha-record-sql`).
pub const TEST_SHARED_SPACE_SCHEMA_LOCK: i64 = 734_220_006;

/// Test-only advisory lock serializing initialization of the shared Host
/// test schema (`neha-deployment`).
pub const TEST_SHARED_HOST_SCHEMA_LOCK: i64 = 734_220_007;

/// Transaction-scoped advisory lock serializing database-wide
/// `CREATE EXTENSION` calls for `pg_trgm` and `btree_gin` (`neha-record-sql`,
/// 1-arg).
pub const SEARCH_EXTENSIONS_LOCK: i64 = 734_220_008;

/// Test-only advisory lock serializing initialization of the shared contract
/// test schema (`neha-sql`).
pub const TEST_SHARED_CONTRACT_LOCK_KEY: i64 = 734_220_009;

/// Transaction-scoped advisory lock serializing Host device-login approval
/// and creation (`LockKey::HostDeviceLogin`, 1-arg).
pub const HOST_DEVICE_LOGIN_LOCK: i64 = 734_220_010;

/// Transaction-scoped advisory lock serializing initial operator claim per
/// schema (`LockKey::HostOperatorClaim`, 2-arg).
pub const HOST_OPERATOR_CLAIM_LOCK: i32 = 734_220_011;

/// Test-only advisory lock serializing creation of the shared
/// `neha_migrate_reader` test role (`neha-deployment`, `neha-app`).
pub const TEST_MIGRATE_READER_ROLE_LOCK: i64 = 734_220_012;

/// Test-only advisory lock serializing `CREATE DATABASE` (both against
/// `template1` and against pre-initialized test templates) across parallel
/// test processes (`neha-sql`, `neha-deployment`).
///
/// PostgreSQL forbids concurrent `CREATE DATABASE ... TEMPLATE <src>` from
/// the same source database.
pub const TEST_DB_CREATE_LOCK_KEY: i64 = 734_220_013;

/// Transaction-scoped advisory lock electing one Host maintenance runner per
/// schema or compute pool (`LockKey::HostMaintenance`,
/// `LockKey::HostPoolMaintenance`, 2-arg, non-blocking).
pub const HOST_MAINTENANCE_LOCK: i32 = 734_220_099;

/// Transaction-scoped advisory lock serializing per-`(kind, key)`
/// authentication rate-limit reservations (`neha-host`, 2-arg).
pub const AUTH_RATE_LIMIT_LOCK: i32 = 734_220_100;

/// Legacy cluster control lock namespace verified as never held during
/// Pod-local control retries (`neha-deployment`, 2-arg).
pub const HOST_CONTROL_LOCK: i32 = 734_220_101;

/// Transaction-scoped advisory lock serializing Account freeze and resume
/// transitions across Host replicas (`neha-host`, 2-arg).
pub const HOST_ACCOUNT_CHANGE_LOCK: i32 = 734_220_102;

/// Transaction-scoped advisory lock serializing Space lifecycle transitions
/// across Host replicas (`neha-host`, 2-arg).
pub const HOST_SPACE_CHANGE_LOCK: i32 = 734_220_103;

/// Transaction-scoped advisory lock serializing per-Space ownership transfer
/// mutations (`LockKey::HostSpaceTransfer`, 2-arg).
pub const SPACE_TRANSFER_LOCK: i32 = 734_220_104;

/// Transaction-scoped advisory lock serializing first Space Owner creation
/// per Space (`LockKey::SpaceOwnerCreate`, 2-arg).
pub const SPACE_FIRST_OWNER_LOCK: i32 = 734_220_105;

/// Transaction-scoped advisory lock serializing Deployment plugin settings
/// and OAuth client mutations (`LockKey::HostPlugins`, 1-arg).
pub const HOST_PLUGINS_LOCK: i64 = 734_220_112;

/// Transaction-scoped advisory lock electing one Push Relay maintenance
/// runner per schema (`LockKey::PushRelayMaintenance`, 2-arg, non-blocking).
pub const PUSH_RELAY_MAINTENANCE_LOCK: i32 = 734_220_113;

/// Transaction-scoped advisory lock electing one Host Pod per schema to run
/// the Push Relay GC sweep (`LockKey::HostPushRelayGc`, 2-arg, non-blocking).
pub const PUSH_RELAY_GC_LOCK: i32 = 734_220_114;

/// Complete registry of every advisory lock key in strictly ascending key
/// order.
pub const ALL_LOCK_KEYS: &[(&str, i64)] = &[
    ("SCHEMA_INIT_LOCK", SCHEMA_INIT_LOCK),
    (
        "CONCURRENT_INDEX_SESSION_LOCK_KEY",
        CONCURRENT_INDEX_SESSION_LOCK_KEY,
    ),
    ("TEST_RUNTIME_ROLE_LOCK", TEST_RUNTIME_ROLE_LOCK),
    ("WAKE_SCANNER_LOCK", WAKE_SCANNER_LOCK as i64),
    ("TEST_GATEWAY_ROLE_LOCK", TEST_GATEWAY_ROLE_LOCK),
    (
        "TEST_SHARED_SPACE_SCHEMA_LOCK",
        TEST_SHARED_SPACE_SCHEMA_LOCK,
    ),
    ("TEST_SHARED_HOST_SCHEMA_LOCK", TEST_SHARED_HOST_SCHEMA_LOCK),
    ("SEARCH_EXTENSIONS_LOCK", SEARCH_EXTENSIONS_LOCK),
    (
        "TEST_SHARED_CONTRACT_LOCK_KEY",
        TEST_SHARED_CONTRACT_LOCK_KEY,
    ),
    ("HOST_DEVICE_LOGIN_LOCK", HOST_DEVICE_LOGIN_LOCK),
    ("HOST_OPERATOR_CLAIM_LOCK", HOST_OPERATOR_CLAIM_LOCK as i64),
    (
        "TEST_MIGRATE_READER_ROLE_LOCK",
        TEST_MIGRATE_READER_ROLE_LOCK,
    ),
    ("TEST_DB_CREATE_LOCK_KEY", TEST_DB_CREATE_LOCK_KEY),
    ("HOST_MAINTENANCE_LOCK", HOST_MAINTENANCE_LOCK as i64),
    ("AUTH_RATE_LIMIT_LOCK", AUTH_RATE_LIMIT_LOCK as i64),
    ("HOST_CONTROL_LOCK", HOST_CONTROL_LOCK as i64),
    ("HOST_ACCOUNT_CHANGE_LOCK", HOST_ACCOUNT_CHANGE_LOCK as i64),
    ("HOST_SPACE_CHANGE_LOCK", HOST_SPACE_CHANGE_LOCK as i64),
    ("SPACE_TRANSFER_LOCK", SPACE_TRANSFER_LOCK as i64),
    ("SPACE_FIRST_OWNER_LOCK", SPACE_FIRST_OWNER_LOCK as i64),
    ("HOST_PLUGINS_LOCK", HOST_PLUGINS_LOCK),
    (
        "PUSH_RELAY_MAINTENANCE_LOCK",
        PUSH_RELAY_MAINTENANCE_LOCK as i64,
    ),
    ("PUSH_RELAY_GC_LOCK", PUSH_RELAY_GC_LOCK as i64),
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn advisory_lock_keys_are_distinct_sorted_and_in_namespace() {
        let mut names = HashSet::new();
        let mut prev_key: Option<(&str, i64)> = None;

        for &(name, key) in ALL_LOCK_KEYS {
            assert!(!name.is_empty(), "lock name must be non-empty");
            assert!(
                names.insert(name),
                "duplicate lock constant name `{name}` in ALL_LOCK_KEYS"
            );
            assert!(
                (734_220_000..=734_220_999).contains(&key),
                "lock `{name}` ({key}) must lie in the 734_220_xxx namespace"
            );
            assert!(
                i32::try_from(key).is_ok(),
                "lock `{name}` ({key}) must fit in i32 for two-argument PostgreSQL locks"
            );
            if let Some((prev_name, prev_value)) = prev_key {
                assert!(
                    prev_value < key,
                    "ALL_LOCK_KEYS must be strictly ascending and collision-free: \
                     `{prev_name}` ({prev_value}) vs `{name}` ({key})"
                );
            }
            prev_key = Some((name, key));
        }

        // Guard the two previously overlapping test-only keys explicitly.
        assert_ne!(TEST_MIGRATE_READER_ROLE_LOCK, i64::from(WAKE_SCANNER_LOCK));
        assert_ne!(TEST_DB_CREATE_LOCK_KEY, i64::from(HOST_MAINTENANCE_LOCK));
    }
}
