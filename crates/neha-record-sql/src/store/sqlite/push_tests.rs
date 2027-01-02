use neha::id::Id;

use super::{ReadRequest, StoreError, read_projection};
use crate::schema;
use crate::store::read::PushNotificationRequest;
use sqlx::sqlite::SqlitePoolOptions;

async fn pool() -> sqlx::SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    schema::migrate(&mut connection).await.unwrap();
    pool
}

async fn insert_bot(pool: &sqlx::SqlitePool, bot_id: &str, bot_name: &str) {
    sqlx::query(
            "INSERT INTO bots (\
                 bot_id, owner_id, access_json, manage_bots, name, computer_id, chat_id, \
                 created, full_access, grants_json, read_grants_json, computer_access_json, \
                 skills_json, mcps_json, response_mode\
             ) VALUES (?, ?, '{\"kind\":\"owner_only\"}', 0, ?, ?, ?, 0, 0, '[]', '[]', '{}', '[]', '[]', 'mentions')",
        )
        .bind(bot_id)
        .bind(Id::new().to_string())
        .bind(bot_name)
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .execute(pool)
        .await
        .unwrap();
}

async fn name(pool: &sqlx::SqlitePool, bot: Id) -> Result<String, StoreError> {
    let response = read_projection(
        pool,
        ReadRequest::PushNotifications(PushNotificationRequest {
            bots: vec![bot],
            ..Default::default()
        }),
    )
    .await?;
    response
        .push_notifications()?
        .bot_names
        .remove(&bot)
        .ok_or_else(|| StoreError::Corrupt("the Bot name is missing".to_owned()))
}

#[tokio::test]
async fn push_reads_valid_bot_names_and_fails_closed_on_bad_rows() {
    let pool = pool().await;
    let bot = Id::new();
    insert_bot(&pool, &bot.to_string(), "Scout").await;
    assert_eq!(name(&pool, bot).await.unwrap(), "Scout");

    let absent = Id::new();
    assert!(name(&pool, absent).await.is_err());
    pool.close().await;
}
