//! SQLite history snapshot integration test exercising the record-sql backend
//! through the projected record facade.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;
use neha_record::store::{AppendRequest, ProjectedStore};
use sqlx::Acquire as _;

use crate::store::read::{HistoryRequest, history_fixture_events, history_update_events};
use crate::store::sqlite::SqliteStore;

#[tokio::test]
async fn history_snapshot_is_consistent_across_every_projection_query() {
    let directory = tempfile::TempDir::new().unwrap();
    let db_path = directory.path().join("neha.sqlite3");
    let store = SqliteStore::open(&db_path).await.unwrap();
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let projected = ProjectedStore::open_with_clock(
        Arc::new(store),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let (events, fixture) = history_fixture_events();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "history:fixture".to_owned(),
            events,
        ))
        .await
        .unwrap();
    let request = {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let mut request = HistoryRequest::for_run(
            state.runs.get(&fixture.run).expect("the fixture Run"),
            &state,
        );
        // Include the rows the hook is about to append. A correct snapshot
        // still excludes them because its first read has already happened.
        request.cutoff = Seq::from_i64(100).unwrap();
        request.include_subagent_catalog = true;
        request
    };

    let mut connection = pool.acquire().await.unwrap();
    let mut transaction = connection.begin().await.unwrap();
    let hook_store = Arc::clone(&projected);
    let hook_fixture = fixture.clone();
    let mut hook = move || -> BoxFuture<'static, ()> {
        let store = Arc::clone(&hook_store);
        let fixture = hook_fixture.clone();
        Box::pin(async move {
            let (content, subagent) = history_update_events(&fixture);
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "history:update:content".to_owned(),
                    content,
                ))
                .await
                .unwrap();
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "history:update:subagent".to_owned(),
                    subagent,
                ))
                .await
                .unwrap();
        })
    };
    let snapshot =
        crate::store::sqlite::read_history_snapshot(&mut transaction, request.clone(), &mut hook)
            .await
            .unwrap();
    transaction.commit().await.unwrap();
    drop(connection);

    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].text, "before");
    assert!(snapshot.files.is_empty());
    assert!(snapshot.compactions.is_empty());
    assert_eq!(snapshot.runs.len(), 1);
    assert!(snapshot.run(fixture.child).is_none());

    let fresh = projected
        .record()
        .reader()
        .history_snapshot(request.clone())
        .await
        .unwrap();
    assert_eq!(fresh.messages.len(), 2);
    assert!(fresh.files.contains_key(&(fixture.file, fixture.chat)));
    assert_eq!(fresh.compactions.len(), 1);
    assert_eq!(fresh.compactions[0].summary, "after summary");
    assert!(fresh.run(fixture.child).is_some());
    assert!(
        fresh
            .model_text(fresh.message(fixture.update_message).unwrap())
            .contains("[File id=")
    );
    assert!(
        fresh
            .model_text(fresh.message(fixture.update_message).unwrap())
            .contains("name=\"after.txt\" type=text/plain size=5")
    );

    // Missing optional rows keep the established empty fallback; the Run
    // itself is required so a deleted or wrong-Space Run fails closed.
    sqlx::query("DELETE FROM file_scopes WHERE chat_id = ? AND file_id = ?")
        .bind(fixture.chat.to_string())
        .bind(fixture.file.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let without_file = projected
        .record()
        .reader()
        .history_snapshot(request.clone())
        .await
        .unwrap();
    assert!(
        !without_file
            .files
            .contains_key(&(fixture.file, fixture.chat))
    );
    assert_eq!(
        without_file.model_text(
            without_file
                .message(fixture.update_message)
                .expect("the update Message")
        ),
        "after"
    );
    sqlx::query("DELETE FROM compactions WHERE chat_id = ?")
        .bind(fixture.chat.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        projected
            .record()
            .reader()
            .history_snapshot(request.clone())
            .await
            .unwrap()
            .compactions
            .is_empty()
    );
    sqlx::query("DELETE FROM messages WHERE message_id = ?")
        .bind(fixture.update_message.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        projected
            .record()
            .reader()
            .history_snapshot(request.clone())
            .await
            .unwrap()
            .messages
            .len(),
        1
    );
    sqlx::query("DELETE FROM runs WHERE run_id = ?")
        .bind(fixture.run.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        projected
            .record()
            .reader()
            .history_snapshot(request)
            .await
            .is_err()
    );
    projected.record().close_without_checkpoint().await.unwrap();
}
