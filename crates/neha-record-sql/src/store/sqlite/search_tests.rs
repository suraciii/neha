use neha::id::Id;
use serde_json::json;

use super::{ReadRequest, SqliteReader, read_projection};
use crate::schema;
use crate::store::read::MessageSearch;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Acquire as _, Row as _};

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

async fn messages(reader: &SqliteReader, chat: Id, query: &str) -> Vec<String> {
    read_projection(
        &reader.pool,
        ReadRequest::SearchMessages(MessageSearch {
            query: query.to_owned(),
            chats: vec![chat],
            files_only: false,
            since: None,
            until: None,
            before: None,
            limit: 21,
        }),
    )
    .await
    .unwrap()
    .search_messages()
    .unwrap()
    .into_iter()
    .map(|message| message.text)
    .collect()
}

#[tokio::test]
async fn fts_rowid_updates_and_deletes_are_visible_to_search() {
    let pool = pool().await;
    let reader = SqliteReader::from_pool(pool.clone());
    let chat = Id::new();
    let message = Id::new();
    let author = json!({"kind": "user", "id": Id::new()}).to_string();
    let rowid: i64 = {
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        let rowid = sqlx::query(
            "INSERT INTO messages \
                 (message_id, chat_id, author, text, text_folded, at, seq, runs_json, \
                  mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, 'before', 'before', 0, 1, '[]', '[]', 0, 0) \
                 RETURNING rowid",
        )
        .bind(message.to_string())
        .bind(chat.to_string())
        .bind(&author)
        .fetch_one(&mut *transaction)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
        sqlx::query(
            "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'before')",
        )
        .bind(rowid)
        .bind(message.to_string())
        .bind(chat.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        rowid
    };
    assert_eq!(messages(&reader, chat, "before").await, ["before"]);

    {
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query(
            "UPDATE messages SET text = 'after', text_folded = 'after' \
                 WHERE message_id = ?",
        )
        .bind(message.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
            .bind(rowid)
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'after')",
        )
        .bind(rowid)
        .bind(message.to_string())
        .bind(chat.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
    }
    assert!(messages(&reader, chat, "before").await.is_empty());
    assert_eq!(messages(&reader, chat, "after").await, ["after"]);

    {
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
            .bind(rowid)
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DELETE FROM messages WHERE message_id = ?")
            .bind(message.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
    assert!(messages(&reader, chat, "after").await.is_empty());
    pool.close().await;
}

#[tokio::test]
async fn search_explain_uses_fts_and_conversation_indexes() {
    let pool = pool().await;
    let mut connection = pool.acquire().await.unwrap();
    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE chat_id = ? AND instr(text_folded, ?) > 0 ORDER BY seq DESC LIMIT ?",
    )
    .bind(Id::new().to_string())
    .bind("x")
    .bind(21_i64)
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    let plan = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plan.contains("messages_chat_seq"), "{plan}");
    assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");

    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE rowid IN (SELECT rowid FROM messages_fts \
                             WHERE messages_fts MATCH ?) \
               AND instr(text_folded, ?) > 0 AND chat_id = ? \
             ORDER BY seq DESC LIMIT ?",
    )
    .bind("\"abc\"")
    .bind("abc")
    .bind(Id::new().to_string())
    .bind(21_i64)
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    let plan = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plan.contains("messages_fts"), "{plan}");

    // The Conversation history search keeps the FTS arm and the File-name
    // arm in a UNION so SQLite drives the left arm from messages_fts and
    // only probes file_scopes for the right arm instead of scanning the
    // whole Conversation with an OR.
    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT m.* FROM messages_fts f \
             CROSS JOIN messages m ON m.rowid = f.rowid \
             WHERE f.chat_id = ? AND f.messages_fts MATCH ? \
               AND instr(m.text_folded, ?) > 0 AND m.chat_id = ? AND m.seq <= ? \
             UNION SELECT m.* FROM messages m WHERE m.chat_id = ? \
               AND EXISTS (SELECT 1 FROM file_scopes f \
                 WHERE f.chat_id = m.chat_id \
                   AND (f.file_id = m.file_id OR EXISTS \
                     (SELECT 1 FROM json_each(m.files_json) AS attachment \
                      WHERE attachment.value = f.file_id)) \
                   AND instr(f.name_folded, ?) > 0) \
               AND m.seq <= ? \
             ORDER BY seq DESC LIMIT ?",
    )
    .bind(Id::new().to_string())
    .bind("\"abc\"")
    .bind("abc")
    .bind(Id::new().to_string())
    .bind(21_i64)
    .bind(Id::new().to_string())
    .bind("abc")
    .bind(21_i64)
    .bind(21_i64)
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    let plan = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plan.contains("VIRTUAL TABLE INDEX 0:M3"), "{plan}");
    assert!(
        plan.contains("SEARCH m USING INTEGER PRIMARY KEY"),
        "the FTS arm must look Messages up by rowid: {plan}"
    );
    assert!(!plan.contains("LIST SUBQUERY"), "{plan}");
    assert!(plan.contains("file_scopes"), "{plan}");

    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE chat_id = ? AND file_id = ? ORDER BY seq ASC LIMIT 1",
    )
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    let plan = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plan.contains("messages_chat_file_seq"), "{plan}");
    assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");
    drop(connection);
    pool.close().await;
}
