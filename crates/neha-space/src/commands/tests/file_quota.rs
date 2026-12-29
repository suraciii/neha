use std::io;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use neha::error::ErrorCode;
use neha::record::Author;
use neha_record::store::ReadBackend;

use super::super::*;
use super::test_support::{TestSpace, primary_bot_fixture};

fn body(bytes: &[u8]) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send {
    futures_util::stream::iter(std::iter::once(Ok(Bytes::copy_from_slice(bytes))))
}

fn upload(name: &str, bytes: &[u8]) -> FileUpload {
    FileUpload {
        name: name.to_owned(),
        media_type: "text/plain".to_owned(),
        bytes: Bytes::copy_from_slice(bytes),
    }
}

fn assert_no_scratch(space: &TestSpace) {
    let scratch = space.home.blobs_dir().join("tmp");
    assert!(
        std::fs::read_dir(scratch).map_or(true, |mut entries| entries.next().is_none()),
        "a refused File write left a scratch file"
    );
}

struct ReleaseDuringRead {
    inner: Arc<neha_record_sql::store::ProjectedStore>,
    release: Mutex<Option<FileReservation>>,
    commit: Mutex<Option<neha_record_sql::store::AppendRequest>>,
}

impl ReadBackend for ReleaseDuringRead {
    fn total_file_bytes(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<u64, neha_record_sql::store::StoreError>> {
        Box::pin(async {
            let used = self.inner.reader().total_file_bytes().await?;
            let commit = self.commit.lock().unwrap().take();
            if let Some(commit) = commit {
                self.inner.append(commit).await?;
            }
            let released = {
                let mut release = self.release.lock().unwrap();
                release.take()
            };
            drop(released);
            Ok(used)
        })
    }

    fn events_from(
        &self,
        cursor: neha::seq::Seq,
        limit: usize,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<neha_record_sql::store::EventPage, neha_record_sql::store::StoreError>,
    > {
        self.inner.backend().events_from(cursor, limit)
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a neha_record_sql::store::RoutingIds,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<neha_record_sql::store::Routing, neha_record_sql::store::StoreError>,
    > {
        self.inner.backend().routing_for(ids)
    }
}

#[tokio::test]
async fn channel_media_and_streaming_share_the_exact_quota_boundary() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (_owner, _bot, chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    space.plane.file_quota.set_limit_for_test(Some(10));

    let first = prepare_file(
        &space.context().chats_env(),
        owner,
        chat,
        upload("first.txt", b"1234"),
    )
    .await
    .unwrap();
    record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        owner,
        Author::User(owner),
        chat,
        first,
    )
    .await
    .unwrap();
    assert_eq!(
        space.plane.store.reader().total_file_bytes().await.unwrap(),
        4
    );
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);

    // Channel inbound media uses `prepare_file`; seven more bytes would pass
    // the ordinary File limit but not this Space's remaining six bytes.
    let channel_error = prepare_file(
        &space.context().chats_env(),
        owner,
        chat,
        upload("channel.txt", b"1234567"),
    )
    .await
    .unwrap_err();
    assert_eq!(channel_error.code(), ErrorCode::Quota);
    assert!(channel_error.to_string().contains("File storage limit"));
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);

    let stream_error = prepare_file_stream(
        &space.context().chats_env(),
        owner,
        chat,
        "stream.txt".to_owned(),
        "text/plain".to_owned(),
        body(b"1234567"),
    )
    .await
    .unwrap_err();
    assert_eq!(stream_error.code(), ErrorCode::Quota);
    assert!(stream_error.to_string().contains("File storage limit"));
    assert!(
        !stream_error.to_string().contains("100 MB"),
        "{stream_error}"
    );
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);
    assert_no_scratch(&space);

    let last = prepare_file_stream(
        &space.context().chats_env(),
        owner,
        chat,
        "last.txt".to_owned(),
        "text/plain".to_owned(),
        body(b"123456"),
    )
    .await
    .unwrap();
    assert_eq!(last.size, 6);
    record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        owner,
        Author::User(owner),
        chat,
        last,
    )
    .await
    .unwrap();
    assert_eq!(
        space.plane.store.reader().total_file_bytes().await.unwrap(),
        10
    );
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);

    let full = prepare_file(
        &space.context().chats_env(),
        owner,
        chat,
        upload("full.txt", b"x"),
    )
    .await
    .unwrap_err();
    assert_eq!(full.code(), ErrorCode::Quota);
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);
}

#[tokio::test]
async fn concurrent_streams_cannot_share_one_remaining_capacity() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (_owner, _bot, chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    space.plane.file_quota.set_limit_for_test(Some(10));
    let context = space.context();
    let context = context.chats_env();

    let (first, second) = tokio::join!(
        prepare_file_stream(
            &context,
            owner,
            chat,
            "first.txt".to_owned(),
            "text/plain".to_owned(),
            body(b"123456"),
        ),
        prepare_file_stream(
            &context,
            owner,
            chat,
            "second.txt".to_owned(),
            "text/plain".to_owned(),
            body(b"abcdef"),
        ),
    );
    let mut admitted = Vec::new();
    for result in [first, second] {
        match result {
            Ok(prepared) => admitted.push(prepared),
            Err(error) => assert_eq!(error.code(), ErrorCode::Quota),
        }
    }
    assert_eq!(admitted.len(), 1, "only one six-byte stream fits ten bytes");
    assert_eq!(space.plane.file_quota.reserved_bytes(), 10);
    record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        owner,
        Author::User(owner),
        chat,
        admitted.pop().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);
    assert_eq!(
        space.plane.store.reader().total_file_bytes().await.unwrap(),
        6
    );
    assert_no_scratch(&space);
}

#[tokio::test]
async fn a_failed_record_append_releases_the_reservation_and_records_no_file() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (_owner, _bot, chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    space.plane.file_quota.set_limit_for_test(Some(10));
    space
        .record
        .refuse_next_append_before_commit_for_test("file.add");
    let prepared = prepare_file(
        &space.context().chats_env(),
        owner,
        chat,
        upload("failed.txt", b"123456"),
    )
    .await
    .unwrap();
    assert_eq!(space.plane.file_quota.reserved_bytes(), 6);

    let error = record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        owner,
        Author::User(owner),
        chat,
        prepared,
    )
    .await
    .err()
    .expect("the injected append failure is returned");
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);
    assert_eq!(
        space.plane.store.reader().total_file_bytes().await.unwrap(),
        0
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 1_000)
            .await
            .unwrap()
            .events
            .iter()
            .all(|event| event.kind != neha::record::EventKind::FileAdded)
    );
    assert_no_scratch(&space);
}

#[tokio::test]
async fn reservations_release_on_failure_cancellation_and_panic() {
    let space = TestSpace::open().await;
    space.plane.file_quota.set_limit_for_test(Some(10));
    let quota = space.plane.file_quota.clone();
    let store = space.plane.store.clone();

    let refused = quota.reserve(store.backend(), 11).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::Quota);
    assert_eq!(quota.reserved_bytes(), 0);

    let reservation = quota.reserve(store.backend(), 10).await.unwrap();
    assert_eq!(quota.reserved_bytes(), 10);
    drop(reservation);
    assert_eq!(quota.reserved_bytes(), 0);

    let (started, waiting) = tokio::sync::oneshot::channel();
    let task_quota = quota.clone();
    let task_store = store.clone();
    let task = tokio::spawn(async move {
        let _reservation = task_quota.reserve(task_store.backend(), 10).await.unwrap();
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    waiting.await.unwrap();
    assert_eq!(quota.reserved_bytes(), 10);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(quota.reserved_bytes(), 0);

    let reservation = quota.reserve(store.backend(), 10).await.unwrap();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _reservation = reservation;
        panic!("abort while the File reservation is live");
    }));
    assert!(panicked.is_err());
    assert_eq!(quota.reserved_bytes(), 0);
}

#[tokio::test]
async fn a_release_during_the_used_bytes_read_retries_before_admitting() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (_owner, _bot, chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let stored = prepare_file(
        &space.context().chats_env(),
        owner,
        chat,
        upload("stored.txt", b"123456"),
    )
    .await
    .unwrap();
    record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        owner,
        Author::User(owner),
        chat,
        stored,
    )
    .await
    .unwrap();

    let quota = space.plane.file_quota.clone();
    quota.set_limit_for_test(Some(10));
    let reservation = quota.reserve(space.plane.store.backend(), 4).await.unwrap();
    let commit = neha_record_sql::store::AppendRequest::new(
        Id::new(),
        "total-file-bytes:racing-commit",
        vec![neha::record::EventDraft::new(
            neha::record::EventKind::FileAdded,
            Author::User(owner),
            serde_json::json!({
                "file": Id::new(),
                "chat": chat,
                "name": "raced.txt",
                "media_type": "text/plain",
                "size": 4,
                "sha256": "e".repeat(64),
            }),
        )],
    );
    let racing = ReleaseDuringRead {
        inner: space.plane.store.clone(),
        release: Mutex::new(Some(reservation)),
        commit: Mutex::new(Some(commit)),
    };
    let error = quota.reserve_capacity(&racing, 1, 1).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Quota);
    assert_eq!(quota.reserved_bytes(), 0);
    assert_eq!(
        space.plane.store.reader().total_file_bytes().await.unwrap(),
        10
    );
}

#[tokio::test]
async fn quota_reservations_are_isolated_between_space_runtimes() {
    let first = TestSpace::open().await;
    let second = TestSpace::open().await;
    first.plane.file_quota.set_limit_for_test(Some(10));
    second.plane.file_quota.set_limit_for_test(Some(10));

    let first_reservation = first
        .plane
        .file_quota
        .reserve(first.plane.store.backend(), 6)
        .await
        .unwrap();
    let second_reservation = second
        .plane
        .file_quota
        .reserve(second.plane.store.backend(), 10)
        .await
        .unwrap();
    assert_eq!(first.plane.file_quota.reserved_bytes(), 6);
    assert_eq!(second.plane.file_quota.reserved_bytes(), 10);
    drop(first_reservation);
    assert_eq!(first.plane.file_quota.reserved_bytes(), 0);
    assert_eq!(second.plane.file_quota.reserved_bytes(), 10);
    drop(second_reservation);
    assert_eq!(second.plane.file_quota.reserved_bytes(), 0);
}
