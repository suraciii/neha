//! Auxiliary state migration and restart behavior through the real service.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::post;
use neha::id::Id;
use neha_space::Identity;
use neha_space::secrets::SecretsError;
use neha_space::store::StoreError;
use serde_json::json;

use super::*;

const P256DH: &str =
    "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

async fn open_database(home: &Home) -> sqlx::SqlitePool {
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(home.db_path())
        .create_if_missing(false);
    sqlx::SqlitePool::connect_with(options).await.unwrap()
}

async fn downgrade_to_v32(home: &Home) {
    let database = open_database(home).await;
    sqlx::query("DROP TABLE push_subscriptions")
        .execute(&database)
        .await
        .unwrap();
    sqlx::query("DROP TABLE space_secrets")
        .execute(&database)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'space_scope'")
        .execute(&database)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS device_logins_unclaimed_code")
        .execute(&database)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE device_logins DROP COLUMN denied_at")
        .execute(&database)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 32")
        .execute(&database)
        .await
        .unwrap();
    database.close().await;
}

fn write_legacy_secret(home: &Home, secrets: &Secrets, relative: &str, plaintext: &[u8]) {
    let path = home.root().join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, secrets.seal_legacy_for_test(plaintext).unwrap()).unwrap();
}

fn legacy_push_json(endpoint: &str, account: Id, session: Id, auth: &str) -> String {
    json!({
        "subscriptions": [{
            "endpoint": endpoint,
            "p256dh": P256DH,
            "auth": auth,
            "account": account,
            "session": session,
        }]
    })
    .to_string()
}

async fn legacy_home_with_session() -> (tempfile::TempDir, Home, Id, Id, String) {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let account = Id::new();
    store
        .append(AppendRequest::new(
            Id::new(),
            "legacy-account".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(account),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    seed_account(&home, account, "Ada").await;
    let identity = Identity::open(&home).await.unwrap();
    let (token, session) = identity
        .issue_session(account, neha_space::identity::SessionClient::default())
        .await
        .unwrap();
    drop(identity);
    drop(store);
    downgrade_to_v32(&home).await;
    (directory, home, account, session.id, token)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_legacy_worker_token_is_discarded_and_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let computer = Id::new();
    let token_file = home
        .root()
        .join("state/workers")
        .join(format!("{computer}.token"));
    std::fs::create_dir_all(token_file.parent().unwrap()).unwrap();
    std::fs::write(&token_file, " \n\t").unwrap();
    drop(secrets);
    drop(store);
    downgrade_to_v32(&home).await;

    let running = crate::start(home.clone(), 0).await.unwrap();
    assert!(!token_file.exists(), "an empty legacy token is discarded");
    let database = open_database(&home).await;
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_secrets WHERE name = 'worker:' || ?")
            .bind(computer.to_string())
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(rows, 0, "an empty token does not become a credential");
    database.close().await;
    let first = running
        .test_fields()
        .secrets
        .worker_token(computer)
        .await
        .unwrap();
    let second = running
        .test_fields()
        .secrets
        .worker_token(computer)
        .await
        .unwrap();
    assert!(!first.is_empty());
    assert_eq!(first, second);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_import_does_not_generate_a_replacement_vapid_key() {
    let (_directory, home, account, session, _token) = legacy_home_with_session().await;
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let server = Id::new();
    let endpoint = "https://push.example.com/pending-import";
    write_legacy_secret(&home, &secrets, "secrets/vapid.key", &[7_u8; 32]);
    let corrupt = home
        .root()
        .join("secrets")
        .join(format!("mcp-{server}/space.key"));
    std::fs::create_dir_all(corrupt.parent().unwrap()).unwrap();
    std::fs::write(&corrupt, b"corrupt").unwrap();
    std::fs::write(
        home.root().join("state/push.json"),
        legacy_push_json(endpoint, account, session, AUTH),
    )
    .unwrap();
    drop(secrets);
    drop(store);

    let running = crate::start(home.clone(), 0).await.unwrap();
    let token = running
        .test_fields()
        .identity
        .issue_session(account, neha_space::identity::SessionClient::default())
        .await
        .unwrap()
        .0;
    let client = reqwest::Client::new();
    let status = client
        .get(format!("{}/api/push", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let database = open_database(&home).await;
    let vapid_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_secrets WHERE name = 'vapid'")
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(vapid_rows, 0, "a pending import blocks VAPID generation");
    database.close().await;
    running.shutdown().await;

    let secrets = Secrets::for_test(&home).await.unwrap();
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/mcp-{server}/space.key"),
        b"space-token",
    );
    drop(secrets);
    let restarted = crate::start(home.clone(), 0).await.unwrap();
    let status = client
        .get(format!("{}/api/push", restarted.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), reqwest::StatusCode::OK);
    let status: serde_json::Value = status.json().await.unwrap();
    let private = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        [7_u8; 32],
    );
    let public = sad_web_push::VapidSignatureBuilder::from_base64_no_sub(&private).unwrap();
    let expected = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        public.get_public_key(),
    );
    assert_eq!(status["key"], json!(expected));
    let database = open_database(&home).await;
    let subscriptions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions WHERE endpoint = ?")
            .bind(endpoint)
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(
        subscriptions, 1,
        "the legacy subscription survives the retry"
    );
    database.close().await;
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn committed_import_residue_is_cleaned_without_resurrecting_a_subscription() {
    let (_directory, home, account, session, _token) = legacy_home_with_session().await;
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let endpoint = "https://push.example.com/removed-after-import";
    std::fs::write(
        home.root().join("state/push.json"),
        legacy_push_json(endpoint, account, session, AUTH),
    )
    .unwrap();
    drop(secrets);
    drop(store);

    neha_space::test_support::legacy::fail_cleanup_for_test(home.root());
    let running = crate::start(home.clone(), 0).await.unwrap();
    neha_space::test_support::legacy::reset_cleanup_failure_for_test(home.root());
    assert!(home.root().join("state/push.json").exists());
    let database = open_database(&home).await;
    let marker: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'legacy_import_done'")
            .fetch_optional(&database)
            .await
            .unwrap();
    assert!(
        marker.is_some(),
        "the import committed before cleanup failed"
    );
    database.close().await;
    let token = running
        .test_fields()
        .identity
        .issue_session(account, neha_space::identity::SessionClient::default())
        .await
        .unwrap()
        .0;
    let client = reqwest::Client::new();
    let removed = client
        .delete(format!("{}/api/push/subscriptions", running.url()))
        .bearer_auth(&token)
        .json(&json!({"endpoint": endpoint}))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::OK);
    running.shutdown().await;

    let restarted = crate::start(home.clone(), 0).await.unwrap();
    let database = open_database(&home).await;
    let subscriptions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions WHERE endpoint = ?")
            .bind(endpoint)
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(
        subscriptions, 0,
        "committed residue cannot resurrect a removal"
    );
    database.close().await;
    assert!(!home.root().join("state/push.json").exists());
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_space_uses_its_real_id_as_the_secret_scope() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let space_id = Id::new().to_string();
    let store = Store::open_with_space(&home, Some(&space_id))
        .await
        .unwrap();
    assert_eq!(store.space_scope(), space_id);
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_scope_cannot_be_reopened_as_a_hosted_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    store.close().await.unwrap();
    let space_id = Id::new().to_string();
    let error = Store::open_with_space(&home, Some(&space_id))
        .await
        .err()
        .expect("a local scope cannot become a hosted Space");
    assert!(matches!(error, StoreError::Corrupt(_)));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_legacy_worker_directory_is_refused_without_deleting_outside() {
    let directory = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let computer = Id::new();
    let outside_token = outside.path().join(format!("{computer}.token"));
    std::fs::write(&outside_token, "outside-token").unwrap();
    std::fs::create_dir_all(home.root().join("state")).unwrap();
    std::os::unix::fs::symlink(outside.path(), home.root().join("state/workers")).unwrap();
    drop(store);
    downgrade_to_v32(&home).await;

    let running = crate::start(home.clone(), 0).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&outside_token).unwrap(),
        "outside-token"
    );
    assert!(home.root().join("state/workers").is_symlink());
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_refuses_encrypted_vault_rows_without_a_master_key() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    drop(secrets);
    let database = open_database(&home).await;
    sqlx::query(
        "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
         VALUES ('entry', 'owner', 'sealed', X'01')",
    )
    .execute(&database)
    .await
    .unwrap();
    database.close().await;
    store.close().await.unwrap();
    let master_key = home.root().join("secrets/master.key");
    std::fs::remove_file(&master_key).unwrap();

    let Err(error) = neha_space::invalidate_restored_credentials(directory.path(), None).await
    else {
        panic!("encrypted rows require their master key");
    };
    assert!(matches!(error, StoreError::Corrupt(_)));
    assert!(!master_key.exists(), "restore must not invent a master key");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_marker_read_failure_freezes_secret_operations_until_restart() {
    let (_directory, home, account, _session, _token) = legacy_home_with_session().await;
    neha_space::test_support::store::fail_legacy_import_done_for_test(&home.db_path());
    let running = crate::start(home.clone(), 0).await.unwrap();
    neha_space::test_support::store::reset_legacy_import_done_for_test(&home.db_path());
    let token = running
        .test_fields()
        .identity
        .issue_session(account, neha_space::identity::SessionClient::default())
        .await
        .unwrap()
        .0;
    let status = reqwest::Client::new()
        .get(format!("{}/api/push", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let secrets = running.test_fields().secrets;
    let provider = Id::new();
    let server = Id::new();
    assert!(matches!(
        secrets.provider_key(provider).await,
        Err(SecretsError::LegacyImportPending(_))
    ));
    assert!(matches!(
        secrets.store_provider_key(provider, "key").await,
        Err(SecretsError::LegacyImportPending(_))
    ));
    assert!(matches!(
        secrets.mcp_credential(server, None).await,
        Err(SecretsError::LegacyImportPending(_))
    ));
    assert!(matches!(
        secrets.discard_mcp_server(server).await,
        Err(SecretsError::LegacyImportPending(_))
    ));
    running.shutdown().await;

    let restarted = crate::start(home, 0).await.unwrap();
    restarted
        .test_fields()
        .secrets
        .store_provider_key(provider, "repaired-key")
        .await
        .unwrap();
    assert_eq!(
        restarted
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "repaired-key"
    );
    restarted.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_legacy_vapid_key_fails_without_a_marker_or_replacement() {
    let (_directory, home, account, _session, _token) = legacy_home_with_session().await;
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_key = outside.path().join("vapid.key");
    let sealed = secrets.seal_legacy_for_test(&[7_u8; 32]).unwrap();
    std::fs::write(&outside_key, &sealed).unwrap();
    std::os::unix::fs::symlink(&outside_key, home.root().join("secrets/vapid.key")).unwrap();
    drop(secrets);
    drop(store);

    let running = crate::start(home.clone(), 0).await.unwrap();
    let token = running
        .test_fields()
        .identity
        .issue_session(account, neha_space::identity::SessionClient::default())
        .await
        .unwrap()
        .0;
    let status = reqwest::Client::new()
        .get(format!("{}/api/push", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let database = open_database(&home).await;
    let marker: Option<i64> =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'legacy_import_done')")
            .fetch_one(&database)
            .await
            .unwrap();
    let vapid_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_secrets WHERE name = 'vapid'")
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(marker, Some(0));
    assert_eq!(vapid_rows, 0);
    database.close().await;
    assert_eq!(std::fs::read(&outside_key).unwrap(), sealed);
    running.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_secrets_directory_is_rejected_before_any_read_or_chmod() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::set_permissions(outside.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("secrets")).unwrap();
    let home = Home::resolve(root.path()).unwrap();

    assert!(crate::start(home.clone(), 0).await.is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_eq!(
        std::fs::metadata(outside.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert!(
        neha_space::invalidate_restored_credentials(root.path(), None)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_eq!(
        std::fs::metadata(outside.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_v32_home_imports_legacy_state_and_reimport_keeps_database_rows() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let provider = Id::new();
    let server = Id::new();
    let user = Id::new();
    let account = Id::new();
    let session = Id::new();
    let computer = Id::new();
    let endpoint = "https://push.example.com/legacy";
    let master_key = std::fs::read(home.root().join("secrets/master.key")).unwrap();

    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/provider-{provider}.key"),
        b"provider-key",
    );
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/mcp-{server}/space.key"),
        b"space-token",
    );
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/mcp-{server}/user-{user}.key"),
        b"user-token",
    );
    write_legacy_secret(&home, &secrets, "secrets/vapid.key", &[7_u8; 32]);
    std::fs::create_dir_all(home.root().join("state/workers")).unwrap();
    std::fs::write(
        home.root()
            .join("state/workers")
            .join(format!("{computer}.token")),
        "worker-token",
    )
    .unwrap();
    std::fs::write(
        home.root().join("state/push.json"),
        legacy_push_json(endpoint, account, session, AUTH),
    )
    .unwrap();
    drop(secrets);
    drop(store);
    downgrade_to_v32(&home).await;

    let running = crate::start(home.clone(), 0).await.unwrap();
    let database = open_database(&home).await;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&database)
        .await
        .unwrap();
    assert_eq!(version, neha_space::SCHEMA_VERSION);
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM space_secrets ORDER BY name")
        .fetch_all(&database)
        .await
        .unwrap();
    assert_eq!(
        names,
        vec![
            format!("mcp:{server}:{user}"),
            format!("mcp:{server}:space"),
            format!("provider:{provider}"),
            "vapid".to_owned(),
            format!("worker:{computer}"),
        ]
    );
    let subscriptions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions")
        .fetch_one(&database)
        .await
        .unwrap();
    assert_eq!(subscriptions, 1);
    database.close().await;

    assert_eq!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "provider-key"
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        Some("space-token".to_owned())
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .mcp_credential(server, Some(user))
            .await
            .unwrap(),
        Some("user-token".to_owned())
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .vapid_private_key()
            .await
            .unwrap(),
        [7_u8; 32]
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .worker_token(computer)
            .await
            .unwrap(),
        "worker-token"
    );
    assert!(!home.root().join("state/push.json").exists());
    assert_eq!(
        std::fs::read_dir(home.root().join("state/workers"))
            .unwrap()
            .count(),
        0
    );
    assert!(!home.root().join("secrets/vapid.key").exists());
    assert!(
        !home
            .root()
            .join(format!("secrets/provider-{provider}.key"))
            .exists()
    );
    assert_eq!(
        std::fs::read_dir(home.root().join(format!("secrets/mcp-{server}")))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        std::fs::read(home.root().join("secrets/master.key")).unwrap(),
        master_key,
        "the import keeps the master key"
    );

    // A later database value wins over a stale file restored beside it.
    running
        .test_fields()
        .secrets
        .store_provider_key(provider, "database-key")
        .await
        .unwrap();
    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        session,
        endpoint.to_owned(),
        P256DH.to_owned(),
        "AAAAAAAAAAAAAAAAAAAAAA".to_owned(),
    )
    .await
    .unwrap();
    running.shutdown().await;

    let secrets = Secrets::for_test(&home).await.unwrap();
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/provider-{provider}.key"),
        b"stale-key",
    );
    std::fs::write(
        home.root().join("state/push.json"),
        legacy_push_json(endpoint, account, session, "stale-auth"),
    )
    .unwrap();
    drop(secrets);

    let restarted = crate::start(home.clone(), 0).await.unwrap();
    assert_eq!(
        restarted
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "database-key"
    );
    let database = open_database(&home).await;
    let auth: String = sqlx::query_scalar("SELECT auth FROM push_subscriptions WHERE endpoint = ?")
        .bind(endpoint)
        .fetch_one(&database)
        .await
        .unwrap();
    assert_eq!(auth, "AAAAAAAAAAAAAAAAAAAAAA");
    database.close().await;
    assert!(!home.root().join("state/push.json").exists());
    assert!(
        !home
            .root()
            .join(format!("secrets/provider-{provider}.key"))
            .exists()
    );
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_imports_worker_tokens_before_invalidating_them() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let computer = Id::new();
    std::fs::create_dir_all(home.root().join("state/workers")).unwrap();
    let token_file = home
        .root()
        .join("state/workers")
        .join(format!("{computer}.token"));
    std::fs::write(&token_file, "restored-worker-token").unwrap();
    let identity = Identity::open(&home).await.unwrap();
    identity
        .ensure_computer_token(computer, "restored-worker-token")
        .await
        .unwrap();
    drop(identity);
    drop(secrets);
    drop(store);
    downgrade_to_v32(&home).await;

    neha_space::invalidate_restored_credentials(directory.path(), None)
        .await
        .unwrap();

    assert!(
        !token_file.exists(),
        "the imported legacy token was removed"
    );
    let database = open_database(&home).await;
    let worker_secrets: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_secrets WHERE name LIKE 'worker:%'")
            .fetch_one(&database)
            .await
            .unwrap();
    let computer_tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tokens")
        .fetch_one(&database)
        .await
        .unwrap();
    assert_eq!(worker_secrets, 0);
    assert_eq!(computer_tokens, 0);
    database.close().await;

    // A later normal start has no legacy file to import and cannot revive the
    // credential that the offline restore invalidated.
    let running = crate::start(home.clone(), 0).await.unwrap();
    let database = open_database(&home).await;
    let worker_secrets: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_secrets WHERE name LIKE 'worker:%'")
            .fetch_one(&database)
            .await
            .unwrap();
    assert_eq!(worker_secrets, 0);
    database.close().await;
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_legacy_import_keeps_its_files_and_retries_after_repair() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let provider = Id::new();
    let server = Id::new();
    let provider_file = home.root().join(format!("secrets/provider-{provider}.key"));
    let mcp_file = home.root().join(format!("secrets/mcp-{server}/space.key"));
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/provider-{provider}.key"),
        b"provider-key",
    );
    std::fs::create_dir_all(mcp_file.parent().unwrap()).unwrap();
    std::fs::write(&mcp_file, b"corrupt").unwrap();
    drop(secrets);
    drop(store);
    downgrade_to_v32(&home).await;

    let running = crate::start(home.clone(), 0).await.unwrap();
    assert!(
        provider_file.exists(),
        "a failed import keeps every source file"
    );
    assert!(mcp_file.exists(), "a failed import keeps the corrupt file");
    assert!(matches!(
        running.test_fields().secrets.provider_key(provider).await,
        Err(SecretsError::LegacyImportPending(_))
    ));
    running.shutdown().await;

    let secrets = Secrets::for_test(&home).await.unwrap();
    write_legacy_secret(
        &home,
        &secrets,
        &format!("secrets/mcp-{server}/space.key"),
        b"space-token",
    );
    drop(secrets);
    let restarted = crate::start(home.clone(), 0).await.unwrap();
    assert_eq!(
        restarted
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "provider-key"
    );
    assert_eq!(
        restarted
            .test_fields()
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        Some("space-token".to_owned())
    );
    assert!(!provider_file.exists());
    assert!(!mcp_file.exists());
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_mcp_and_push_state_survive_a_real_restart_without_files() {
    let (directory, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    let account = authenticated.account.id;
    let session = authenticated.session.id;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (mcp_url, headers, mcp_task) = fake_mcp_server_with_headers().await;
    let server = add_mcp_server(&mut socket, "docs", &mcp_url, Some("mcp-secret")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let pushes = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&pushes);
    let app = axum::Router::new().route(
        "/push",
        post(move || {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::CREATED
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let push_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        session,
        format!("http://{address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    let status_before = reqwest::Client::new()
        .get(format!("{}/api/push", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    headers.lock().unwrap().clear();

    let restarted = crate::start(test_home(directory.path()), 0).await.unwrap();
    let status_after = reqwest::Client::new()
        .get(format!("{}/api/push", restarted.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        status_after["key"], status_before["key"],
        "VAPID stays stable"
    );
    let mut socket = open_socket(&restarted, &token).await;
    let queued = submit(&mut socket, chat, "search", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let last = restarted.test_fields().store.last_seq().await.unwrap();
    neha_space::test_support::server::wait_push_processed(&restarted, last).await;
    assert_eq!(
        pushes.load(Ordering::SeqCst),
        2,
        "the stored device gets the approval and completion pushes"
    );
    {
        let headers = headers.lock().unwrap();
        assert!(
            !headers.is_empty(),
            "the MCP server was called after restart"
        );
        assert!(
            headers.iter().all(|headers| headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some("Bearer mcp-secret")),
            "the MCP credential came from the database"
        );
    }
    assert!(!restarted.server_home().join("state/push.json").exists());
    assert!(!restarted.server_home().join("state/workers").exists());
    assert!(!restarted.server_home().join("secrets/vapid.key").exists());
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
    provider_task.abort();
    mcp_task.abort();
    push_task.abort();
}
