use neha::id::Id;

use super::SqliteStore;
use crate::store::archive::WorkspaceArchiveState;
use crate::store::{ArchiveStore, RecordBackend, StoreError};

async fn open_store() -> (tempfile::TempDir, SqliteStore) {
    let directory = tempfile::TempDir::new().unwrap();
    let store = SqliteStore::open(&directory.path().join("neha.sqlite3"))
        .await
        .unwrap();
    (directory, store)
}

#[tokio::test]
async fn inactive_policy_skips_every_archive_tracking_write() {
    let (_directory, store) = open_store().await;
    let computer = Id::new();
    store.set_workspace_archive_idle_days(7);
    store.record_workspace_awake(computer, 1_000).await.unwrap();
    let before = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .expect("an active policy creates the archive row");
    assert_eq!(before.last_awake_at, 1_000);
    assert_eq!(before.unassigned_since, None);
    assert_eq!(before.updated_at, 1_000);

    // Zero idle days and the always-on switch both disable archiving.
    for (idle_days, enabled) in [(0, true), (7, false)] {
        store.set_workspace_archive_idle_days(idle_days);
        store.set_workspace_archive_enabled(enabled);
        store.record_workspace_awake(computer, 2_000).await.unwrap();
        store
            .record_computer_unassigned(computer, 2_000)
            .await
            .unwrap();
        store
            .clear_computer_unassigned(computer, 2_000)
            .await
            .unwrap();
    }
    store.set_workspace_archive_idle_days(7);
    store.set_workspace_archive_enabled(true);
    assert_eq!(
        store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap(),
        before,
        "inactive tracking writes leave the archive row untouched"
    );

    // The policy guard runs before the writer transaction: once the writer
    // is closed, inactive calls still succeed while an active write fails.
    store.close().await.unwrap();
    store.set_workspace_archive_idle_days(0);
    store.record_workspace_awake(computer, 5_000).await.unwrap();
    store
        .record_computer_unassigned(computer, 5_000)
        .await
        .unwrap();
    store
        .clear_computer_unassigned(computer, 5_000)
        .await
        .unwrap();
    store.set_workspace_archive_idle_days(7);
    assert!(matches!(
        store.record_workspace_awake(computer, 5_000).await,
        Err(StoreError::WriterGone)
    ));
}

#[tokio::test]
async fn active_policy_records_archive_tracking_and_begin() {
    let (_directory, store) = open_store().await;
    let computer = Id::new();
    store.set_workspace_archive_idle_days(7);

    store.record_workspace_awake(computer, 1_000).await.unwrap();
    let row = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, WorkspaceArchiveState::Active);
    assert_eq!(row.last_awake_at, 1_000);
    assert_eq!(row.updated_at, 1_000);

    store
        .record_computer_unassigned(computer, 2_000)
        .await
        .unwrap();
    let row = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, Some(2_000));
    assert_eq!(row.updated_at, 2_000);

    store
        .record_computer_unassigned(computer, 3_000)
        .await
        .unwrap();
    let row = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.unassigned_since,
        Some(2_000),
        "a repeated removal keeps the first unassigned instant"
    );
    assert_eq!(row.updated_at, 3_000);

    store
        .clear_computer_unassigned(computer, 4_000)
        .await
        .unwrap();
    let row = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, None);
    assert_eq!(row.updated_at, 4_000);

    let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
    assert_eq!(
        store
            .begin_workspace_archive(computer, 5_000, key.to_owned())
            .await
            .unwrap(),
        Some(1)
    );
    let row = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, WorkspaceArchiveState::Archiving);
    assert_eq!(row.archive_generation, 1);
    assert_eq!(row.object_key.as_deref(), Some(key));
    assert_eq!(row.updated_at, 5_000);
}

#[tokio::test]
async fn empty_archive_object_key_is_refused_before_any_write() {
    let (_directory, store) = open_store().await;
    let computer = Id::new();
    store.set_workspace_archive_idle_days(7);
    store.record_workspace_awake(computer, 1_000).await.unwrap();
    let before = store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    let error = store
        .begin_workspace_archive(computer, 2_000, String::new())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        StoreError::Corrupt(ref message)
            if message == "a Workspace archive object key must not be empty"
    ));
    assert_eq!(
        store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap(),
        before,
        "an empty key never transitions the archive row"
    );

    // The check runs before the writer transaction: a closed store reports
    // the same refusal instead of a writer failure.
    store.close().await.unwrap();
    let error = store
        .begin_workspace_archive(computer, 2_000, String::new())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        StoreError::Corrupt(ref message)
            if message == "a Workspace archive object key must not be empty"
    ));
}
