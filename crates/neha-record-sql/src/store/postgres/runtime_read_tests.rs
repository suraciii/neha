use neha::id::Id;
use serde_json::json;

use sqlx::{PgPool, Row as _};

use neha::seq::Seq;

use super::read_projection_snapshot;
use crate::db::ScopedPgTx;
use crate::postgres::{drop_test_schema, test_pool, test_pool_shared_space};
use crate::store::read::{
    DeliveryContextQuery, LaneRunQuery, PendingDeliveryQuery, QueuePlaceQuery, ReadRequest,
};

#[allow(clippy::too_many_arguments)]
async fn insert_run(
    pool: &PgPool,
    space: Id,
    run: Id,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
    acting: Id,
    status: &str,
    subagent: bool,
    delivered: bool,
    seq: i64,
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
            "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json, subagent, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0, $10, $11, 0, 0, \
                        0, 0, 0, 0, 0, 0, '[]', '[]', $12, $13)",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(thread.map(|thread| thread.to_string()))
        .bind(bot.to_string())
        .bind(acting.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(if subagent { "subagent" } else { "user" })
        .bind(status)
        .bind(seq)
        .bind(subagent.then(|| Id::new().to_string()))
        .bind(i64::from(delivered))
        .execute(tx.conn_mut())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn insert_task(
    pool: &PgPool,
    space: Id,
    task: Id,
    group: Id,
    state: &str,
    active_run: Option<Id>,
    needs: &[Id],
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state, \
                 active_run_id, created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, 1, '[]', $9)",
    )
    .bind(*space.as_uuid())
    .bind(task.to_string())
    .bind(group.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(state)
    .bind(active_run.map(|run| run.to_string()))
    .bind(json!(needs.iter().map(Id::to_string).collect::<Vec<_>>()).to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn insert_question(
    pool: &PgPool,
    space: Id,
    question: Id,
    chat: Id,
    pending: bool,
    seq: i64,
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO questions (\
                 space_id, question_id, message_id, run_id, chat_id, bot_id, acting_id, step, \
                 call, input_json, decision_json, expired, closed, seq\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 0, 'call', '{}', $8, 0, 0, $9)",
    )
    .bind(*space.as_uuid())
    .bind(question.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(chat.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind((!pending).then(|| json!({"kind": "answered", "text": "yes"}).to_string()))
    .bind(seq)
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn runtime_projection_reads_are_space_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let (space, other_space) = (Id::new(), Id::new());
    let (chat, thread) = (Id::new(), Id::new());
    let (bot, acting) = (Id::new(), Id::new());
    let (run, other_run) = (Id::new(), Id::new());

    insert_run(
        &pool,
        space,
        run,
        chat,
        Some(thread),
        bot,
        acting,
        "succeeded",
        true,
        false,
        1,
    )
    .await;
    insert_run(
        &pool,
        other_space,
        other_run,
        chat,
        Some(thread),
        bot,
        acting,
        "succeeded",
        true,
        false,
        2,
    )
    .await;
    let scoped = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::PendingDeliveries(PendingDeliveryQuery {
            bot,
            chat: None,
            acting: None,
            cancelled: true,
        }),
    )
    .await
    .unwrap()
    .pending_deliveries()
    .unwrap();
    assert_eq!(scoped.iter().map(|run| run.id).collect::<Vec<_>>(), [run]);
    let other = read_projection_snapshot(
        &pool,
        other_space,
        ReadRequest::PendingDeliveries(PendingDeliveryQuery {
            bot,
            chat: None,
            acting: None,
            cancelled: true,
        }),
    )
    .await
    .unwrap()
    .pending_deliveries()
    .unwrap();
    assert_eq!(
        other.iter().map(|run| run.id).collect::<Vec<_>>(),
        [other_run]
    );

    // One spawn and one ordinary running Run hold the queue; the finished
    // Subagent does not.
    insert_run(
        &pool,
        space,
        Id::new(),
        chat,
        None,
        bot,
        acting,
        "running",
        false,
        false,
        3,
    )
    .await;
    insert_run(
        &pool,
        other_space,
        Id::new(),
        chat,
        None,
        bot,
        acting,
        "running",
        false,
        false,
        4,
    )
    .await;
    for (space, expected) in [(space, 1_u64), (other_space, 1_u64)] {
        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::ActiveRunCount { bot })
                .await
                .unwrap()
                .active_run_count()
                .unwrap(),
            expected
        );
    }

    let (pending, answered) = (Id::new(), Id::new());
    insert_question(&pool, space, pending, chat, true, 1).await;
    insert_question(&pool, space, answered, chat, false, 2).await;
    insert_question(&pool, other_space, Id::new(), chat, true, 3).await;
    assert_eq!(
        read_projection_snapshot(&pool, space, ReadRequest::PendingQuestionIds { chat })
            .await
            .unwrap()
            .pending_question_ids()
            .unwrap(),
        [pending]
    );
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    // Tiny fixtures do not yield natural index plans; the forced plan
    // proves the pending-Question index is available and used.
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx.conn_mut())
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query(
        "EXPLAIN (FORMAT TEXT) SELECT question_id FROM questions \
             WHERE space_id = $1 AND chat_id = $2 AND decision_json IS NULL \
               AND expired = 0 AND closed = 0",
    )
    .bind(*space.as_uuid())
    .bind(chat.to_string())
    .fetch_all(tx.conn_mut())
    .await
    .unwrap()
    .iter()
    .map(|row| row.get::<String, _>("QUERY PLAN"))
    .collect();
    assert!(plan.join("\n").contains("questions_pending"), "{plan:?}");
    tx.rollback().await.unwrap();

    pool.close().await;
}

#[allow(clippy::too_many_arguments)]
async fn insert_scope_run(
    pool: &PgPool,
    space: Id,
    run: Id,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
    acting: Id,
    origin: &str,
    status: &str,
    message: Id,
    seq: i64,
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 usage_web_search_requests, \
                 steps_json, plan_json, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0, $10, $11, 0, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', 0)",
    )
    .bind(*space.as_uuid())
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(thread.map(|thread| thread.to_string()))
    .bind(bot.to_string())
    .bind(acting.to_string())
    .bind(Id::new().to_string())
    .bind(message.to_string())
    .bind(origin)
    .bind(status)
    .bind(seq)
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_scope_cursor(
    pool: &PgPool,
    space: Id,
    chat: Id,
    message: Id,
    seq: i64,
    thread: Option<Id>,
    bot: Option<Id>,
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO messages \
             (space_id, message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted, bot_id) \
             VALUES ($1, $2, $3, $4, '{}', '', '', 0, $5, '[]', '[]', 0, 0, $6)",
    )
    .bind(*space.as_uuid())
    .bind(message.to_string())
    .bind(chat.to_string())
    .bind(thread.map(|thread| thread.to_string()))
    .bind(seq)
    .bind(bot.map(|bot| bot.to_string()))
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn the_queue_reads_are_space_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    // An isolated schema keeps the planner's index choice deterministic:
    // on the shared schema, rows from other tests and autovacuum stats
    // can skew planner index costs across `messages` indexes.
    let (pool, schema) = test_pool(&url).await.unwrap();
    let (space, other_space) = (Id::new(), Id::new());
    let (chat, bot, acting, thread, other_thread) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let (queued, earlier, running, delivery_after, delivery_before) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    // User Message at seq 10, followed by a Bot Message at seq 20 whose
    // `bot_id` must not reset the human cursor.
    insert_scope_cursor(&pool, space, chat, Id::new(), 10, Some(thread), None).await;
    insert_scope_cursor(&pool, space, chat, Id::new(), 20, Some(thread), Some(bot)).await;
    for (run, origin, status, seq) in [
        (running, "user", "running", 5),
        (delivery_before, "subagent_delivery", "succeeded", 8),
        (earlier, "user", "queued", 10),
        (queued, "user", "queued", 20),
        (delivery_after, "subagent_delivery", "queued", 25),
    ] {
        let message = Id::new();
        insert_scope_cursor(&pool, space, chat, message, seq, Some(thread), Some(bot)).await;
        insert_scope_run(
            &pool,
            space,
            run,
            chat,
            Some(thread),
            bot,
            acting,
            origin,
            status,
            message,
            seq,
        )
        .await;
    }
    // A Subagent lane with both an active running Run and a queued follow-up.
    let subagent = Id::new();
    let (sub_running, sub_queued) = (Id::new(), Id::new());
    for (run, status, seq) in [(sub_running, "running", 12), (sub_queued, "queued", 14)] {
        insert_scope_run(
            &pool,
            space,
            run,
            chat,
            None,
            bot,
            acting,
            "subagent",
            status,
            Id::new(),
            seq,
        )
        .await;
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query("UPDATE runs SET subagent = $2 WHERE space_id = $1 AND run_id = $3")
            .bind(*space.as_uuid())
            .bind(subagent.to_string())
            .bind(run.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    // A Board Task bound to `running`.
    let task = Id::new();
    insert_task(&pool, space, task, chat, "claimed", Some(running), &[]).await;

    // A whole foreign Space holds an earlier queued Run, a delivery, a
    // Subagent Run, and a Task bound to the same Run ID.
    let (foreign_queued, foreign_delivery) = (Id::new(), Id::new());
    for (run, origin, seq) in [
        (foreign_queued, "user", 0),
        (foreign_delivery, "subagent_delivery", 30),
    ] {
        let message = Id::new();
        insert_scope_cursor(
            &pool,
            other_space,
            chat,
            message,
            seq,
            Some(thread),
            Some(bot),
        )
        .await;
        insert_scope_run(
            &pool,
            other_space,
            run,
            chat,
            Some(thread),
            bot,
            acting,
            origin,
            "queued",
            message,
            seq,
        )
        .await;
    }
    insert_task(
        &pool,
        other_space,
        Id::new(),
        chat,
        "claimed",
        Some(queued),
        &[],
    )
    .await;

    let lane = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(chat),
            thread: Some(thread),
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(lane.queued, Some(earlier));
    assert!(lane.active_run.is_none());
    let other_lane = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(chat),
            thread: Some(other_thread),
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(other_lane.queued, None);

    let sub_lane = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: None,
            thread: None,
            subagent: Some(subagent),
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(sub_lane.queued, Some(sub_queued));
    assert_eq!(sub_lane.active_run, Some(sub_running));

    let active_subs =
        read_projection_snapshot(&pool, space, ReadRequest::ActiveSubagentRuns { bot })
            .await
            .unwrap()
            .active_subagent_runs()
            .unwrap();
    assert_eq!(
        active_subs
            .iter()
            .map(|entry| (entry.run, entry.subagent))
            .collect::<Vec<_>>(),
        vec![(sub_running, subagent), (sub_queued, subagent)]
    );
    assert!(
        read_projection_snapshot(&pool, other_space, ReadRequest::ActiveSubagentRuns { bot })
            .await
            .unwrap()
            .active_subagent_runs()
            .unwrap()
            .is_empty()
    );

    let place = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::QueuePlace(QueuePlaceQuery {
            bot,
            chat,
            thread: Some(thread),
            before: Seq::from_i64(20).unwrap(),
        }),
    )
    .await
    .unwrap()
    .queue_place()
    .unwrap();
    assert_eq!(
        place, 3,
        "running(5) and earlier queued(10) precede seq 20; foreign(0) is invisible"
    );

    assert_eq!(
        read_projection_snapshot(&pool, space, ReadRequest::ActiveTaskForRun { run: running })
            .await
            .unwrap()
            .active_task_for_run()
            .unwrap(),
        Some(task)
    );
    assert_eq!(
        read_projection_snapshot(&pool, space, ReadRequest::ActiveTaskForRun { run: queued })
            .await
            .unwrap()
            .active_task_for_run()
            .unwrap(),
        None,
        "foreign Space Task bound to `queued` is invisible"
    );

    let context = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::DeliveryContext(DeliveryContextQuery {
            bot,
            chat,
            acting,
            thread: Some(thread),
            since: None,
            include_budget: true,
            claim_deliveries_only: false,
        }),
    )
    .await
    .unwrap()
    .delivery_context()
    .unwrap();
    let mut active = context.active_runs.clone();
    active.sort_unstable();
    let mut expected_active = vec![running, earlier, queued, delivery_after];
    expected_active.sort_unstable();
    assert_eq!(active, expected_active);
    assert_eq!(
        context.deliveries_since_user, 1,
        "only this Space's delivery at 25 after User cursor at 10 counts"
    );
    // A Task's claim cursor bounds the count too, and never hides the
    // User Message that resets it: the later cursor is where it starts.
    // A later human cursor at 40 and one more delivery at 42 decide it.
    insert_scope_cursor(&pool, space, chat, Id::new(), 40, Some(thread), None).await;
    let late_anchor = Id::new();
    insert_scope_cursor(&pool, space, chat, late_anchor, 42, Some(thread), Some(bot)).await;
    insert_scope_run(
        &pool,
        space,
        Id::new(),
        chat,
        Some(thread),
        bot,
        acting,
        "subagent_delivery",
        "succeeded",
        late_anchor,
        42,
    )
    .await;
    for (since, expected) in [(Some(25), 1), (Some(43), 0), (None, 1)] {
        let claimed = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread: Some(thread),
                since: since.and_then(Seq::from_i64),
                include_budget: true,
                claim_deliveries_only: false,
            }),
        )
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
        assert_eq!(
            claimed.deliveries_since_user, expected,
            "a claim opened at {since:?} counts the deliveries after the later cursor"
        );
    }
    let other_thread_ctx = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::DeliveryContext(DeliveryContextQuery {
            bot,
            chat,
            acting,
            thread: Some(other_thread),
            since: None,
            include_budget: true,
            claim_deliveries_only: false,
        }),
    )
    .await
    .unwrap()
    .delivery_context()
    .unwrap();
    assert_eq!(other_thread_ctx.deliveries_since_user, 0);
    assert!(other_thread_ctx.active_runs.is_empty());
    // Private-line delivery with missing anchor cursor counts only for
    // `thread: None`.
    insert_scope_run(
        &pool,
        space,
        Id::new(),
        chat,
        None,
        bot,
        acting,
        "subagent_delivery",
        "succeeded",
        Id::new(),
        28,
    )
    .await;
    let private_ctx = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::DeliveryContext(DeliveryContextQuery {
            bot,
            chat,
            acting,
            thread: None,
            since: None,
            include_budget: true,
            claim_deliveries_only: false,
        }),
    )
    .await
    .unwrap()
    .delivery_context()
    .unwrap();
    assert_eq!(private_ctx.deliveries_since_user, 1);

    // Verify the non-partial runtime indexes exist with their expected keys
    // in `pg_indexes` (under the non-owner runtime role, `ANALYZE` is a
    // no-op so PG may break ties between unanalyzed `space_id`-leading
    // non-partial indexes by OID), and prove every partial / cursor index
    // is chosen by `EXPLAIN`.
    for (index, columns) in [
        ("tasks_active_run", "(space_id, active_run_id)"),
        ("runs_chat_seq", "(space_id, chat_id, seq DESC)"),
    ] {
        let def: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
                 WHERE schemaname = current_schema() AND indexname = $1",
        )
        .bind(index)
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(def.contains(columns), "expected {columns} in {def}");
    }

    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx.conn_mut())
        .await
        .unwrap();
    for (sql, expected_index) in [
        (
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent = $3 \
                   AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
            "runs_active_subagent",
        ),
        (
            "EXPLAIN (FORMAT TEXT) SELECT COUNT(*) FROM runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
                   AND status IN ('queued', 'running') AND seq < 20",
            "runs_active_bot",
        ),
        (
            "EXPLAIN (FORMAT TEXT) SELECT COALESCE(MAX(seq), 0) FROM messages \
                 WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 AND bot_id IS NULL",
            "messages_chat_thread_seq",
        ),
    ] {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(*space.as_uuid())
            .bind(bot.to_string());
        if sql.contains("$3") {
            query = query.bind(thread.to_string());
        }
        let plan: Vec<String> = query
            .fetch_all(tx.conn_mut())
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<String, _>("QUERY PLAN"))
            .collect();
        assert!(
            plan.join("\n").contains(expected_index),
            "expected {expected_index} in plan for `{sql}`: {plan:?}"
        );
    }
    tx.rollback().await.unwrap();

    pool.close().await;
    drop_test_schema(&url, &schema).await.unwrap();
}

#[tokio::test]
async fn the_standing_steer_and_compaction_reads_are_space_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let (space, other_space) = (Id::new(), Id::new());
    let (chat, bot, acting, work) = (Id::new(), Id::new(), Id::new(), Id::new());
    let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
    let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();

    // Steer Message + chat-scoped File in `space` vs foreign `other_space`.
    let (steer_msg, shared_file) = (Id::new(), Id::new());
    let author = serde_json::to_string(&neha::record::Author::User(acting)).unwrap();
    for (target_space, file_name) in [(space, "ours.txt"), (other_space, "theirs.txt")] {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, target_space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO file_scopes \
                 (space_id, chat_id, file_id, name, name_folded, media_type, size, sha256, \
                  author, at, seq) \
                 VALUES ($1, $2, $3, $4, $5, 'text/plain', 10, 'abc', $6, 0, 1)",
        )
        .bind(*target_space.as_uuid())
        .bind(chat.to_string())
        .bind(shared_file.to_string())
        .bind(file_name)
        .bind(file_name)
        .bind(&author)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messages \
                 (space_id, message_id, chat_id, thread_id, author, text, text_folded, file_id, \
                  at, seq, runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, NULL, $4, 'steer', 'steer', $5, 0, 10, '[]', '[]', 0, 0)",
        )
        .bind(*target_space.as_uuid())
        .bind(steer_msg.to_string())
        .bind(chat.to_string())
        .bind(&author)
        .bind(shared_file.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let steers = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::SteerMessages {
            chat,
            message_ids: vec![steer_msg],
        },
    )
    .await
    .unwrap()
    .steer_messages()
    .unwrap();
    assert!(
        steers
            .model_text(&steers.messages[&steer_msg])
            .contains("name=\"ours.txt\"")
    );

    // Standing active run + quiet unfired check in `space`, plus foreign rows.
    let (active_run, unfired_check, foreign_active) = (Id::new(), Id::new(), Id::new());
    for (target_space, run, quiet, status, at, seq) in [
        (space, active_run, 0, "queued", t1.as_microseconds(), 1),
        (
            space,
            unfired_check,
            1,
            "succeeded",
            t2.as_microseconds(),
            2,
        ),
        (
            other_space,
            foreign_active,
            0,
            "queued",
            t1.as_microseconds(),
            1,
        ),
    ] {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, target_space)
            .await
            .unwrap();
        sqlx::query(
                "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, standing_work_id, quiet, standing_scheduled_at, status, seq, \
                     usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                     usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                     plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, 'cmd', 'm', 'automation', $6, $7, $8, $9, $10, \
                            0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(*target_space.as_uuid())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string())
            .bind(work.to_string())
            .bind(quiet)
            .bind(at)
            .bind(status)
            .bind(seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(
        read_projection_snapshot(
            &pool,
            space,
            ReadRequest::AutomationActiveRuns { work: Some(work) }
        )
        .await
        .unwrap()
        .automation_active_runs()
        .unwrap(),
        [active_run]
    );
    let occ = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::AutomationOccurrence {
            work,
            scheduled_at: t2,
        },
    )
    .await
    .unwrap()
    .automation_occurrence()
    .unwrap();
    assert!(occ.firing.is_none());
    assert_eq!(occ.check_run, Some(unfired_check));
    let handled = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::AutomationHandledOccurrences {
            work,
            from: t1,
            until: Some(t2),
        },
    )
    .await
    .unwrap()
    .automation_handled_occurrences()
    .unwrap();
    assert!(handled.contains(&t2));
    assert!(!handled.contains(&t1));
    assert_eq!(
        read_projection_snapshot(&pool, space, ReadRequest::AutomationUnfiredChecks)
            .await
            .unwrap()
            .automation_unfired_checks()
            .unwrap(),
        [unfired_check]
    );

    // Compaction-first HistorySnapshot skips compacted rows < up_to_seq.
    let (compacted_msg, boundary_msg, live_msg, hist_run) =
        (Id::new(), Id::new(), Id::new(), Id::new());
    let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
    for (id, seq) in [(compacted_msg, 1i64), (boundary_msg, 2), (live_msg, 3)] {
        sqlx::query(
            "INSERT INTO messages \
                 (space_id, message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, NULL, $4, 'm', 'm', $5, $6, '[]', '[]', 0, 0)",
        )
        .bind(*space.as_uuid())
        .bind(id.to_string())
        .bind(chat.to_string())
        .bind(&author)
        .bind(seq * 1_000_000)
        .bind(seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO compactions \
             (space_id, chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq) \
             VALUES ($1, $2, NULL, '', $3, 2, 'sum', 2)",
    )
    .bind(*space.as_uuid())
    .bind(chat.to_string())
    .bind(bot.to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
    insert_scope_run(
        &pool, space, hist_run, chat, None, bot, acting, "user", "running", live_msg, 3,
    )
    .await;
    let snapshot = read_projection_snapshot(
        &pool,
        space,
        ReadRequest::HistorySnapshot(crate::store::read::HistoryRequest {
            run: hist_run,
            chat,
            thread: None,
            group: false,
            bot,
            acting,
            after: Seq::ZERO,
            cutoff: Seq::from_i64(3).unwrap(),
            run_seq: Seq::from_i64(3).unwrap(),
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        }),
    )
    .await
    .unwrap()
    .history_snapshot()
    .unwrap();
    assert!(snapshot.message(compacted_msg).is_none());
    assert!(snapshot.message(boundary_msg).is_some());
    assert!(snapshot.message(live_msg).is_some());

    // Forced plans prove both Automation partial indexes satisfy `ORDER BY seq`
    // directly on PG regardless of shared-schema table statistics.
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx.conn_mut())
        .await
        .unwrap();
    sqlx::query("SET LOCAL enable_sort = off")
        .execute(tx.conn_mut())
        .await
        .unwrap();
    for (sql, expected_index) in [
        (
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND origin IN ('automation', 'standing_work') \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND standing_work_id = $2 ORDER BY seq ASC",
            "runs_standing_active",
        ),
        (
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND quiet = 1 AND standing_work_id = $2 \
                   AND standing_scheduled_at = 100 ORDER BY seq ASC LIMIT 1",
            "runs_standing_quiet",
        ),
    ] {
        let plan: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(*space.as_uuid())
            .bind(work.to_string())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<String, _>("QUERY PLAN"))
            .collect();
        assert!(
            plan.join("\n").contains(expected_index),
            "expected {expected_index} in plan for `{sql}`: {plan:?}"
        );
    }
    tx.rollback().await.unwrap();
    pool.close().await;
}

#[tokio::test]
async fn postgres_non_wakeup_commits_skip_redundant_next_wakeup_writes() {
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;

    use super::PostgresStore;
    use crate::store::{AppendRequest, ProjectedStore};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL wakeup skip test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(pg.clone(), std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();

    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let msg = Id::new();
    let run = Id::new();
    let action = Id::new();

    // First commit after lease acquire MUST write space_next_wakeups even though
    // UserJoined/ComputerCreated/BotCreated/ChatCreated do not change the deadline.
    projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
    assert_eq!(
        pg.wakeup_write_count(),
        1,
        "first planned commit on a fresh lease must persist space_next_wakeups"
    );

    // Non-wakeup MessageAdded commits with unchanged next_wakeup_at skip the SQL write.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:msg1".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": msg, "chat": chat, "text": "hello"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        pg.wakeup_write_count(),
        1,
        "non-wakeup MessageAdded with unchanged next_wakeup_at must skip write_next_wakeup"
    );

    // Wakeup-affecting RunQueued + RunStarted writes space_next_wakeups.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:run".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let after_run_start = pg.wakeup_write_count();
    assert_eq!(after_run_start, 2);

    // ActionStarted, ActionFinished, RunReply, RunStep all skip write_next_wakeup!
    for (key, draft) in [
            (
                "wakeup:action-start",
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({"run": run, "action": action, "step": 1, "tool": "shell", "arguments": {"command": "echo hi"}}),
                )
                .acting(owner),
            ),
            (
                "wakeup:action-finish",
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({"run": run, "action": action, "step": 1, "tool": "shell", "status": "succeeded", "output": "hi"}),
                )
                .acting(owner),
            ),
            (
                "wakeup:run-reply",
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({"run": run, "step": 1, "content": "done", "calls": []}),
                )
                .acting(owner),
            ),
            (
                "wakeup:run-step",
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(bot),
                    json!({"run": run, "step": 1, "tool_calls": 1}),
                )
                .acting(owner),
            ),
        ] {
            projected
                .append(AppendRequest::new(Id::new(), key.to_owned(), vec![draft]))
                .await
                .unwrap();
        }
    assert_eq!(
        pg.wakeup_write_count(),
        after_run_start,
        "ActionStarted/ActionFinished/RunReply/RunStep must skip redundant space_next_wakeups writes"
    );

    // Adding a scheduled Automation writes the new deadline to PostgreSQL.
    let due =
        Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 3_600_000_000).unwrap();
    let work = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:standing".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": "Later",
                        "prompt": "check",
                        "trigger": {"kind": "schedule", "at": due},
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(pg.wakeup_write_count(), after_run_start + 1);
    let persisted = crate::postgres::cluster::next_wakeup(&pool, space)
        .await
        .unwrap();
    assert_eq!(persisted, Some(due));

    // A subsequent non-wakeup commit while a deadline IS scheduled still skips the write.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:msg2".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.wakeup_write_count(), after_run_start + 1);

    projected.checkpoint().await.unwrap();
    drop(projected);
    pool.close().await;
}

#[tokio::test]
async fn archive_wakeup_rows_are_cached_and_invalidated_by_ledger_writes() {
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;

    use super::PostgresStore;
    use crate::store::archive::{
        ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
    };
    use crate::store::{AppendRequest, ArchiveStore, ProjectedStore};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL archive wakeup cache test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(pg.clone(), std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let now = Timestamp::now().as_microseconds();
    let day = 86_400_000_000_i64;

    // Opening primed the empty archive cache with one read. Hot appends
    // with the default disabled policy must not query the archive ledger.
    let after_open = pg.archive_wakeup_reads();
    projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-cache:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
    assert_eq!(pg.archive_wakeup_reads(), after_open);

    // A ledger write invalidates the cache and re-primes it once. The
    // active row contributes nothing while archiving is disabled.
    pg.upsert_workspace_archive(WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: computer,
        state: WorkspaceArchiveState::Active,
        last_awake_at: now,
        unassigned_since: None,
        archive_generation: 0,
        object_key: None,
        sha256: None,
        bytes: None,
        updated_at: now,
    })
    .await
    .unwrap();
    let after_active = pg.archive_wakeup_reads();
    assert!(
        after_active > after_open,
        "the ledger write must refresh the cache"
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "archive-cache:message-1".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "quiet"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        pg.archive_wakeup_reads(),
        after_active,
        "a hot append reuses the cached archive rows"
    );

    // Enabling archiving uses the cached row without another ledger read
    // and publishes its idle deadline.
    pg.set_workspace_archive_idle_days(7);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "archive-cache:message-2".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.archive_wakeup_reads(), after_active);
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(Timestamp::from_microseconds(now + 7 * day).unwrap())
    );

    // Turning archiving off still keeps an in-flight transfer's resume
    // deadline alive, even though the active row contributes nothing.
    pg.set_workspace_archive_idle_days(0);
    let in_flight = Id::new();
    pg.upsert_workspace_archive(WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: in_flight,
        state: WorkspaceArchiveState::Archiving,
        last_awake_at: now,
        unassigned_since: None,
        archive_generation: 1,
        object_key: Some("archives/in-flight.tar.gz".to_owned()),
        sha256: None,
        bytes: None,
        updated_at: now,
    })
    .await
    .unwrap();
    let after_in_flight = pg.archive_wakeup_reads();
    assert!(after_in_flight > after_active);
    let resumed = crate::postgres::cluster::next_wakeup(&pool, space)
        .await
        .unwrap()
        .expect("an in-flight transfer keeps a resume deadline");
    assert!(
        resumed.as_microseconds() >= now + ARCHIVE_RESUME_MICROS,
        "the resume deadline is at least now + {ARCHIVE_RESUME_MICROS}us"
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "archive-cache:message-3".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "still awake"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        pg.archive_wakeup_reads(),
        after_in_flight,
        "in-flight rows are served from the cache too"
    );
    assert!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap()
            .is_some(),
        "the resume deadline survives the hot append"
    );

    drop(projected);
    pool.close().await;
}

#[tokio::test]
async fn uncommitted_archive_ledger_refresh_keeps_the_wakeup_cache_empty() {
    use std::sync::Arc;

    use neha::time::Timestamp;

    use super::PostgresStore;
    use crate::db::begin_fenced;
    use crate::store::archive::{
        self, ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
    };
    use crate::store::{ArchiveStore, WakeupContext};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL uncommitted archive wakeup cache test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let now = Timestamp::now().as_microseconds();
    // Attach a projection context so every ledger mutation recomputes the
    // effective wakeup. The projection base is empty: only archive rows
    // contribute a deadline.
    pg.set_wakeup_context(Some(WakeupContext {
        write_lock: Arc::new(tokio::sync::Mutex::new(())),
        base: Arc::new(|_| Some(None)),
    }));
    let active = |computer: Id, awake: i64| WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: computer,
        state: WorkspaceArchiveState::Active,
        last_awake_at: awake,
        unassigned_since: None,
        archive_generation: 0,
        object_key: None,
        sha256: None,
        bytes: None,
        updated_at: awake,
    };

    // A committed ledger write primes the cache with its committed rows.
    pg.upsert_workspace_archive(active(Id::new(), now))
        .await
        .unwrap();
    assert!(
        pg.cached_archive_wakeup_rows().is_some(),
        "a committed ledger write primes the wakeup cache"
    );
    let primed_reads = pg.archive_wakeup_reads();

    // A ledger transaction writes an in-flight row and refreshes the
    // wakeup, then is dropped before commit. It scheduled a resume
    // deadline in the transaction, but neither that write nor its row may
    // survive the rollback.
    let rolled_back = Id::new();
    let mut tx = begin_fenced(&pool, space, &pg.lease).await.unwrap();
    archive::upsert_workspace_archive(
        &mut tx.exec(),
        &WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: rolled_back,
            state: WorkspaceArchiveState::Archiving,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("archives/uncommitted.tar.gz".to_owned()),
            sha256: None,
            bytes: None,
            updated_at: now,
        },
    )
    .await
    .unwrap();
    let context = pg.wakeup_context();
    let wakeup = pg
        .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
        .await
        .unwrap();
    assert!(
        wakeup
            .wrote
            .flatten()
            .is_some_and(|due| due.as_microseconds() >= now + ARCHIVE_RESUME_MICROS),
        "the transaction would have scheduled the in-flight resume deadline"
    );
    assert!(
        wakeup.rows.is_some(),
        "the refresh read the ledger rows inside the transaction"
    );
    assert!(
        pg.archive_wakeup_reads() > primed_reads,
        "the in-flight refresh read the ledger"
    );
    drop(tx);
    assert!(
        pg.cached_archive_wakeup_rows().is_none(),
        "an uncommitted refresh must not leave its rows in the wakeup cache"
    );
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        None,
        "the rolled-back transaction persisted no deadline"
    );

    // The next committed ledger write re-reads the database and caches
    // only the real committed rows.
    let reads_before = pg.archive_wakeup_reads();
    pg.upsert_workspace_archive(active(Id::new(), now))
        .await
        .unwrap();
    assert_eq!(
        pg.archive_wakeup_reads(),
        reads_before + 1,
        "the next write re-reads the ledger once"
    );
    let cached = pg
        .cached_archive_wakeup_rows()
        .expect("the committed write primed the cache again");
    assert_eq!(
        cached.len(),
        2,
        "only the two committed Active rows are cached: {cached:?}"
    );
    assert!(
        !format!("{cached:?}").contains("Archiving"),
        "the rolled-back in-flight row never entered the cache: {cached:?}"
    );

    drop(pg);
    pool.close().await;
}

#[tokio::test]
async fn postgres_nul_bytes_in_projected_text_and_reasoning_persist_without_0x00_error() {
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};

    use super::PostgresStore;
    use crate::store::{AppendRequest, ProjectedStore, RecordBackend};

    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(pg.clone(), std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();

    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let msg = Id::new();
    let run = Id::new();
    let action = Id::new();

    // Simulate legacy events or pasted text containing embedded NUL bytes (`\0`).
    // PostgreSQL TEXT columns reject 0x00, so projection writes replace NUL with
    // U+FFFD and reasoning writes replace NUL with a 1-byte space rather than
    // aborting the transaction.
    let setup_commit = projected
            .append(AppendRequest::new(
                Id::new(),
                "nul:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": msg, "chat": chat, "text": "paste\0here"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": run, "action": action, "step": 1, "tool": "shell", "arguments": {"command": "head -60 /bin/ls"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "action": action,
                            "step": 1,
                            "tool": "shell",
                            "status": "succeeded",
                            "output": "exit code: 0\nstdout:\n\x7fELF\x00\x00done",
                            "error": "warn\x00note",
                            "truncated": false,
                            "omitted_bytes": 0,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

    let msg_seq = setup_commit
        .events
        .iter()
        .find(|event| event.kind == EventKind::MessageAdded)
        .expect("MessageAdded event recorded")
        .seq;
    let reasoning = neha_record::store::ReasoningRow {
        text: Some("think\0step".to_owned()),
        preview: "think\0step".to_owned(),
        text_bytes: "think\0step".len() as u64,
        omitted_bytes: 0,
        redacted: false,
    };
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "nul:reasoning-and-compaction".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({"run": run, "step": 1, "content": "done\0ok", "calls": []}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ChatCompacted,
                        Author::Bot(bot),
                        json!({
                            "chat": chat,
                            "thread": null,
                            "bot": bot,
                            "up_to_seq": msg_seq,
                            "summary": "compact\0summary",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_reasoning(neha_record::store::ReasoningWrite {
                run,
                step: 1,
                row: Some(reasoning),
            }),
        )
        .await
        .unwrap();

    let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
        .await
        .unwrap();
    let (stored_output, stored_error): (String, Option<String>) = sqlx::query_as(
        "SELECT output, error FROM run_actions WHERE space_id = $1 AND action_id = $2",
    )
    .bind(*space.as_uuid())
    .bind(action.to_string())
    .fetch_one(tx.conn_mut())
    .await
    .unwrap();
    assert_eq!(
        stored_output,
        "exit code: 0\nstdout:\n\x7fELF\u{FFFD}\u{FFFD}done"
    );
    assert_eq!(stored_error.as_deref(), Some("warn\u{FFFD}note"));

    let (stored_message, stored_compacted_summary): (String, Option<String>) = sqlx::query_as(
        "SELECT text, compacted_summary FROM messages WHERE space_id = $1 AND message_id = $2",
    )
    .bind(*space.as_uuid())
    .bind(msg.to_string())
    .fetch_one(tx.conn_mut())
    .await
    .unwrap();
    assert_eq!(stored_message, "paste\u{FFFD}here");
    assert_eq!(
        stored_compacted_summary.as_deref(),
        Some("compact\u{FFFD}summary")
    );
    tx.commit().await.unwrap();

    let stored_reasoning = pg.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored_reasoning.row.text.as_deref(), Some("think step"));
    assert_eq!(stored_reasoning.row.preview, "think step");

    projected.checkpoint().await.unwrap();
    drop(projected);
    pool.close().await;
}

#[tokio::test]
async fn postgres_open_refuses_lagging_pre_78_space_without_min_reader_version() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();

    // Seed a pre-78 Space that has advanced events (`last_seq = 5`),
    // lagging `projection_seq = 2`, and no per-Space `min_reader_version`
    // row while `neha_schema.min_reader_version` is already >= 78.
    let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
        .await
        .unwrap();
    sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 5)")
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
    sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '2')")
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let err = super::PostgresStore::open((*pool).clone(), space)
        .await
        .err();
    assert!(
        matches!(err, Some(crate::store::SqlError::Refused(_))),
        "opening a lagging pre-78 Space must refuse before inserting min_reader_version: {err:?}"
    );

    // Verify min_reader_version was NOT written by the refused open.
    let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
        .await
        .unwrap();
    let stored_min: Option<String> = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(*space.as_uuid())
    .fetch_optional(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(stored_min, None);
}

#[tokio::test]
async fn deferred_wake_due_is_cached_and_invalidated_by_mutators() {
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;
    use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

    use super::PostgresStore;
    use crate::store::{AppendRequest, DeferredWakeStore, ProjectedStore};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL deferred wake cache test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(pg.clone(), std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();

    // First planned append misses the deferred-wake cache once and caches `None`.
    projected
            .append(AppendRequest::new(
                Id::new(),
                "dw-cache:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
    let after_first = pg.deferred_wake_wakeup_reads();
    assert_eq!(after_first, 1);

    // Subsequent appends hit the cached `None` without querying `deferred_wakes`.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "dw-cache:msg1".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "hi"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.deferred_wake_wakeup_reads(), after_first);

    // Upserting a pending deferred wake invalidates both caches and nudges
    // `space_next_wakeups`.
    let now = Timestamp::now();
    let due = Timestamp::from_microseconds(now.as_microseconds() + 120_000_000).unwrap();
    pg.upsert_deferred_wake(DeferredWakeRow {
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        acting_user_id: owner,
        origin_run_id: Id::new(),
        origin_message_id: Id::new(),
        origin_automation_id: None,
        origin_attended: true,
        externally_tainted: false,
        reason: "check build".to_owned(),
        due_at: Some(due),
        consecutive_wakes: 0,
        status: DeferredWakeStatus::Pending,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(due)
    );
    assert!(pg.cached_deferred_wake_due().is_none());

    // Next append reloads the cache once (`Some(due)`), then caches it.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "dw-cache:msg2".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "waiting"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.deferred_wake_wakeup_reads(), after_first + 1);
    assert_eq!(pg.cached_deferred_wake_due(), Some(Some(due)));

    // Cancelling invalidates both caches so the next append clears stale
    // `space_next_wakeups`.
    let cancelled = pg
        .cancel_pending_deferred_wakes(chat, None, Some(bot), None, now)
        .await
        .unwrap();
    assert_eq!(cancelled, 1);
    assert!(pg.cached_deferred_wake_due().is_none());

    projected
        .append(AppendRequest::new(
            Id::new(),
            "dw-cache:msg3".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "cancelled"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.deferred_wake_wakeup_reads(), after_first + 2);
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        None
    );

    projected.checkpoint().await.unwrap();
    drop(projected);
    pool.close().await;
}

#[tokio::test]
async fn deferred_wake_claim_invalidates_the_cached_due_before_computing_the_wakeup() {
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;
    use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

    use super::PostgresStore;
    use crate::store::{AppendRequest, DeferredWakeClaim, DeferredWakeStore, ProjectedStore};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL deferred wake claim cache test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(pg.clone(), std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "dw-claim:setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    let now = Timestamp::now();
    let due = Timestamp::from_microseconds(now.as_microseconds() + 120_000_000).unwrap();
    pg.upsert_deferred_wake(DeferredWakeRow {
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        acting_user_id: owner,
        origin_run_id: Id::new(),
        origin_message_id: Id::new(),
        origin_automation_id: None,
        origin_attended: true,
        externally_tainted: false,
        reason: "check build".to_owned(),
        due_at: Some(due),
        consecutive_wakes: 0,
        status: DeferredWakeStatus::Pending,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Warm `cached_deferred_wake_due` to `Some(due)` with a plain append.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "dw-claim:warm".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "warm"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(pg.cached_deferred_wake_due(), Some(Some(due)));
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(due)
    );

    // An append that atomically claims the wake must drop the cached due_at
    // before computing `space_next_wakeups`.
    let command = Id::new();
    let queued = EventDraft::new(
        EventKind::RunQueued,
        Author::Bot(bot),
        json!({
            "run": Id::new(),
            "chat": chat,
            "bot": bot,
            "command": command,
            "message": Id::new(),
        }),
    )
    .acting(owner);
    projected
        .append(
            AppendRequest::new(command, "dw-claim:fire", vec![queued]).with_deferred_wake_claim(
                DeferredWakeClaim {
                    bot,
                    chat,
                    thread: None,
                    expected_due_at: due,
                    now: Timestamp::from_microseconds(due.as_microseconds() + 1_000_000).unwrap(),
                },
            ),
        )
        .await
        .unwrap();
    let fired = pg.deferred_wake(bot, chat, None).await.unwrap().unwrap();
    assert_eq!(fired.status, DeferredWakeStatus::Fired);
    assert_eq!(fired.due_at, None);
    assert_eq!(pg.cached_deferred_wake_due(), Some(None));
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        None,
        "the fired wake's old due_at must not remain in space_next_wakeups"
    );

    projected.checkpoint().await.unwrap();
    drop(projected);
    pool.close().await;
}
