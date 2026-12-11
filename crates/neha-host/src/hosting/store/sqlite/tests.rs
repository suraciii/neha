use std::time::Duration;

use super::SqliteHostStore;
use crate::hosting::store::{
    HostDeploymentConfig, HostDeploymentConfigExt as _, HostError, SCHEMA_VERSION,
    email_change_code_purpose, reset_code_purpose,
};

#[tokio::test]
async fn a_v1_database_gains_account_status_and_invitations() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v1 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v1 schema");
    let id = neha::id::Id::new();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, 1)",
    )
    .bind(id.to_string())
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query("PRAGMA user_version = 1")
        .execute(&pool)
        .await
        .expect("the v1 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let account = store
        .account(id)
        .await
        .expect("the Account")
        .expect("the Account");
    assert_eq!(account.email.as_deref(), Some("owner@example.com"));
    assert!(account.is_operator);
    assert_eq!(account.space_quota, 3);
    assert_eq!(account.status, "active");
    assert!(!account.email_verified);
    let (_token, invitation) = store
        .create_account_invitation(id, 5, std::time::Duration::from_secs(60))
        .await
        .expect("an invitation in the migrated database");
    assert_eq!(invitation.quota, 5);
}

#[tokio::test]
async fn a_v2_database_gains_account_status_and_keeps_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v2 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v2 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v2 Sessions table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let token_hash = [7_u8; 32];
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'browser', '', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Session");
    sqlx::query("PRAGMA user_version = 2")
        .execute(&pool)
        .await
        .expect("the v2 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let (account, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the migrated Session")
        .expect("the live Session");
    assert_eq!(account.id, account_id);
    assert_eq!(account.status, "active");
    assert!(!account.email_verified);
    assert_eq!(session.id, session_id);
    assert_eq!(
        store.session_ids(account_id).await.expect("sessions"),
        [session_id]
    );
}

#[tokio::test]
async fn a_v3_database_gains_email_codes_and_keeps_accounts_and_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v3 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             status TEXT NOT NULL DEFAULT 'active', created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v3 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v3 Sessions table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let token_hash = [9_u8; 32];
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'browser', '', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Session");
    sqlx::query("PRAGMA user_version = 3")
        .execute(&pool)
        .await
        .expect("the v3 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let (account, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the migrated Session")
        .expect("the live Session");
    assert_eq!(account.id, account_id);
    assert!(!account.email_verified);
    assert_eq!(session.id, session_id);
    let code = store
        .create_email_code("reset", "member@example.com", Duration::from_secs(60))
        .await
        .expect("an email code in the migrated database");
    assert!(
        store
            .consume_email_code("reset", "member@example.com", &code)
            .await
            .expect("the email code")
    );
}

#[tokio::test]
async fn a_v4_database_gains_email_verification_and_keeps_accounts_and_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v4 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             status TEXT NOT NULL DEFAULT 'active', created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v4 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v4 Sessions table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let token_hash = [11_u8; 32];
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'browser', '', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Session");
    sqlx::query("PRAGMA user_version = 4")
        .execute(&pool)
        .await
        .expect("the v4 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let (account, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the migrated Session")
        .expect("the live Session");
    assert_eq!(account.id, account_id);
    assert_eq!(account.status, "active");
    assert!(!account.email_verified);
    assert_eq!(session.id, session_id);
}

#[tokio::test]
async fn a_v5_database_gains_memberships_and_invitations_without_losing_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v5 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             status TEXT NOT NULL DEFAULT 'active', \
             email_verified INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v5 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v5 Sessions table");
    sqlx::query(
        "CREATE TABLE spaces (\
             id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
             name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
             status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER)",
    )
    .execute(&pool)
    .await
    .expect("the v5 Spaces table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let space_id = neha::id::Id::new();
    let token_hash = [13_u8; 32];
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'browser', '', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Session");
    sqlx::query(
        "INSERT INTO spaces \
         (id, address, name, owner_account_id, status, created_at) \
         VALUES (?, 'legacy', 'Legacy', ?, 'active', ?)",
    )
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Space");
    sqlx::query("PRAGMA user_version = 5")
        .execute(&pool)
        .await
        .expect("the v5 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let (account, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the migrated Session")
        .expect("the live Session");
    assert_eq!(account.id, account_id);
    assert_eq!(session.id, session_id);
    assert_eq!(
        store
            .space_membership(space_id, account_id)
            .await
            .expect("the legacy Owner Membership")
            .as_deref(),
        Some("owner")
    );
    let owner_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_members \
         WHERE space_id = ? AND account_id = ? AND role = 'owner' AND left_at IS NULL",
    )
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .fetch_one(&store.pool)
    .await
    .expect("the backfilled Owner Membership");
    assert_eq!(owner_rows, 1);
    store
        .create_handoff(
            &[21_u8; 32],
            space_id,
            account_id,
            session_id,
            now + 60_000_000,
        )
        .await
        .expect("the legacy Owner can make a handoff");
    assert!(
        !store
            .issue_space_session(space_id, account_id, session_id)
            .await
            .expect("the legacy Owner can receive a Space session")
            .is_empty()
    );
    assert_eq!(
        store
            .spaces_for_account(account_id)
            .await
            .expect("the Owner's Spaces")
            .len(),
        1
    );

    let member = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("a new Account");
    let (token, _) = store
        .create_space_invitation(account_id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("a Space invitation");
    let (_, newly_joined) = store
        .accept_space_invitation(&token, member.id)
        .await
        .expect("the invited Member");
    assert!(newly_joined);
    assert_eq!(
        store
            .space_membership(space_id, member.id)
            .await
            .expect("the Member Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        store
            .spaces_for_account(account_id)
            .await
            .expect("the legacy Owner's Spaces")
            .len(),
        1
    );
}

#[tokio::test]
async fn a_v6_database_gains_cold_retention_without_losing_spaces_or_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v6 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             status TEXT NOT NULL DEFAULT 'active', \
             email_verified INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v6 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v6 Sessions table");
    sqlx::query(
        "CREATE TABLE spaces (\
             id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
             name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
             status TEXT NOT NULL, created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v6 Spaces table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let space_id = neha::id::Id::new();
    let token_hash = [17_u8; 32];
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'browser', '', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Session");
    sqlx::query(
        "INSERT INTO spaces (id, address, name, owner_account_id, status, created_at) \
         VALUES (?, 'legacy', 'Legacy', ?, 'active', ?)",
    )
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("an existing Space");
    sqlx::query("PRAGMA user_version = 6")
        .execute(&pool)
        .await
        .expect("the v6 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let (account, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the migrated Session")
        .expect("the live Session");
    assert_eq!(account.id, account_id);
    assert_eq!(session.id, session_id);
    let space = store
        .space(space_id)
        .await
        .expect("the Space")
        .expect("the Space");
    assert_eq!(space.address, "legacy");
    assert_eq!(space.status, "active");
    assert_eq!(space.deleted_at, None);
    assert!(
        !store
            .sealed_address("legacy")
            .await
            .expect("the address reservation")
    );
    assert_eq!(
        store
            .spaces_for_owner(account_id)
            .await
            .expect("the Owner's Spaces")
            .len(),
        1
    );
}

#[tokio::test]
async fn one_space_invitation_admits_exactly_one_account() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("the Owner");
    let first = store
        .create_account("first@example.com", "First", "hash", false, 1)
        .await
        .expect("the first Account");
    let second = store
        .create_account("second@example.com", "Second", "hash", false, 1)
        .await
        .expect("the second Account");
    let space_id = neha::id::Id::new();
    store
        .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    let (token, _) = store
        .create_space_invitation(owner.id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("the invitation");
    let first_id = first.id;
    let second_id = second.id;

    let (first, second) = tokio::join!(
        store.accept_space_invitation(&token, first_id),
        store.accept_space_invitation(&token, second_id),
    );
    let winner = match (first, second) {
        (Ok((invitation, true)), Err(HostError::Invitation(_))) => {
            invitation.used_by.expect("the winning Account")
        }
        (Err(HostError::Invitation(_)), Ok((invitation, true))) => {
            invitation.used_by.expect("the winning Account")
        }
        other => panic!("one Space invitation must win: {other:?}"),
    };
    let loser = if winner == first_id {
        second_id
    } else {
        first_id
    };
    assert_eq!(
        store
            .space_membership(space_id, winner)
            .await
            .expect("the winning Membership")
            .as_deref(),
        Some("member")
    );
    assert!(
        store
            .space_membership(space_id, loser)
            .await
            .expect("the losing Membership")
            .is_none()
    );
    assert_eq!(
        store
            .space_membership(space_id, owner.id)
            .await
            .expect("the Owner Membership")
            .as_deref(),
        Some("owner")
    );
    assert!(
        store
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the consumed invitation")
            .3
    );
}

#[tokio::test]
async fn a_v8_database_keeps_invitations_and_revocation_closes_the_member_slot() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("the Owner");
    let member = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("the Member");
    let space_id = neha::id::Id::new();
    store
        .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    let (token, invitation) = store
        .create_space_invitation(owner.id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("the invitation");
    store.pool.close().await;

    let options =
        sqlx::sqlite::SqliteConnectOptions::new().filename(directory.path().join("host/host.db"));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("the v8 database");
    sqlx::query("ALTER TABLE space_invitations DROP COLUMN revoked_at")
        .execute(&pool)
        .await
        .expect("the v8 invitation table");
    sqlx::query("PRAGMA user_version = 8")
        .execute(&pool)
        .await
        .expect("the v8 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let preserved = store
        .space_invitation(&token)
        .await
        .expect("the preserved invitation")
        .expect("the invitation row");
    assert_eq!(preserved.id, invitation.id);
    assert_eq!(preserved.revoked_at, None);
    assert!(
        store
            .revoke_space_invitation(space_id, invitation.id)
            .await
            .unwrap()
    );
    assert!(store.live_space_invitation(&token).await.unwrap().is_none());
    assert!(store.space_invitation_info(&token).await.unwrap().is_none());
    assert!(matches!(
        store.accept_space_invitation(&token, member.id).await,
        Err(HostError::Invitation(_))
    ));
    assert!(
        store
            .space_membership(space_id, member.id)
            .await
            .expect("the Membership")
            .is_none(),
        "a revoked invitation must not consume a Member slot"
    );
}

#[tokio::test]
async fn a_failed_space_registration_rolls_back_every_write_and_keeps_its_code() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("the Owner");
    let space_id = neha::id::Id::new();
    store
        .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    let (token, invitation) = store
        .create_space_invitation(owner.id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("the invitation");
    let purpose = super::space_invitation_code_purpose(invitation.id);
    let code = store
        .create_email_code(&purpose, "member@example.com", Duration::from_secs(60))
        .await
        .expect("the email code");
    store
        .create_session(owner.id, "browser", "", &[42_u8; 32])
        .await
        .expect("a Session whose hash the registration will collide with");

    let failed = store
        .register_space_account(
            &token,
            "member@example.com",
            "Member",
            "password-hash",
            &[42_u8; 32],
            Some(&code),
            true,
        )
        .await;
    assert!(failed.is_err(), "the duplicate Session hash must fail");
    assert!(
        store
            .account_by_email("member@example.com")
            .await
            .expect("the Account lookup")
            .is_none()
    );
    assert_eq!(
        store
            .space_member_accounts(space_id)
            .await
            .expect("the Membership lookup"),
        [owner.id]
    );
    assert!(
        !store
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the invitation row")
            .3
    );
    let used_at: Option<i64> =
        sqlx::query_scalar("SELECT used_at FROM email_codes WHERE purpose = ? AND email = ?")
            .bind(&purpose)
            .bind("member@example.com")
            .fetch_one(&store.pool)
            .await
            .expect("the rolled-back code");
    assert_eq!(used_at, None);

    let (account, session, registered_space) = store
        .register_space_account(
            &token,
            "member@example.com",
            "Member",
            "password-hash",
            &[43_u8; 32],
            Some(&code),
            true,
        )
        .await
        .expect("the retry with the restored code");
    assert_eq!(registered_space, space_id);
    assert_eq!(account.space_quota, 0);
    assert!(account.email_verified);
    assert_eq!(
        store
            .space_membership(space_id, account.id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        store
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(account.id)
    );
    let kind: String = sqlx::query_scalar("SELECT kind FROM sessions WHERE id = ?")
        .bind(session.id.to_string())
        .fetch_one(&store.pool)
        .await
        .expect("the root Session");
    assert_eq!(kind, "space-invitation");
    let used_at: Option<i64> =
        sqlx::query_scalar("SELECT used_at FROM email_codes WHERE purpose = ? AND email = ?")
            .bind(&purpose)
            .bind("member@example.com")
            .fetch_one(&store.pool)
            .await
            .expect("the consumed code");
    assert!(used_at.is_some());
}

#[tokio::test]
async fn a_failed_invitation_redemption_rolls_back_its_email_code() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let existing = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("an existing Account");
    let (token, _) = store
        .create_account_invitation(existing.id, 2, std::time::Duration::from_secs(60))
        .await
        .expect("an invitation");
    let code = store
        .create_email_code("invite", "member@example.com", Duration::from_secs(60))
        .await
        .expect("an email code");

    let refused = store
        .redeem_account_invitation(
            &token,
            "member@example.com",
            "Duplicate",
            "new-hash",
            &[3_u8; 32],
            Some(&code),
            true,
        )
        .await;
    assert!(matches!(refused, Err(HostError::EmailTaken)), "{refused:?}");
    let used_at: Option<i64> = sqlx::query_scalar(
        "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
    )
    .bind("member@example.com")
    .fetch_one(&store.pool)
    .await
    .expect("the email code state");
    assert_eq!(used_at, None);
    assert!(
        store
            .consume_email_code("invite", "member@example.com", &code)
            .await
            .expect("the rolled-back code")
    );
}

#[tokio::test]
async fn an_invitation_race_rolls_back_the_losing_email_code() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("the inviter");
    let (token, _) = store
        .create_account_invitation(owner.id, 2, std::time::Duration::from_secs(60))
        .await
        .expect("an invitation");
    let first_code = store
        .create_email_code("invite", "first@example.com", Duration::from_secs(60))
        .await
        .expect("the first code");
    let second_code = store
        .create_email_code("invite", "second@example.com", Duration::from_secs(60))
        .await
        .expect("the second code");

    let (first, second) = tokio::join!(
        store.redeem_account_invitation(
            &token,
            "first@example.com",
            "First",
            "first-hash",
            &[1_u8; 32],
            Some(&first_code),
            true,
        ),
        store.redeem_account_invitation(
            &token,
            "second@example.com",
            "Second",
            "second-hash",
            &[2_u8; 32],
            Some(&second_code),
            true,
        ),
    );
    let winner = match (first, second) {
        (Ok(account), Err(HostError::Invitation(_))) => account,
        (Err(HostError::Invitation(_)), Ok(account)) => account,
        other => panic!("one invitation redemption must win: {other:?}"),
    };
    assert!(winner.email_verified);
    let first_used: Option<i64> = sqlx::query_scalar(
        "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
    )
    .bind("first@example.com")
    .fetch_one(&store.pool)
    .await
    .expect("the first code state");
    let second_used: Option<i64> = sqlx::query_scalar(
        "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
    )
    .bind("second@example.com")
    .fetch_one(&store.pool)
    .await
    .expect("the second code state");
    assert_eq!(
        first_used.is_some(),
        winner.email.as_deref() == Some("first@example.com")
    );
    assert_eq!(
        second_used.is_some(),
        winner.email.as_deref() == Some("second@example.com")
    );
    assert_eq!(store.all_accounts().await.expect("Accounts").len(), 2);
}

#[tokio::test]
async fn password_reset_requires_verification_and_commits_attempts_and_revocation() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "old-hash", false, 1)
        .await
        .expect("an Account");
    let session = store
        .create_session(account.id, "browser", "", &[4_u8; 32])
        .await
        .expect("a root Session");
    let space = neha::id::Id::new();
    store
        .insert_space(space, "reset-space", "Reset", account.id)
        .await
        .expect("a Space");
    store.activate_space(space).await.expect("the active Space");
    let _space_token = store
        .issue_space_session(space, account.id, session.id)
        .await
        .expect("a Space Session");
    let code = store
        .create_email_code(
            &reset_code_purpose(account.id),
            "member@example.com",
            Duration::from_secs(60),
        )
        .await
        .expect("a reset code");

    let unverified = store
        .reset_password(account.id, "member@example.com", &code, "new-hash")
        .await
        .expect("an unverified reset");
    assert_eq!(unverified, None);
    let used_at: Option<i64> =
        sqlx::query_scalar("SELECT used_at FROM email_codes WHERE purpose = ? AND email = ?")
            .bind(reset_code_purpose(account.id))
            .bind("member@example.com")
            .fetch_one(&store.pool)
            .await
            .expect("the reset code state");
    assert_eq!(used_at, None);

    let verification = store
        .create_email_code("account", "member@example.com", Duration::from_secs(60))
        .await
        .expect("a verification code");
    let verified = store
        .verify_account_email(account.id, "member@example.com", &verification)
        .await
        .expect("email verification")
        .expect("the verified Account");
    assert!(verified.email_verified);

    let wrong = store
        .reset_password(account.id, "member@example.com", "wrong", "new-hash")
        .await
        .expect("a wrong reset code");
    assert_eq!(wrong, None);
    let attempts: i64 =
        sqlx::query_scalar("SELECT attempts FROM email_codes WHERE purpose = ? AND email = ?")
            .bind(reset_code_purpose(account.id))
            .bind("member@example.com")
            .fetch_one(&store.pool)
            .await
            .expect("the reset attempts");
    assert_eq!(attempts, 1);
    let (unchanged, hash) = store
        .account_by_email("member@example.com")
        .await
        .expect("the Account")
        .expect("the Account");
    assert_eq!(hash, "old-hash");
    assert!(unchanged.email_verified);
    assert_eq!(
        store.session_ids(account.id).await.expect("sessions"),
        [session.id]
    );

    let revoked = store
        .reset_password(account.id, "member@example.com", &code, "new-hash")
        .await
        .expect("a valid reset")
        .expect("the revoked Sessions");
    assert_eq!(revoked.sessions, [session.id]);
    let (_, hash) = store
        .account_by_email("member@example.com")
        .await
        .expect("the Account")
        .expect("the Account");
    assert_eq!(hash, "new-hash");
    assert!(
        store
            .session_ids(account.id)
            .await
            .expect("sessions")
            .is_empty()
    );
    let space_sessions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_sessions WHERE account_id = ?")
            .bind(account.id.to_string())
            .fetch_one(&store.pool)
            .await
            .expect("the Space Sessions");
    assert_eq!(space_sessions, 0);
}

#[tokio::test]
async fn a_reset_proof_does_not_cross_an_address_change() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "old-hash", false, 1)
        .await
        .expect("an Account");
    let caller = store
        .create_session(account.id, "browser", "", &[11_u8; 32])
        .await
        .expect("the caller Session");
    let verification = store
        .create_email_code("account", "member@example.com", Duration::from_secs(60))
        .await
        .expect("a verification code");
    store
        .verify_account_email(account.id, "member@example.com", &verification)
        .await
        .expect("email verification")
        .expect("the verified Account");
    let reset_code = store
        .create_email_code("reset", "member@example.com", Duration::from_secs(60))
        .await
        .expect("a reset code");
    let change_code = store
        .create_email_code(
            &email_change_code_purpose(account.id),
            "moved@example.com",
            Duration::from_secs(60),
        )
        .await
        .expect("a change code");

    store
        .change_email_with_code(account.id, caller.id, "moved@example.com", &change_code)
        .await
        .expect("the address change")
        .expect("the verified new address");

    let refused = store
        .reset_password(account.id, "member@example.com", &reset_code, "new-hash")
        .await
        .expect("a stale reset proof");
    assert_eq!(
        refused, None,
        "a code proved to the old address no longer resets"
    );
    let (_, hash) = store
        .account_by_email("moved@example.com")
        .await
        .expect("the moved Account")
        .expect("the moved Account");
    assert_eq!(hash, "old-hash");
}

#[tokio::test]
async fn a_verification_only_marks_the_address_it_proved() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("proved@example.com", "Proved", "hash", false, 1)
        .await
        .expect("an Account");

    assert!(
        !store
            .mark_email_verified_for(account.id, "elsewhere@example.com")
            .await
            .expect("a stale address proves nothing")
    );
    let (unchanged, _) = store
        .account_by_email("proved@example.com")
        .await
        .expect("the Account")
        .expect("the Account");
    assert!(!unchanged.email_verified);
    assert!(
        store
            .mark_email_verified_for(account.id, "Proved@Example.com")
            .await
            .expect("the proved address verifies")
    );
    let (verified, _) = store
        .account_by_email("proved@example.com")
        .await
        .expect("the Account")
        .expect("the Account");
    assert!(verified.email_verified);
}

#[tokio::test]
async fn checked_session_creation_rejects_a_changed_password_hash() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "old-hash", false, 1)
        .await
        .expect("an Account");
    assert!(
        store
            .set_password_hash(account.id, "new-hash")
            .await
            .expect("the password")
    );
    let refused = store
        .create_session_checked(account.id, "old-hash", None, "browser", "", &[5_u8; 32])
        .await;
    assert!(
        matches!(refused, Err(HostError::AccountDisabled)),
        "{refused:?}"
    );
    let session = store
        .create_session_checked(account.id, "new-hash", None, "browser", "", &[6_u8; 32])
        .await
        .expect("the current password hash");
    assert_eq!(session.account_id, account.id);
}

#[tokio::test]
async fn checked_session_creation_rejects_a_moved_address() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("moved@example.com", "Moved", "hash", false, 1)
        .await
        .expect("an Account");
    let caller = store
        .create_session(account.id, "browser", "", &[7_u8; 32])
        .await
        .expect("the caller Session");
    let created = store
        .create_session_checked(
            account.id,
            "hash",
            Some("moved@example.com"),
            "browser",
            "",
            &[8_u8; 32],
        )
        .await
        .expect("the proved address issues a Session");
    assert_eq!(created.account_id, account.id);

    store
        .change_email(account.id, caller.id, "elsewhere@example.com")
        .await
        .expect("the direct change")
        .expect("the unverified Account moved");

    let refused = store
        .create_session_checked(
            account.id,
            "hash",
            Some("moved@example.com"),
            "browser",
            "",
            &[9_u8; 32],
        )
        .await;
    assert!(
        matches!(refused, Err(HostError::AccountDisabled)),
        "{refused:?}"
    );
    assert!(
        store
            .authenticate(&[9_u8; 32])
            .await
            .expect("the refused Session")
            .is_none()
    );
    store
        .create_session_checked(
            account.id,
            "hash",
            Some("elsewhere@example.com"),
            "browser",
            "",
            &[10_u8; 32],
        )
        .await
        .expect("the current address still issues a Session");
}

#[tokio::test]
async fn a_new_email_code_replaces_the_unused_one_and_cannot_be_reused() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let first = store
        .create_email_code(
            "invite",
            "Member@Example.com",
            std::time::Duration::from_secs(60),
        )
        .await
        .expect("the first code");
    let second = store
        .create_email_code(
            "invite",
            "member@example.com",
            std::time::Duration::from_secs(60),
        )
        .await
        .expect("the replacement code");
    assert!(
        !store
            .consume_email_code("invite", "member@example.com", &first)
            .await
            .expect("the replaced code")
    );
    assert!(
        store
            .consume_email_code("invite", "member@example.com", &second)
            .await
            .expect("the live code")
    );
    assert!(
        !store
            .consume_email_code("invite", "member@example.com", &second)
            .await
            .expect("the used code")
    );
}

#[tokio::test]
async fn five_wrong_attempts_lock_an_email_code() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let code = store
        .create_email_code("reset", "member@example.com", Duration::from_secs(60))
        .await
        .expect("an email code");
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        assert!(
            !store
                .consume_email_code("reset", "member@example.com", wrong)
                .await
                .expect("a wrong code")
        );
    }
    assert!(
        !store
            .consume_email_code("reset", "member@example.com", &code)
            .await
            .expect("the locked code")
    );
}

#[tokio::test]
async fn an_expired_email_code_cannot_be_used() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let code = store
        .create_email_code("reset", "member@example.com", Duration::ZERO)
        .await
        .expect("an expired email code");
    assert!(
        !store
            .consume_email_code("reset", "member@example.com", &code)
            .await
            .expect("the expired code")
    );
}

#[tokio::test]
async fn a_reservation_holds_the_last_slot() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("an account");
    store
        .reserve_space(neha::id::Id::new(), "one", "One", account.id, 1, None)
        .await
        .expect("the first Space");
    let second = store
        .reserve_space(neha::id::Id::new(), "two", "Two", account.id, 1, None)
        .await;
    assert!(matches!(second, Err(HostError::Quota)), "{second:?}");
}

#[tokio::test]
async fn deleting_a_space_rechecks_its_name_in_the_write_transaction() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("an account");
    let space_id = neha::id::Id::new();
    store
        .reserve_space(space_id, "rename-race", "Before", owner.id, 1, None)
        .await
        .expect("the Space");
    let refused = store
        .delete_space(
            space_id,
            owner.id,
            "Before",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await;
    assert!(
        matches!(refused, Err(HostError::SpaceNotFound)),
        "{refused:?}"
    );
    store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    let empty = store
        .delete_space(
            space_id,
            owner.id,
            "",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await;
    assert!(
        matches!(empty, Err(HostError::ConfirmationMismatch)),
        "{empty:?}"
    );
    store
        .rename_space(space_id, owner.id, "After")
        .await
        .expect("the concurrent rename");

    let refused = store
        .delete_space(
            space_id,
            owner.id,
            "Before",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await;
    assert!(
        matches!(refused, Err(HostError::ConfirmationMismatch)),
        "{refused:?}"
    );
    let space = store
        .space(space_id)
        .await
        .expect("the Space")
        .expect("the retained Space");
    assert_eq!(space.name, "After");
    assert_eq!(space.status, "active");
    assert_eq!(space.deleted_at, None);
    assert!(
        !store
            .sealed_address("rename-race")
            .await
            .expect("the address")
    );

    let deleted = store
        .delete_space(
            space_id,
            owner.id,
            "After",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await
        .expect("the current name confirms the deletion");
    assert_eq!(deleted.status, "deleted");
    assert!(deleted.deleted_at.is_some());
    let repeated = store
        .delete_space(
            space_id,
            owner.id,
            "After",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await;
    assert!(
        matches!(repeated, Err(HostError::SpaceNotFound)),
        "{repeated:?}"
    );
}

#[tokio::test]
async fn restoring_a_space_requires_the_retention_window_and_keeps_its_address_sealed() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 2)
        .await
        .expect("an account");
    let fresh_id = neha::id::Id::new();
    let expired_id = neha::id::Id::new();
    for (id, address) in [(fresh_id, "fresh"), (expired_id, "expired")] {
        store
            .reserve_space(id, address, address, owner.id, 2, None)
            .await
            .expect("the Space");
        store.activate_space(id).await.expect("the active Space");
        store
            .delete_space(
                id,
                owner.id,
                address,
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await
            .expect("the deleted Space");
    }
    let now = neha::time::Timestamp::now().as_microseconds();
    let retention = i64::try_from(super::DELETED_SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
    sqlx::query("UPDATE spaces SET deleted_at = ? WHERE id = ?")
        .bind(now.saturating_sub(retention).saturating_sub(1))
        .bind(expired_id.to_string())
        .execute(&store.pool)
        .await
        .expect("the aged deletion");

    assert!(matches!(
        store.restore_deleted_space(expired_id).await,
        Err(HostError::SpaceNotFound)
    ));
    let restored = store
        .restore_deleted_space(fresh_id)
        .await
        .expect("the retained Space");
    assert_eq!(restored.status, "active");
    assert_eq!(restored.deleted_at, None);
    assert!(
        store
            .sealed_address("fresh")
            .await
            .expect("the sealed address")
    );
    assert!(matches!(
        store.restore_deleted_space(fresh_id).await,
        Err(HostError::SpaceNotFound)
    ));
    let deleted = store.deleted_spaces().await.expect("the deleted Spaces");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, expired_id);
}

#[tokio::test]
async fn releasing_an_address_does_not_free_one_owned_by_a_space_row() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_account("owner@example.com", "Owner", "hash", false, 1)
        .await
        .expect("an account");
    let id = neha::id::Id::new();
    store
        .reserve_space(id, "work", "Work", owner.id, 1, None)
        .await
        .expect("the Space");
    store.activate_space(id).await.expect("the active Space");
    store
        .delete_space(
            id,
            owner.id,
            "Work",
            neha::time::Timestamp::now().as_microseconds(),
        )
        .await
        .expect("the deleted Space");

    assert!(
        store
            .release_sealed_address("work")
            .await
            .expect("the release")
    );
    assert!(!store.address_free("work").await.expect("the owned address"));
    assert!(
        !store
            .release_sealed_address("work")
            .await
            .expect("the repeated release")
    );
    store
        .restore_deleted_space(id)
        .await
        .expect("the restored Space");
    assert!(
        !store
            .address_free("work")
            .await
            .expect("the restored address")
    );
}

#[tokio::test]
async fn a_deployment_capacity_refuses_one_more_space() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let first = store
        .create_account("first@example.com", "First", "hash", false, 10)
        .await
        .expect("a first account");
    let second = store
        .create_account("second@example.com", "Second", "hash", false, 10)
        .await
        .expect("a second account");
    store
        .reserve_space(neha::id::Id::new(), "one", "One", first.id, 10, Some(1))
        .await
        .expect("the first Space");
    let refused = store
        .reserve_space(neha::id::Id::new(), "two", "Two", second.id, 10, Some(1))
        .await;
    assert!(matches!(refused, Err(HostError::Capacity)), "{refused:?}");
}

#[tokio::test]
async fn local_accounts_use_ascii_case_folded_usernames_and_nullable_email() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let local = store
        .create_local_account("Alice", "Alice", "hash", false, 1)
        .await
        .expect("a Local Account");
    assert_eq!(local.email, None);
    assert_eq!(local.username.as_deref(), Some("alice"));
    let (found, hash) = store
        .account_by_username("ALICE")
        .await
        .expect("the username lookup")
        .expect("the Local Account");
    assert_eq!(found.id, local.id);
    assert_eq!(hash, "hash");
    assert!(matches!(
        store
            .create_local_account("alice", "Duplicate", "hash", false, 1)
            .await,
        Err(HostError::UsernameTaken)
    ));

    let upper_unicode = store
        .create_local_account("Ä", "Upper", "hash", false, 1)
        .await
        .expect("an uppercase non-ASCII username");
    let lower_unicode = store
        .create_local_account("ä", "Lower", "hash", false, 1)
        .await
        .expect("ASCII folding leaves non-ASCII case distinct");
    assert_ne!(upper_unicode.id, lower_unicode.id);
    for invalid in ["", " leading", "trailing ", "bad\nname", "bad\tname"] {
        assert!(matches!(
            store
                .create_local_account(invalid, "Invalid", "hash", false, 1)
                .await,
            Err(HostError::InvalidUsername(_))
        ));
    }
    assert!(matches!(
        store
            .create_local_account(&"x".repeat(65), "Invalid", "hash", false, 1)
            .await,
        Err(HostError::InvalidUsername(_))
    ));

    let emailed = store
        .create_account(" Member@Example.COM ", "Member", "hash", false, 1)
        .await
        .expect("an email Account");
    assert_eq!(emailed.email.as_deref(), Some("member@example.com"));
    assert_eq!(emailed.username, None);
    assert_eq!(
        store
            .account_by_email("MEMBER@example.com")
            .await
            .expect("the email lookup")
            .expect("the email Account")
            .0
            .id,
        emailed.id
    );
    let no_identifier = sqlx::query(
        "INSERT INTO accounts \
         (id, display_name, password_hash, is_operator, space_quota, created_at) \
         VALUES (?, 'No identifier', 'hash', 0, 0, 1)",
    )
    .bind(neha::id::Id::new().to_string())
    .execute(&store.pool)
    .await;
    assert!(no_identifier.is_err(), "the identifier CHECK must hold");
}

#[tokio::test]
async fn a_v10_database_gains_usernames_session_metadata_and_invitation_labels() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(host.join("host.db"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a v10 database");
    sqlx::query(
        "CREATE TABLE accounts (\
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
             display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
             is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
             status TEXT NOT NULL DEFAULT 'active', email_verified INTEGER NOT NULL DEFAULT 0, \
             created_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v10 Accounts table");
    sqlx::query(
        "CREATE TABLE sessions (\
             id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
             account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
             created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .expect("the v10 Sessions table");
    sqlx::query(
        "CREATE TABLE space_invitations (\
             id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
             created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
             revoked_at INTEGER)",
    )
    .execute(&pool)
    .await
    .expect("the v10 Space invitations table");
    let account_id = neha::id::Id::new();
    let session_id = neha::id::Id::new();
    let invitation_id = neha::id::Id::new();
    let space_id = neha::id::Id::new();
    let token_hash = [7_u8; 32];
    let invitation_token = "a".repeat(43);
    let invitation_hash = super::hash_token(&invitation_token);
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts \
         (id, email, display_name, password_hash, is_operator, space_quota, status, \
          email_verified, created_at) \
         VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, 'active', 1, ?)",
    )
    .bind(account_id.to_string())
    .bind(now)
    .execute(&pool)
    .await
    .expect("the existing Account");
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES (?, ?, ?, 'cli', 'Workstation', ?, ?)",
    )
    .bind(session_id.to_string())
    .bind(token_hash.as_slice())
    .bind(account_id.to_string())
    .bind(now - 1)
    .bind(now)
    .execute(&pool)
    .await
    .expect("the existing Session");
    sqlx::query(
        "INSERT INTO space_invitations \
         (id, token_hash, space_id, created_by, created_at, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(invitation_id.to_string())
    .bind(invitation_hash.as_slice())
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .bind(now - 1)
    .bind(now + 60_000_000)
    .execute(&pool)
    .await
    .expect("the existing invitation");
    sqlx::query("PRAGMA user_version = 10")
        .execute(&pool)
        .await
        .expect("the v10 version");
    pool.close().await;

    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the migrated store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let account = store
        .account(account_id)
        .await
        .expect("the Account")
        .expect("the preserved Account");
    assert_eq!(account.email.as_deref(), Some("owner@example.com"));
    assert_eq!(account.username, None);
    assert!(account.email_verified);
    let (authenticated, session) = store
        .authenticate(&token_hash)
        .await
        .expect("the preserved Session")
        .expect("the live Session");
    assert_eq!(authenticated.id, account_id);
    assert_eq!(session.id, session_id);
    assert_eq!(session.kind, "cli");
    assert_eq!(session.name, "Workstation");
    assert_eq!(session.passkey_id, None);
    let invitation = store
        .space_invitation(&invitation_token)
        .await
        .expect("the invitation")
        .expect("the preserved invitation");
    assert_eq!(invitation.id, invitation_id);
    assert_eq!(invitation.space_id, space_id);
    assert_eq!(invitation.label, None);
    let account_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('accounts')")
            .fetch_all(&store.pool)
            .await
            .expect("the Account columns");
    assert!(account_columns.iter().any(|column| column == "username"));
    let session_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('sessions')")
            .fetch_all(&store.pool)
            .await
            .expect("the Session columns");
    assert!(session_columns.iter().any(|column| column == "passkey_id"));
    let invitation_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
            .fetch_all(&store.pool)
            .await
            .expect("the invitation columns");
    assert!(invitation_columns.iter().any(|column| column == "label"));
    for table in ["passkeys", "authenticators", "device_logins"] {
        let exists: Option<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_one(&store.pool)
                .await
                .expect("the security table");
        assert_eq!(exists.as_deref(), Some(table));
    }
    store
        .create_local_account("local", "Local", "hash", false, 1)
        .await
        .expect("the migrated schema accepts a Local Account");
}

#[tokio::test]
async fn a_v11_database_gains_security_tables_without_losing_rows() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the current store");
    let account = store
        .create_local_account("alice", "Alice", "hash", false, 1)
        .await
        .expect("the Account");
    let session = store
        .create_session(account.id, "browser", "Web", &[11; 32])
        .await
        .expect("the Session");
    for statement in [
        "DROP INDEX device_logins_code_hash",
        "DROP TABLE device_logins",
        "DROP TABLE authenticators",
        "DROP TABLE passkeys",
        "PRAGMA user_version = 11",
    ] {
        sqlx::query(statement)
            .execute(&store.pool)
            .await
            .expect("downgrade");
    }
    store.pool.close().await;

    let upgraded = SqliteHostStore::open(directory.path())
        .await
        .expect("the upgraded store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&upgraded.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(
        upgraded
            .account(account.id)
            .await
            .expect("Account")
            .expect("preserved Account")
            .id,
        account.id
    );
    assert_eq!(
        upgraded
            .authenticate(&[11; 32])
            .await
            .expect("Session")
            .expect("preserved Session")
            .1
            .id,
        session.id
    );
    assert!(
        upgraded
            .passkeys(account.id)
            .await
            .expect("passkeys")
            .is_empty()
    );
    assert!(
        upgraded
            .authenticator(account.id)
            .await
            .expect("Authenticator")
            .is_none()
    );
}

#[tokio::test]
async fn control_plane_security_storage_contract() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the Host store");
    let store = crate::hosting::store::HostStore::from_backend(std::sync::Arc::new(store));
    super::super::security_tests::passkey_contract(&store).await;
    super::super::security_tests::authenticator_contract(&store).await;
    super::super::security_tests::device_login_contract(&store).await;
    super::super::security_tests::compute_billing_contract(&store).await;
}

#[tokio::test]
async fn sessions_for_returns_only_live_sessions_with_client_metadata() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_local_account("alice", "Alice", "hash", false, 1)
        .await
        .expect("a Local Account");
    let live = store
        .create_session(account.id, "browser", "Web", &[1; 32])
        .await
        .expect("a live Session");
    let idle = store
        .create_session(account.id, "cli", "Old", &[2; 32])
        .await
        .expect("an idle Session");
    let aged = store
        .create_session(account.id, "cli", "Aged", &[3; 32])
        .await
        .expect("an aged Session");
    let now = neha::time::Timestamp::now().as_microseconds();
    let idle_cutoff =
        now.saturating_sub(neha_space::identity::SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000));
    let age_cutoff =
        now.saturating_sub(neha_space::identity::SESSION_AGE_TTL_SECS.saturating_mul(1_000_000));
    sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ?")
        .bind(idle_cutoff - 1)
        .bind(idle.id.to_string())
        .execute(&store.pool)
        .await
        .expect("the idle timestamp");
    sqlx::query("UPDATE sessions SET created_at = ? WHERE id = ?")
        .bind(age_cutoff - 1)
        .bind(aged.id.to_string())
        .execute(&store.pool)
        .await
        .expect("the aged timestamp");
    sqlx::query("UPDATE sessions SET passkey_id = ? WHERE id = ?")
        .bind([9_u8; 16].as_slice())
        .bind(live.id.to_string())
        .execute(&store.pool)
        .await
        .expect("the passkey binding");
    let sessions = store.sessions_for(account.id).await.expect("live Sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, live.id);
    assert_eq!(sessions[0].kind, "browser");
    assert_eq!(sessions[0].name, "Web");
    assert_eq!(sessions[0].passkey_id, Some(vec![9; 16]));
    let (_, authenticated) = store
        .authenticate(&[1; 32])
        .await
        .expect("authentication")
        .expect("the live Session");
    assert_eq!(authenticated.kind, "browser");
    assert_eq!(authenticated.name, "Web");
    assert_eq!(authenticated.passkey_id, Some(vec![9; 16]));
}

#[tokio::test]
async fn a_local_space_invitation_creates_a_username_account_and_membership() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let owner = store
        .create_local_account("owner", "Owner", "hash", true, 1)
        .await
        .expect("the Owner");
    let space_id = neha::id::Id::new();
    store
        .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    let (token, invitation) = store
        .create_space_invitation(owner.id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("the invitation");
    let (account, session, joined) = store
        .register_local_space_account(&token, "Colleague", "Colleague", "hash", &[4; 32])
        .await
        .expect("the Local registration");
    assert_eq!(joined, space_id);
    assert_eq!(invitation.space_id, space_id);
    assert_eq!(account.email, None);
    assert_eq!(account.username.as_deref(), Some("colleague"));
    assert_eq!(session.kind, "space-invitation");
    assert_eq!(session.name, "Space invitation");
    assert_eq!(
        store
            .space_role(space_id, account.id)
            .await
            .expect("the role")
            .as_deref(),
        Some("member")
    );
    let (second_token, _) = store
        .create_space_invitation(owner.id, space_id, Duration::from_secs(60), None, 1)
        .await
        .expect("another invitation");
    assert!(matches!(
        store
            .register_local_space_account(
                &second_token,
                "COLLEAGUE",
                "Duplicate",
                "hash",
                &[5; 32],
            )
            .await,
        Err(HostError::UsernameTaken)
    ));
}

#[tokio::test]
async fn v12_host_db_without_directory_watermark_and_subject_columns_upgrades_idempotently() {
    use sqlx::Connection as _;

    let directory = tempfile::tempdir().expect("a temporary directory");
    let host_dir = directory.path().join("host");
    std::fs::create_dir_all(&host_dir).expect("the host directory");
    let db_path = host_dir.join(super::DATABASE_FILE);
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true);
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("a raw sqlite connection");
    // Simulate a pre-N5-3-PR2 v12 Host SQLite DB (missing spaces.directory_synced_seq,
    // space_members.subject, and the two partial subject indexes).
    for statement in super::SCHEMA {
        let legacy = statement
            .replace(", directory_synced_seq INTEGER", "")
            .replace(", subject TEXT", "");
        sqlx::query(sqlx::AssertSqlSafe(legacy))
            .execute(&mut conn)
            .await
            .expect("the legacy v12 schema");
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {}",
        super::SCHEMA_VERSION
    )))
    .execute(&mut conn)
    .await
    .expect("user_version = 12");
    let owner_id = neha::id::Id::new();
    let space_id = neha::id::Id::new();
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO accounts (id, email, display_name, password_hash, is_operator, space_quota, \
         email_verified, created_at) VALUES (?, 'legacy@example.com', 'Legacy', 'hash', 1, 1, 1, ?)",
    )
    .bind(owner_id.to_string())
    .bind(now)
    .execute(&mut conn)
    .await
    .expect("legacy account");
    sqlx::query(
        "INSERT INTO spaces (id, address, name, owner_account_id, status, created_at) \
         VALUES (?, 'legacy', 'Legacy', ?, 'active', ?)",
    )
    .bind(space_id.to_string())
    .bind(owner_id.to_string())
    .bind(now)
    .execute(&mut conn)
    .await
    .expect("legacy space");
    sqlx::query(
        "INSERT INTO space_members (space_id, account_id, role, created_at) \
         VALUES (?, ?, 'owner', ?)",
    )
    .bind(space_id.to_string())
    .bind(owner_id.to_string())
    .bind(now)
    .execute(&mut conn)
    .await
    .expect("legacy membership");
    conn.close().await.expect("close legacy conn");

    // Re-opening via SqliteHostStore must add both columns and both partial indexes
    // idempotently while keeping SCHEMA_VERSION = 12 and preserving existing rows.
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("upgraded v12 host store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(version, super::SCHEMA_VERSION);
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' \
         AND name IN ('space_members_space_subject', 'space_members_subject') ORDER BY name",
    )
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert_eq!(
        indexes,
        vec![
            "space_members_space_subject".to_owned(),
            "space_members_subject".to_owned(),
        ]
    );
    let space = store
        .space(space_id)
        .await
        .unwrap()
        .expect("preserved space");
    assert_eq!(space.directory_synced_seq, None);
    assert_eq!(
        store
            .unbackfilled_space_member_accounts(space_id)
            .await
            .unwrap(),
        vec![owner_id]
    );
    let key = [11_u8; 32];
    store.set_subject_key(key);
    let subject = crate::hosting::store::pairwise_subject(&key, space_id, owner_id);
    assert_eq!(
        store
            .set_space_member_subjects(space_id, &[(owner_id, subject.clone())])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .member_active_by_subject(space_id, &subject)
            .await
            .unwrap(),
        Some(true)
    );
    // Re-opening a second time is a clean idempotent no-op.
    drop(store);
    let reopened = SqliteHostStore::open(directory.path())
        .await
        .expect("reopened v12 host store");
    assert_eq!(
        reopened
            .account_by_space_subject(space_id, &subject)
            .await
            .unwrap(),
        Some(owner_id)
    );
}

#[tokio::test]
async fn a_v12_database_gains_hosted_compute_billing_without_losing_credit_rows() {
    use neha_space::server::{ComputeUsageDebit, DeploymentUsageDebit};

    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the current Host store");
    let space = neha::id::Id::new();
    let operator = neha::id::Id::new();
    store
        .grant_space_credit(space, 5_000, Some("seed"), operator)
        .await
        .expect("an existing credit grant");
    store
        .record_deployment_usage(&DeploymentUsageDebit {
            idempotency_key: format!("{space}:run:call:0"),
            space_id: space,
            provider_id: neha::id::Id::new(),
            model_id: None,
            model_name: "model".to_owned(),
            usage: neha::usage::Usage::default(),
            cost_micro_usd: 1_000,
            cache_savings_micro_usd: 0,
            created_at: 10,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-10".to_owned(),
        })
        .await
        .expect("an existing Model debit");
    // Return the database to the pre-Hosted-Compute v12 shape: the schema
    // version stays 12 and only the additive objects disappear.
    for statement in [
        "DROP INDEX host_deployment_compute_usage_created",
        "DROP INDEX host_deployment_compute_usage_space_created",
        "DROP TABLE host_deployment_compute_usage",
        "ALTER TABLE host_deployment_config \
         DROP COLUMN hosted_compute_rate_micro_usd_per_hour",
        "ALTER TABLE host_deployment_config DROP COLUMN hosted_compute_paused",
        "ALTER TABLE host_deployment_config \
         DROP COLUMN hosted_compute_rate_configured",
        "ALTER TABLE host_space_credits DROP COLUMN compute_spent_micro_usd",
    ] {
        sqlx::query(statement)
            .execute(&store.pool)
            .await
            .expect("downgrade");
    }
    store.pool.close().await;

    let upgraded = SqliteHostStore::open(directory.path())
        .await
        .expect("the upgraded store");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&upgraded.pool)
        .await
        .expect("the schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let config = upgraded
        .deployment_config()
        .await
        .expect("the upgraded config");
    assert_eq!(config.hosted_compute_rate_micro_usd_per_hour, 0);
    assert!(!config.hosted_compute_rate_configured);
    assert!(!config.hosted_compute_paused);
    let credit = upgraded
        .space_credit(space)
        .await
        .expect("the credit read")
        .expect("the preserved credit row");
    assert_eq!(credit.granted_micro_usd, 5_000);
    assert_eq!(credit.spent_micro_usd, 1_000);
    assert_eq!(
        credit.compute_spent_micro_usd, 0,
        "pre-existing spend is Model spend"
    );
    let record = upgraded
        .record_host_compute_usage(&ComputeUsageDebit {
            idempotency_key: format!("compute:{space}:session:0"),
            space_id: space,
            computer_id: neha::id::Id::new(),
            session_id: "session".to_owned(),
            slice_index: 0,
            duration_seconds: 60,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 1_000,
            created_at: 20,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-10".to_owned(),
        })
        .await
        .expect("a Hosted Compute debit on the upgraded table");
    assert_eq!(record.spent_micro_usd, 2_000);
    assert_eq!(record.compute_spent_micro_usd, 1_000);
    drop(upgraded);

    // Re-opening is a clean idempotent no-op and keeps the new shape.
    let reopened = SqliteHostStore::open(directory.path())
        .await
        .expect("the reopened store");
    let config = reopened
        .deployment_config()
        .await
        .expect("the reopened config");
    assert_eq!(config.hosted_compute_rate_micro_usd_per_hour, 0);
    assert!(!config.hosted_compute_rate_configured);
    assert_eq!(
        reopened
            .space_credit(space)
            .await
            .expect("the reopened credit")
            .expect("the credit row")
            .compute_spent_micro_usd,
        1_000
    );
}

#[tokio::test]
async fn a_legacy_rate_marker_keeps_every_persisted_rate_authoritative() {
    // Both an old $0 (Free) and an old priced row were the Operator's choice;
    // the environment default must not rewrite either after the marker lands.
    for legacy_rate in [0, 60_000] {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = SqliteHostStore::open(directory.path())
            .await
            .expect("the current Host store");
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, hosted_compute_rate_micro_usd_per_hour, \
              hosted_compute_paused, default_initial_credit_micro_usd, updated_at) \
             VALUES ('default', 0, ?, 0, 0, 1)",
        )
        .bind(i64::try_from(legacy_rate).unwrap())
        .execute(&store.pool)
        .await
        .expect("a pre-marker configuration row");
        // Return the table to the build before the explicit-setting marker.
        sqlx::query(
            "ALTER TABLE host_deployment_config \
             DROP COLUMN hosted_compute_rate_configured",
        )
        .execute(&store.pool)
        .await
        .expect("the pre-marker shape");
        store.pool.close().await;

        let upgraded = SqliteHostStore::open(directory.path())
            .await
            .expect("the upgraded store");
        let config = upgraded
            .deployment_config()
            .await
            .expect("the upgraded config");
        assert_eq!(
            config.hosted_compute_rate_micro_usd_per_hour, legacy_rate,
            "the legacy value is preserved"
        );
        assert!(
            config.hosted_compute_rate_configured,
            "a legacy rate, including $0, is an explicit setting"
        );
        assert_eq!(
            config
                .with_rate_default(Some("0.065"))
                .hosted_compute_rate_micro_usd_per_hour,
            legacy_rate,
            "the deployment default cannot override a legacy explicit rate"
        );
    }
}

#[tokio::test]
async fn a_fresh_rate_row_still_follows_the_deployment_default() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the current Host store");
    store
        .set_deployment_config(&HostDeploymentConfig {
            updated_at: 1,
            ..HostDeploymentConfig::default()
        })
        .await
        .expect("a fresh configuration row");
    store.pool.close().await;

    // The marker exists, so no migration rewrites the fresh row.
    let reopened = SqliteHostStore::open(directory.path())
        .await
        .expect("the reopened store");
    let config = reopened
        .deployment_config()
        .await
        .expect("the reopened config");
    assert!(
        !config.hosted_compute_rate_configured,
        "a fresh row has no explicit rate yet"
    );
    assert_eq!(
        config
            .with_rate_default(Some("0.065"))
            .hosted_compute_rate_micro_usd_per_hour,
        65_000,
        "the deployment default still supplies an unconfigured rate"
    );
}

/// An admission-setting write must never freeze the environment rate default.
///
/// `update_admission_settings` reads the effective configuration, changes one
/// field, and writes the whole struct back. The read merged
/// `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` into the rate while
/// `hosted_compute_rate_configured` stayed false, so without a write-entry
/// invariant the row would keep billing that environment value forever.
///
/// The environment mutation runs in a child process, like the proxy probes, so
/// a concurrently running test never observes the temporary default.
#[tokio::test]
async fn changing_admission_settings_does_not_freeze_the_environment_rate_default() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let write = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "--exact",
            "hosting::store::sqlite::tests::environment_rate_default_write_probe_child",
            "--nocapture",
        ])
        .env("NEHA_TEST_HOST_RATE_WRITE_PROBE", "write")
        .env("NEHA_TEST_HOST_RATE_WRITE_DIR", directory.path())
        .env("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR", "0.065")
        .output()
        .expect("the write probe child");
    assert!(
        write.status.success(),
        "the admission-settings write probe failed: {}\n{}",
        String::from_utf8_lossy(&write.stdout),
        String::from_utf8_lossy(&write.stderr)
    );
    assert!(
        String::from_utf8_lossy(&write.stdout).contains("1 passed"),
        "the write probe child did not run: {}",
        String::from_utf8_lossy(&write.stdout)
    );

    let verify = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "--exact",
            "hosting::store::sqlite::tests::environment_rate_default_write_probe_child",
            "--nocapture",
        ])
        .env("NEHA_TEST_HOST_RATE_WRITE_PROBE", "verify")
        .env("NEHA_TEST_HOST_RATE_WRITE_DIR", directory.path())
        .env_remove("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
        .output()
        .expect("the verify probe child");
    assert!(
        verify.status.success(),
        "the admission-settings verify probe failed: {}\n{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("1 passed"),
        "the verify probe child did not run: {}",
        String::from_utf8_lossy(&verify.stdout)
    );
}

#[tokio::test]
async fn environment_rate_default_write_probe_child() {
    let Ok(phase) = std::env::var("NEHA_TEST_HOST_RATE_WRITE_PROBE") else {
        return;
    };
    let directory = std::path::PathBuf::from(
        std::env::var_os("NEHA_TEST_HOST_RATE_WRITE_DIR").expect("probe directory"),
    );

    let store = SqliteHostStore::open(&directory)
        .await
        .expect("the Host store");

    match phase.as_str() {
        "write" => {
            let mut config = store
                .deployment_config()
                .await
                .expect("the environment-merged config");
            assert_eq!(
                config.hosted_compute_rate_micro_usd_per_hour, 65_000,
                "an unconfigured deployment follows the environment default"
            );
            assert!(!config.hosted_compute_rate_configured);

            config.registration_mode = Some(crate::RegistrationMode::Open);
            config.updated_at = 2;
            store
                .set_deployment_config(&config)
                .await
                .expect("the admission settings write");
            let stored: i64 = sqlx::query_scalar(
                "SELECT hosted_compute_rate_micro_usd_per_hour FROM host_deployment_config \
                 WHERE config_key = 'default'",
            )
            .fetch_one(&store.pool)
            .await
            .expect("the stored rate");
            assert_eq!(
                stored, 0,
                "the write entry persists an unconfigured rate as Free"
            );
        }
        "verify" => {
            let reread = store
                .deployment_config()
                .await
                .expect("the config after the default is gone");
            assert_eq!(
                reread.hosted_compute_rate_micro_usd_per_hour, 0,
                "removing the environment default leaves Hosted Compute Free"
            );
            assert!(!reread.hosted_compute_rate_configured);
            assert_eq!(
                reread.registration_mode,
                Some(crate::RegistrationMode::Open)
            );
        }
        other => panic!("unexpected probe phase: {other}"),
    }
}

#[tokio::test]
async fn a_free_compute_slice_never_fabricates_a_credit_row() {
    use neha_space::server::ComputeUsageDebit;

    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("the Host store");
    let space = neha::id::Id::new();
    assert!(
        store.space_credit(space).await.unwrap().is_none(),
        "a Space without credit starts absent"
    );
    let debit = |session: &str, cost_micro_usd: u64| ComputeUsageDebit {
        idempotency_key: format!("compute:{space}:{session}:0"),
        space_id: space,
        computer_id: neha::id::Id::new(),
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: 60,
        rate_micro_usd_per_hour: 0,
        cost_micro_usd,
        created_at: 10,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
    };
    let record = store
        .record_host_compute_usage(&debit("free", 0))
        .await
        .expect("a Free slice");
    assert_eq!(record.spent_micro_usd, 0);
    assert_eq!(record.compute_spent_micro_usd, 0);
    assert!(
        store.space_credit(space).await.unwrap().is_none(),
        "a $0 slice must not turn an absent balance into an exhausted one"
    );

    // A paid slice still opens the balance row.
    store
        .record_host_compute_usage(&debit("paid", 1_000))
        .await
        .expect("a paid slice");
    let credit = store
        .space_credit(space)
        .await
        .unwrap()
        .expect("the paid slice opened the balance");
    assert_eq!(credit.spent_micro_usd, 1_000);
    assert_eq!(credit.compute_spent_micro_usd, 1_000);
}

#[tokio::test]
async fn an_offline_recovery_refuses_a_newer_host_schema_without_writing() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let host = directory.path().join("host");
    std::fs::create_dir_all(&host).expect("a host directory");
    let database = host.join("host.db");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&database)
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("a newer database");
    sqlx::query("CREATE TABLE accounts (id TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .expect("an accounts table");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {}",
        SCHEMA_VERSION + 1
    )))
    .execute(&pool)
    .await
    .expect("a newer schema version");
    pool.close().await;
    let before = std::fs::read(&database).expect("the database bytes");

    let refused = crate::hosting::store::HostStore::open_offline(directory.path()).await;
    assert!(matches!(
        refused,
        Err(HostError::Invalid(message)) if message.contains("newer than this build")
    ));
    assert_eq!(
        std::fs::read(&database).expect("the database bytes"),
        before,
        "a refused recovery never writes the database"
    );
}

#[tokio::test]
async fn change_email_keeps_the_caller_and_revokes_other_root_and_space_sessions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("an Account");
    let caller = store
        .create_session(account.id, "browser", "", &[1_u8; 32])
        .await
        .expect("the calling Session");
    let other = store
        .create_session(account.id, "cli", "Workstation", &[2_u8; 32])
        .await
        .expect("another Session");
    let space = neha::id::Id::new();
    store
        .insert_space(space, "change-email", "Change", account.id)
        .await
        .expect("a Space");
    store.activate_space(space).await.expect("the active Space");
    store
        .issue_space_session(space, account.id, caller.id)
        .await
        .expect("the caller's Space credential");
    store
        .issue_space_session(space, account.id, other.id)
        .await
        .expect("the other Session's Space credential");
    let bystander = store
        .create_account("bystander@example.com", "Bystander", "hash", false, 1)
        .await
        .expect("another Account");
    let bystander_session = store
        .create_session(bystander.id, "browser", "", &[3_u8; 32])
        .await
        .expect("the bystander Session");

    let (changed, revoked) = store
        .change_email(account.id, caller.id, "New@Example.com")
        .await
        .expect("the email change")
        .expect("the updated Account and revoked Sessions");
    assert_eq!(changed.account.email.as_deref(), Some("new@example.com"));
    assert!(
        !changed.account.email_verified,
        "a proof-free change leaves the address unverified"
    );
    assert_eq!(changed.previous_email, "member@example.com");
    assert!(!changed.previous_verified);
    assert_eq!(revoked.account_id, account.id);
    assert_eq!(revoked.sessions, [other.id]);
    assert_eq!(revoked.credentials, [(space, other.id)]);

    assert!(
        store
            .authenticate(&[1_u8; 32])
            .await
            .expect("the calling Session")
            .is_some(),
        "the calling Session must survive"
    );
    assert!(
        store
            .authenticate(&[2_u8; 32])
            .await
            .expect("the other Session")
            .is_none(),
        "the other root Session must be gone"
    );
    assert_eq!(
        store.session_ids(account.id).await.expect("sessions"),
        [caller.id]
    );
    assert_eq!(
        store.session_ids(bystander.id).await.expect("sessions"),
        [bystander_session.id],
        "another Account keeps every Session"
    );
    let space_sessions: Vec<String> =
        sqlx::query_scalar("SELECT host_session_id FROM space_sessions WHERE account_id = ?")
            .bind(account.id.to_string())
            .fetch_all(&store.pool)
            .await
            .expect("the Space credentials");
    assert_eq!(
        space_sessions,
        [caller.id.to_string()],
        "only the caller's Space credential survives"
    );
    let (reloaded, _) = store
        .account_by_email("new@example.com")
        .await
        .expect("the Account")
        .expect("the Account");
    assert_eq!(reloaded.id, account.id);
    assert!(
        store
            .account_by_email("member@example.com")
            .await
            .expect("the old address")
            .is_none(),
        "the old address becomes free"
    );

    let returned = store
        .change_email(account.id, other.id, "unused@example.com")
        .await;
    assert!(
        matches!(
            returned,
            Err(HostError::Invalid(ref reason)) if reason == "the session is no longer active"
        ),
        "{returned:?}"
    );
}

#[tokio::test]
async fn change_email_to_an_address_owned_by_another_account_is_refused() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("an Account");
    let session = store
        .create_session(account.id, "browser", "", &[4_u8; 32])
        .await
        .expect("a Session");
    let owner = store
        .create_account("taken@example.com", "Owner", "hash", false, 1)
        .await
        .expect("the Account that owns the address");

    let refused = store
        .change_email(account.id, session.id, "Taken@Example.COM")
        .await;
    assert!(matches!(refused, Err(HostError::EmailTaken)), "{refused:?}");

    let (unchanged, _) = store
        .account_by_email("member@example.com")
        .await
        .expect("the Account")
        .expect("the unchanged Account");
    assert_eq!(unchanged.email.as_deref(), Some("member@example.com"));
    assert!(!unchanged.email_verified);
    assert_eq!(
        store.session_ids(account.id).await.expect("sessions"),
        [session.id],
        "a refused change revokes nothing"
    );
    let (unchanged_owner, _) = store
        .account_by_email("taken@example.com")
        .await
        .expect("the owning Account")
        .expect("the owning Account");
    assert_eq!(unchanged_owner.id, owner.id);
}

#[tokio::test]
async fn change_email_drops_live_proofs_for_both_addresses() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("an Account");
    store
        .mark_email_verified(account.id)
        .await
        .expect("verified");
    let caller = store
        .create_session(account.id, "browser", "", &[9_u8; 32])
        .await
        .expect("the calling Session");
    let old_code = store
        .create_email_code("reset", "member@example.com", Duration::from_secs(300))
        .await
        .expect("a reset code for the old address");
    let new_code = store
        .create_email_code(
            &email_change_code_purpose(account.id),
            "new@example.com",
            Duration::from_secs(300),
        )
        .await
        .expect("a change code");

    let (changed, _) = store
        .change_email_with_code(account.id, caller.id, "new@example.com", &new_code)
        .await
        .expect("the change")
        .expect("a committed change");
    assert_eq!(changed.account.email.as_deref(), Some("new@example.com"));

    // A proof issued for either side of the move no longer verifies.
    assert!(
        !store
            .check_email_code("reset", "member@example.com", &old_code)
            .await
            .expect("a code check")
    );
    assert!(
        !store
            .check_email_code("reset", "new@example.com", &old_code)
            .await
            .expect("a code check")
    );
}

#[tokio::test]
async fn change_email_with_code_spends_the_code_and_verifies_the_new_address() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let account = store
        .create_account("member@example.com", "Member", "hash", false, 1)
        .await
        .expect("an Account");
    let caller = store
        .create_session(account.id, "browser", "", &[5_u8; 32])
        .await
        .expect("the calling Session");
    let other = store
        .create_session(account.id, "cli", "Workstation", &[6_u8; 32])
        .await
        .expect("another Session");
    let code = store
        .create_email_code(
            &email_change_code_purpose(account.id),
            "new@example.com",
            Duration::from_secs(60),
        )
        .await
        .expect("a change code");
    let wrong = format!(
        "{:06}",
        (code.parse::<u32>().expect("a six-digit code") + 1) % 1_000_000
    );

    let refused = store
        .change_email_with_code(account.id, caller.id, "new@example.com", &wrong)
        .await
        .expect("a wrong code");
    assert!(refused.is_none());
    let (unchanged, _) = store
        .account_by_email("member@example.com")
        .await
        .expect("the Account")
        .expect("the unchanged Account");
    assert_eq!(unchanged.email.as_deref(), Some("member@example.com"));
    assert!(!unchanged.email_verified);
    let mut live = store.session_ids(account.id).await.expect("sessions");
    live.sort_unstable();
    let mut expected = [caller.id, other.id];
    expected.sort_unstable();
    assert_eq!(live, expected, "a wrong code revokes nothing");

    let (updated, revoked) = store
        .change_email_with_code(account.id, caller.id, "New@Example.com", &code)
        .await
        .expect("the email change")
        .expect("the updated Account and revoked Sessions");
    assert_eq!(updated.account.email.as_deref(), Some("new@example.com"));
    assert!(updated.account.email_verified);
    assert_eq!(updated.previous_email, "member@example.com");
    assert!(!updated.previous_verified);
    assert_eq!(revoked.sessions, [other.id]);
    assert_eq!(
        store.session_ids(account.id).await.expect("sessions"),
        [caller.id]
    );
    assert!(
        store
            .account_by_email("member@example.com")
            .await
            .expect("the old address")
            .is_none()
    );

    let reused = store
        .change_email_with_code(account.id, caller.id, "new@example.com", &code)
        .await
        .expect("a reused code");
    assert!(reused.is_none(), "a spent code cannot change the address");
}

#[tokio::test]
async fn a_verified_address_cannot_change_without_proof() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = SqliteHostStore::open(directory.path())
        .await
        .expect("a host store");
    let verified = store
        .create_account("verified@example.com", "Verified", "hash", false, 1)
        .await
        .expect("a verified Account");
    let verified_session = store
        .create_session(verified.id, "browser", "", &[10_u8; 32])
        .await
        .expect("the verified caller");
    let code = store
        .create_email_code("account", "verified@example.com", Duration::from_secs(60))
        .await
        .expect("a verification code");
    assert!(
        store
            .verify_account_email(verified.id, "verified@example.com", &code)
            .await
            .expect("the verification")
            .expect("the verified Account")
            .email_verified
    );

    let refused = store
        .change_email(verified.id, verified_session.id, "verified-new@example.com")
        .await
        .expect("the refusal");
    assert!(
        refused.is_none(),
        "a verified address needs proof before it moves"
    );
    let (unchanged, _) = store
        .account_by_email("verified@example.com")
        .await
        .expect("the Account")
        .expect("the unchanged Account");
    assert_eq!(unchanged.email.as_deref(), Some("verified@example.com"));
    assert!(unchanged.email_verified);
    assert_eq!(
        store.session_ids(verified.id).await.expect("sessions"),
        [verified_session.id],
        "a refused change revokes nothing"
    );
}
