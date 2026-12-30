//! Auxiliary state and restart behavior through the real service.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::post;
use neha::id::Id;
use neha_record_sql::store::StoreError;
use neha_space::identity::Identity;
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

#[tokio::test]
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

#[tokio::test]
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
async fn restore_invalidates_stored_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let store = Store::open(&home).await.unwrap();
    let secrets = Secrets::for_test(&home).await.unwrap();
    let computer = Id::new();
    let token = secrets.worker_token(computer).await.unwrap();
    let identity = Identity::open(&home).await.unwrap();
    identity
        .ensure_computer_token(computer, &token)
        .await
        .unwrap();
    drop(identity);
    drop(secrets);
    store.close().await.unwrap();

    neha_space::invalidate_restored_credentials(directory.path(), None)
        .await
        .unwrap();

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

    // A later normal start cannot revive the credential that the offline
    // restore invalidated.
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
async fn provider_mcp_and_push_state_survive_a_real_restart_without_files() {
    let (directory, running, invite) = running().await;
    neha_space::test_support::server::allow_loopback_push_for_test(&running);
    let (mut socket, token) = admin(&running, &invite).await;
    let authenticated = neha_space::test_support::server::authenticated(&running, &token).await;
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
    let status_before = crate::server::http_client()
        .clone()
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
    neha_space::test_support::server::allow_loopback_push_for_test(&restarted);
    let status_after = crate::server::http_client()
        .clone()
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
