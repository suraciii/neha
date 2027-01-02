use neha::id::Id;
use neha::seq::Seq;
use serde_json::json;
use sqlx::Row as _;
use sqlx::sqlite::SqlitePoolOptions;

use super::{ReadRequest, read_projection};
use crate::schema;
use crate::store::read::{
    DeliveryContextQuery, LaneRunQuery, PendingDeliveryQuery, QueuePlaceQuery,
};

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

struct RunSeed {
    chat: Id,
    thread: Option<Id>,
    bot: Id,
    acting: Id,
    origin: &'static str,
    status: &'static str,
    subagent: bool,
    delivered: bool,
    seq: i64,
}

impl RunSeed {
    fn main(chat: Id, thread: Option<Id>, bot: Id, acting: Id, seq: i64) -> Self {
        Self {
            chat,
            thread,
            bot,
            acting,
            origin: "user",
            status: "succeeded",
            subagent: false,
            delivered: false,
            seq,
        }
    }

    fn child(chat: Id, thread: Option<Id>, bot: Id, acting: Id, seq: i64) -> Self {
        Self {
            origin: "subagent",
            subagent: true,
            ..Self::main(chat, thread, bot, acting, seq)
        }
    }
}

async fn insert_run(pool: &sqlx::SqlitePool, run: Id, seed: &RunSeed) {
    sqlx::query(
        "INSERT INTO runs (\
                 run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 usage_web_search_requests, \
                 steps_json, plan_json, subagent, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', ?, ?)",
    )
    .bind(run.to_string())
    .bind(seed.chat.to_string())
    .bind(seed.thread.map(|thread| thread.to_string()))
    .bind(seed.bot.to_string())
    .bind(seed.acting.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(seed.origin)
    .bind(seed.status)
    .bind(seed.seq)
    .bind(seed.subagent.then(|| Id::new().to_string()))
    .bind(i64::from(seed.delivered))
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_cursor(
    pool: &sqlx::SqlitePool,
    chat: Id,
    message: Id,
    seq: i64,
    thread: Option<Id>,
    bot: Option<Id>,
) {
    sqlx::query(
        "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted, bot_id) \
             VALUES (?, ?, ?, '{}', '', '', 0, ?, '[]', '[]', 0, 0, ?)",
    )
    .bind(message.to_string())
    .bind(chat.to_string())
    .bind(thread.map(|thread| thread.to_string()))
    .bind(seq)
    .bind(bot.map(|bot| bot.to_string()))
    .execute(pool)
    .await
    .unwrap();
}

/// Inserts a Run whose anchor Message lives in `messages`.
async fn insert_anchored_run(pool: &sqlx::SqlitePool, thread: Option<Id>, run: Id, seed: RunSeed) {
    let message = Id::new();
    insert_cursor(pool, seed.chat, message, seed.seq, thread, Some(seed.bot)).await;
    insert_run(pool, run, &seed).await;
    sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
        .bind(message.to_string())
        .bind(run.to_string())
        .execute(pool)
        .await
        .unwrap();
}

async fn insert_task(
    pool: &sqlx::SqlitePool,
    task: Id,
    group: Id,
    state: &str,
    active_run: Option<Id>,
    needs: &[Id],
    seq: i64,
) {
    sqlx::query(
        "INSERT INTO tasks (\
                 task_id, group_id, root_message_id, thread_id, owner_id, state, \
                 active_run_id, created, changed_seq, tags_json, needs_json\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', ?)",
    )
    .bind(task.to_string())
    .bind(group.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(state)
    .bind(active_run.map(|run| run.to_string()))
    .bind(seq)
    .bind(seq)
    .bind(json!(needs.iter().map(Id::to_string).collect::<Vec<_>>()).to_string())
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_question(
    pool: &sqlx::SqlitePool,
    question: Id,
    chat: Id,
    decision: bool,
    expired: bool,
    closed: bool,
    seq: i64,
) {
    sqlx::query(
        "INSERT INTO questions (\
                 question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, \
                 input_json, decision_json, expired, closed, seq\
             ) VALUES (?, ?, ?, ?, ?, ?, 0, 'call', '{}', ?, ?, ?, ?)",
    )
    .bind(question.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(chat.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(decision.then(|| json!({"kind": "answered", "text": "yes"}).to_string()))
    .bind(i64::from(expired))
    .bind(i64::from(closed))
    .bind(seq)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn pending_deliveries_keep_only_terminal_unread_runs_of_their_scope() {
    let pool = pool().await;
    let (chat, other_chat) = (Id::new(), Id::new());
    let bot = Id::new();
    let (acting, other_acting) = (Id::new(), Id::new());
    let (thread, other_thread) = (Id::new(), Id::new());
    let succeeded = Id::new();
    let failed = Id::new();
    let cancelled = Id::new();
    let delivered = Id::new();
    let running = Id::new();
    let other_thread_run = Id::new();
    let other_acting_run = Id::new();
    let other_bot_run = Id::new();
    let main = Id::new();
    let chat_level = Id::new();

    insert_run(
        &pool,
        succeeded,
        &RunSeed::child(chat, Some(thread), bot, acting, 1),
    )
    .await;
    insert_run(
        &pool,
        failed,
        &RunSeed {
            status: "failed",
            ..RunSeed::child(chat, Some(thread), bot, acting, 2)
        },
    )
    .await;
    insert_run(
        &pool,
        cancelled,
        &RunSeed {
            status: "cancelled",
            ..RunSeed::child(chat, Some(thread), bot, acting, 3)
        },
    )
    .await;
    insert_run(
        &pool,
        delivered,
        &RunSeed {
            delivered: true,
            ..RunSeed::child(chat, Some(thread), bot, acting, 4)
        },
    )
    .await;
    insert_run(
        &pool,
        running,
        &RunSeed {
            status: "running",
            ..RunSeed::child(chat, Some(thread), bot, acting, 5)
        },
    )
    .await;
    insert_run(
        &pool,
        other_thread_run,
        &RunSeed::child(chat, Some(other_thread), bot, acting, 6),
    )
    .await;
    insert_run(
        &pool,
        other_acting_run,
        &RunSeed::child(chat, Some(thread), bot, other_acting, 7),
    )
    .await;
    insert_run(
        &pool,
        other_bot_run,
        &RunSeed::child(chat, Some(thread), Id::new(), acting, 8),
    )
    .await;
    insert_run(
        &pool,
        main,
        &RunSeed::main(chat, Some(thread), bot, acting, 9),
    )
    .await;
    insert_run(
        &pool,
        chat_level,
        &RunSeed::child(other_chat, None, bot, acting, 10),
    )
    .await;

    let scoped = read_projection(
        &pool,
        ReadRequest::PendingDeliveries(PendingDeliveryQuery {
            bot,
            chat: Some(chat),
            acting: Some(acting),
            cancelled: true,
        }),
    )
    .await
    .unwrap()
    .pending_deliveries()
    .unwrap();
    // The Thread a delivery belongs to is resolved from the anchor
    // Message on Hot, so the projection read returns every Thread.
    assert_eq!(
        scoped.iter().map(|run| run.id).collect::<Vec<_>>(),
        [succeeded, failed, cancelled, other_thread_run]
    );
    // The queue never wakes for a stopped Subagent, so its read excludes
    // the cancelled child and cannot let it claim its scope.
    let waking = read_projection(
        &pool,
        ReadRequest::PendingDeliveries(PendingDeliveryQuery {
            bot,
            chat: Some(chat),
            acting: Some(acting),
            cancelled: false,
        }),
    )
    .await
    .unwrap()
    .pending_deliveries()
    .unwrap();
    assert_eq!(
        waking.iter().map(|run| run.id).collect::<Vec<_>>(),
        [succeeded, failed, other_thread_run]
    );

    let bot_wide = read_projection(
        &pool,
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
        bot_wide.iter().map(|run| run.id).collect::<Vec<_>>(),
        [
            succeeded,
            failed,
            cancelled,
            other_thread_run,
            other_acting_run,
            chat_level
        ]
    );

    let empty = read_projection(
        &pool,
        ReadRequest::PendingDeliveries(PendingDeliveryQuery {
            bot: Id::new(),
            chat: None,
            acting: None,
            cancelled: true,
        }),
    )
    .await
    .unwrap()
    .pending_deliveries()
    .unwrap();
    assert!(empty.is_empty());
    pool.close().await;
}

#[tokio::test]
async fn active_run_count_counts_only_queued_and_running_main_runs() {
    let pool = pool().await;
    let chat = Id::new();
    let bot = Id::new();
    let acting = Id::new();
    for (status, subagent) in [
        ("queued", false),
        ("running", false),
        ("waiting", false),
        ("succeeded", false),
        ("running", true),
    ] {
        insert_run(
            &pool,
            Id::new(),
            &RunSeed {
                status,
                subagent,
                ..RunSeed::main(chat, None, bot, acting, 1)
            },
        )
        .await;
    }
    insert_run(
        &pool,
        Id::new(),
        &RunSeed {
            status: "running",
            ..RunSeed::main(chat, None, Id::new(), acting, 2)
        },
    )
    .await;

    let count = read_projection(&pool, ReadRequest::ActiveRunCount { bot })
        .await
        .unwrap()
        .active_run_count()
        .unwrap();
    assert_eq!(count, 2);
    let unknown = read_projection(&pool, ReadRequest::ActiveRunCount { bot: Id::new() })
        .await
        .unwrap()
        .active_run_count()
        .unwrap();
    assert_eq!(unknown, 0);
    pool.close().await;
}

#[tokio::test]
async fn lane_runs_name_the_earliest_queued_run_and_a_working_subagent_lane() {
    let pool = pool().await;
    let (bot, other_bot) = (Id::new(), Id::new());
    let (chat, acting) = (Id::new(), Id::new());
    let (subagent, other_subagent) = (Id::new(), Id::new());
    let (earliest, later, running) = (Id::new(), Id::new(), Id::new());
    insert_run(
        &pool,
        running,
        &RunSeed {
            status: "running",
            ..RunSeed::main(chat, None, bot, acting, 1)
        },
    )
    .await;
    insert_run(
        &pool,
        later,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(chat, None, bot, acting, 7)
        },
    )
    .await;
    insert_run(
        &pool,
        earliest,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(chat, None, bot, acting, 3)
        },
    )
    .await;
    // Another Bot's earlier Run and another Subagent's Run never enter
    // this lane's answer.
    insert_run(
        &pool,
        Id::new(),
        &RunSeed {
            status: "queued",
            ..RunSeed::main(chat, None, other_bot, acting, 0)
        },
    )
    .await;
    let other_child = Id::new();
    insert_run(
        &pool,
        other_child,
        &RunSeed {
            status: "queued",
            ..RunSeed::child(chat, None, bot, acting, 5)
        },
    )
    .await;
    sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
        .bind(other_subagent.to_string())
        .bind(other_child.to_string())
        .execute(&pool)
        .await
        .unwrap();

    let other_chat = Id::new();
    let other_chat_run = Id::new();
    insert_run(
        &pool,
        other_chat_run,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(other_chat, None, bot, acting, 2)
        },
    )
    .await;

    let main = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(chat),
            thread: None,
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(main.queued, Some(earliest));
    assert!(
        main.active_run.is_none(),
        "a Main lane never blocks its own queue"
    );

    let main_other_chat = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(other_chat),
            thread: None,
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(main_other_chat.queued, Some(other_chat_run));

    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::ActiveLaneRunCount {
                bot,
                chat,
                thread: None,
            },
        )
        .await
        .unwrap()
        .active_run_count()
        .unwrap(),
        3
    );
    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::ActiveLaneRunCount {
                bot,
                chat: other_chat,
                thread: None,
            },
        )
        .await
        .unwrap()
        .active_run_count()
        .unwrap(),
        1
    );
    let active_mains = read_projection(&pool, ReadRequest::ActiveMainRuns { bot })
        .await
        .unwrap()
        .active_main_runs()
        .unwrap();
    assert_eq!(
        active_mains
            .iter()
            .map(|entry| (entry.run, entry.chat))
            .collect::<Vec<_>>(),
        vec![
            (running, chat),
            (other_chat_run, other_chat),
            (earliest, chat),
            (later, chat),
        ]
    );

    let other = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: None,
            thread: None,
            subagent: Some(other_subagent),
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(other.queued, Some(other_child));
    assert!(other.active_run.is_none());

    // The lane's own earlier Run blocks a follow-up: the child never works
    // two turns at once.
    let blocked_child = Id::new();
    insert_run(
        &pool,
        blocked_child,
        &RunSeed {
            status: "running",
            ..RunSeed::child(chat, None, bot, acting, 9)
        },
    )
    .await;
    sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
        .bind(subagent.to_string())
        .bind(blocked_child.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let blocked = read_projection(
        &pool,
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
    assert!(blocked.queued.is_none());
    assert_eq!(blocked.active_run, Some(blocked_child));

    let active_subagents = read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot })
        .await
        .unwrap()
        .active_subagent_runs()
        .unwrap();
    assert_eq!(
        active_subagents
            .iter()
            .map(|entry| (entry.run, entry.subagent))
            .collect::<Vec<_>>(),
        vec![(other_child, other_subagent), (blocked_child, subagent)]
    );
    assert!(
        read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot: Id::new() },)
            .await
            .unwrap()
            .active_subagent_runs()
            .unwrap()
            .is_empty()
    );

    let empty = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot: Id::new(),
            chat: Some(chat),
            thread: None,
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert!(empty.queued.is_none());
    assert!(empty.active_run.is_none());
    pool.close().await;
}

#[tokio::test]
async fn queue_place_counts_only_the_earlier_active_main_runs() {
    let pool = pool().await;
    let (bot, other_bot) = (Id::new(), Id::new());
    let (chat, acting) = (Id::new(), Id::new());
    for (status, seq) in [
        ("running", 1),
        ("waiting", 2),
        ("queued", 4),
        ("succeeded", 6),
    ] {
        insert_run(
            &pool,
            Id::new(),
            &RunSeed {
                status,
                ..RunSeed::main(chat, None, bot, acting, seq)
            },
        )
        .await;
    }
    insert_run(
        &pool,
        Id::new(),
        &RunSeed::child(chat, None, bot, acting, 0),
    )
    .await;
    insert_run(
        &pool,
        Id::new(),
        &RunSeed::main(chat, None, other_bot, acting, 0),
    )
    .await;

    // Another Conversation's earlier active Run does not affect this
    // Conversation's queue place.
    let other_chat = Id::new();
    insert_run(
        &pool,
        Id::new(),
        &RunSeed {
            status: "running",
            ..RunSeed::main(other_chat, None, bot, acting, 0)
        },
    )
    .await;

    let place = |bot: Id, chat: Id, before: i64| {
        read_projection(
            &pool,
            ReadRequest::QueuePlace(QueuePlaceQuery {
                bot,
                chat,
                thread: None,
                before: Seq::from_i64(before).unwrap(),
            }),
        )
    };
    // A Running Run holds a place; a Waiting Run, a Subagent Run, and
    // Runs in other Conversations do not.
    assert_eq!(place(bot, chat, 5).await.unwrap().queue_place().unwrap(), 3);
    assert_eq!(place(bot, chat, 1).await.unwrap().queue_place().unwrap(), 1);
    assert_eq!(
        place(bot, other_chat, 1)
            .await
            .unwrap()
            .queue_place()
            .unwrap(),
        2
    );
    assert_eq!(
        place(Id::new(), chat, 0)
            .await
            .unwrap()
            .queue_place()
            .unwrap(),
        1
    );
    pool.close().await;
}

#[tokio::test]
async fn delivery_context_reads_the_thread_scope_and_the_cursor_budget() {
    let pool = pool().await;
    let (bot, other_bot) = (Id::new(), Id::new());
    let (chat, other_chat) = (Id::new(), Id::new());
    let (acting, other_acting) = (Id::new(), Id::new());
    let (thread, other_thread) = (Id::new(), Id::new());
    // The Thread's latest human Message is at seq 10; a later Bot Message
    // at seq 20 carries `bot_id` and does not reset the human cursor.
    insert_cursor(&pool, chat, Id::new(), 10, Some(thread), None).await;
    insert_cursor(&pool, chat, Id::new(), 20, Some(thread), Some(bot)).await;

    // Active main Runs in `(bot, chat, acting)` are returned for Hot
    // point-read verification; another acting User or Bot is excluded.
    let working_in_thread = Id::new();
    let working_other_thread = Id::new();
    let working_other_acting = Id::new();
    insert_anchored_run(
        &pool,
        Some(thread),
        working_in_thread,
        RunSeed {
            status: "running",
            ..RunSeed::main(chat, Some(thread), bot, acting, 9)
        },
    )
    .await;
    insert_anchored_run(
        &pool,
        Some(other_thread),
        working_other_thread,
        RunSeed {
            status: "running",
            ..RunSeed::main(chat, Some(other_thread), bot, acting, 13)
        },
    )
    .await;
    insert_anchored_run(
        &pool,
        Some(thread),
        working_other_acting,
        RunSeed {
            status: "running",
            ..RunSeed::main(chat, Some(thread), bot, other_acting, 9)
        },
    )
    .await;

    // Deliveries after the User cursor count toward the budget: 12, 15,
    // and the queued 18. The delivery at 8 precedes the User Message, the
    // other Bot's delivery never counts, and the other Thread's delivery
    // belongs to a different scope.
    for (seq, status) in [(8, "succeeded"), (12, "succeeded"), (15, "succeeded")] {
        insert_anchored_run(
            &pool,
            Some(thread),
            Id::new(),
            RunSeed {
                origin: "subagent_delivery",
                status,
                ..RunSeed::main(chat, Some(thread), bot, acting, seq)
            },
        )
        .await;
    }
    // An anchor Message in `chat` resolves its own Thread (`thread`)
    // independently of messages in `other_chat`.
    let queued_delivery = Id::new();
    let repeated_anchor = Id::new();
    insert_cursor(&pool, chat, repeated_anchor, 17, Some(thread), Some(bot)).await;
    insert_cursor(
        &pool,
        other_chat,
        Id::new(),
        22,
        Some(other_thread),
        Some(bot),
    )
    .await;
    insert_run(
        &pool,
        queued_delivery,
        &RunSeed {
            origin: "subagent_delivery",
            status: "queued",
            ..RunSeed::main(chat, Some(thread), bot, acting, 18)
        },
    )
    .await;
    sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
        .bind(repeated_anchor.to_string())
        .bind(queued_delivery.to_string())
        .execute(&pool)
        .await
        .unwrap();

    insert_anchored_run(
        &pool,
        Some(thread),
        Id::new(),
        RunSeed {
            origin: "subagent_delivery",
            ..RunSeed::main(chat, Some(thread), other_bot, acting, 30)
        },
    )
    .await;
    insert_anchored_run(
        &pool,
        Some(other_thread),
        Id::new(),
        RunSeed {
            origin: "subagent_delivery",
            ..RunSeed::main(chat, Some(other_thread), bot, acting, 30)
        },
    )
    .await;
    let queued_user = Id::new();
    insert_anchored_run(
        &pool,
        Some(thread),
        queued_user,
        RunSeed {
            origin: "user",
            status: "queued",
            ..RunSeed::main(chat, Some(thread), bot, acting, 19)
        },
    )
    .await;
    // A delivery whose anchor Message has no Thread (or no cursor row at
    // all) belongs to the private Chat line, matching Hot `State::message`.
    insert_anchored_run(
        &pool,
        None,
        Id::new(),
        RunSeed {
            origin: "subagent_delivery",
            ..RunSeed::main(chat, None, bot, acting, 25)
        },
    )
    .await;
    insert_run(
        &pool,
        Id::new(),
        &RunSeed {
            origin: "subagent_delivery",
            ..RunSeed::main(chat, None, bot, acting, 26)
        },
    )
    .await;

    let context = |thread: Option<Id>, include_budget: bool| {
        read_projection(
            &pool,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread,
                since: None,
                include_budget,
                claim_deliveries_only: false,
            }),
        )
    };
    let pre_lock = context(Some(thread), false)
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
    assert_eq!(pre_lock.deliveries_since_user, 0);
    let mut active = pre_lock.active_runs.clone();
    active.sort_unstable();
    let mut expected_active = vec![working_in_thread, queued_delivery, queued_user];
    expected_active.sort_unstable();
    assert_eq!(active, expected_active);
    let other_thread_ctx = context(Some(other_thread), false)
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
    assert_eq!(other_thread_ctx.active_runs, [working_other_thread]);

    let in_thread = context(Some(thread), true)
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
    assert_eq!(
        in_thread.deliveries_since_user, 3,
        "deliveries at 12, 15, and repeated-anchor 18 count after User cursor at 10; \
             a missing-anchor delivery does not enter a Thread"
    );
    let private = context(None, true)
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
    assert_eq!(
        private.deliveries_since_user, 2,
        "both the NULL-thread delivery (25) and missing-anchor delivery (26) count on private line"
    );
    let other = read_projection(
        &pool,
        ReadRequest::DeliveryContext(DeliveryContextQuery {
            bot,
            chat,
            acting: other_acting,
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
    assert_eq!(other.active_runs, [working_other_acting]);
    assert_eq!(other.deliveries_since_user, 0);

    // A Task's claim cursor bounds the count too, and never hides the
    // User Message that resets it: the later cursor is where it starts.
    // A later human cursor at 30 and one more delivery at 32 decide it.
    insert_cursor(&pool, chat, Id::new(), 30, Some(thread), None).await;
    insert_anchored_run(
        &pool,
        Some(thread),
        Id::new(),
        RunSeed {
            origin: "subagent_delivery",
            status: "succeeded",
            ..RunSeed::main(chat, Some(thread), bot, acting, 32)
        },
    )
    .await;
    for (since, expected) in [(Some(14), 1), (Some(31), 1), (Some(33), 0), (None, 1)] {
        let claimed = read_projection(
            &pool,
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
    pool.close().await;
}

#[tokio::test]
async fn thread_scoped_lane_queries_isolate_sibling_threads_in_one_group() {
    let pool = pool().await;
    let (bot, group, chat, acting) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (thread_a, thread_b) = (Id::new(), Id::new());
    let (run_a1, run_a2, run_b1, run_b2, run_chat) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());

    insert_run(
        &pool,
        run_a1,
        &RunSeed {
            status: "running",
            ..RunSeed::main(group, Some(thread_a), bot, acting, 1)
        },
    )
    .await;
    insert_run(
        &pool,
        run_a2,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(group, Some(thread_a), bot, acting, 2)
        },
    )
    .await;
    insert_run(
        &pool,
        run_b1,
        &RunSeed {
            status: "running",
            ..RunSeed::main(group, Some(thread_b), bot, acting, 3)
        },
    )
    .await;
    insert_run(
        &pool,
        run_b2,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(group, Some(thread_b), bot, acting, 4)
        },
    )
    .await;
    insert_run(
        &pool,
        run_chat,
        &RunSeed {
            status: "running",
            ..RunSeed::main(chat, None, bot, acting, 5)
        },
    )
    .await;

    let lane_a = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(group),
            thread: Some(thread_a),
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(lane_a.active_run, None);
    assert_eq!(lane_a.queued, Some(run_a2));

    let lane_b = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(group),
            thread: Some(thread_b),
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(lane_b.active_run, None);
    assert_eq!(lane_b.queued, Some(run_b2));

    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::ActiveLaneRunCount {
                bot,
                chat: group,
                thread: Some(thread_a),
            },
        )
        .await
        .unwrap()
        .active_run_count()
        .unwrap(),
        2
    );
    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::ActiveLaneRunCount {
                bot,
                chat: group,
                thread: Some(thread_b),
            },
        )
        .await
        .unwrap()
        .active_run_count()
        .unwrap(),
        2
    );
    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::ActiveLaneRunCount {
                bot,
                chat: group,
                thread: None,
            },
        )
        .await
        .unwrap()
        .active_run_count()
        .unwrap(),
        0
    );

    let place_a2 = read_projection(
        &pool,
        ReadRequest::QueuePlace(QueuePlaceQuery {
            bot,
            chat: group,
            thread: Some(thread_a),
            before: Seq::from_i64(2).unwrap(),
        }),
    )
    .await
    .unwrap()
    .queue_place()
    .unwrap();
    assert_eq!(place_a2, 2);
    let place_b1 = read_projection(
        &pool,
        ReadRequest::QueuePlace(QueuePlaceQuery {
            bot,
            chat: group,
            thread: Some(thread_b),
            before: Seq::from_i64(3).unwrap(),
        }),
    )
    .await
    .unwrap()
    .queue_place()
    .unwrap();
    assert_eq!(place_b1, 1);

    let mains = read_projection(&pool, ReadRequest::ActiveMainRuns { bot })
        .await
        .unwrap()
        .active_main_runs()
        .unwrap();
    let pairs: Vec<(Id, Option<Id>)> = mains.into_iter().map(|m| (m.chat, m.thread)).collect();
    assert!(pairs.contains(&(group, Some(thread_a))));
    assert!(pairs.contains(&(group, Some(thread_b))));
    assert!(pairs.contains(&(chat, None)));

    pool.close().await;
}

#[tokio::test]
async fn active_task_for_run_returns_only_the_bound_task() {
    let pool = pool().await;
    let (run, other_run, group) = (Id::new(), Id::new(), Id::new());
    let (task, other_task) = (Id::new(), Id::new());
    insert_task(&pool, task, group, "claimed", Some(run), &[], 1).await;
    insert_task(&pool, other_task, group, "ready", None, &[], 2).await;

    assert_eq!(
        read_projection(&pool, ReadRequest::ActiveTaskForRun { run })
            .await
            .unwrap()
            .active_task_for_run()
            .unwrap(),
        Some(task)
    );
    assert_eq!(
        read_projection(&pool, ReadRequest::ActiveTaskForRun { run: other_run })
            .await
            .unwrap()
            .active_task_for_run()
            .unwrap(),
        None
    );
    pool.close().await;
}

#[tokio::test]
async fn pending_questions_ignore_terminal_and_foreign_rows() {
    let pool = pool().await;
    let (chat, other_chat) = (Id::new(), Id::new());
    let (pending, answered, expired, closed, foreign) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    insert_question(&pool, pending, chat, false, false, false, 1).await;
    insert_question(&pool, answered, chat, true, false, false, 2).await;
    insert_question(&pool, expired, chat, false, true, false, 3).await;
    insert_question(&pool, closed, chat, false, false, true, 4).await;
    insert_question(&pool, foreign, other_chat, false, false, false, 5).await;
    let ids = read_projection(&pool, ReadRequest::PendingQuestionIds { chat })
        .await
        .unwrap()
        .pending_question_ids()
        .unwrap();
    assert_eq!(ids, [pending]);
    assert!(
        read_projection(&pool, ReadRequest::PendingQuestionIds { chat: Id::new() })
            .await
            .unwrap()
            .pending_question_ids()
            .unwrap()
            .is_empty()
    );

    pool.close().await;
}

#[tokio::test]
async fn runtime_reads_ignore_an_unrelated_history() {
    let pool = pool().await;
    let (chat, bot, acting) = (Id::new(), Id::new(), Id::new());
    let expected = Id::new();
    insert_run(&pool, expected, &RunSeed::child(chat, None, bot, acting, 1)).await;
    let queued_main = Id::new();
    insert_run(
        &pool,
        queued_main,
        &RunSeed {
            status: "queued",
            ..RunSeed::main(chat, None, bot, acting, 2)
        },
    )
    .await;
    let pending = Id::new();
    insert_question(&pool, pending, chat, false, false, false, 200000).await;
    // A few thousand rows in tables these reads do not target dwarf the one
    // or two matching rows, so a read that drops its predicate returns too
    // much. The intended index for each read is asserted separately in
    // `runtime_reads_use_their_partial_indexes`.
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO questions (\
                 question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, \
                 input_json, decision_json, expired, closed, seq\
             ) SELECT 'decided-' || x, 'noise-message', 'noise-run', ?, 'noise-bot', \
                      'noise-acting', 0, 'call', '{}', '{\"kind\":\"skipped\"}', 0, 0, x FROM n",
    )
    .bind(chat.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000)              INSERT INTO runs (                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,                  status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,                  usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json,                  plan_json, subagent, delivered             ) SELECT 'noise-' || x, 'noise-chat', 'noise-bot', 'noise-acting',                       'noise-command', 'noise-message', 'subagent', 0, 'succeeded', x + 10, 0,                       0, 0, 0, 0, 0, 0, 0, '[]', '[]', 'noise-subagent', 1 FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000)              INSERT INTO tasks (                 task_id, group_id, root_message_id, thread_id, owner_id, state,                  created, changed_seq, tags_json, needs_json             ) SELECT 'noise-' || x, 'noise-group', 'noise-message', 'noise-thread',                       'noise-owner', 'waiting', x, x, '[]', '[]' FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
    // Another Bot's long queue and this Bot's own terminal Runs in the same
    // Chat must not leak into lane, queue, task, or delivery reads.
    sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                 plan_json, subagent, delivered\
              ) SELECT 'same-bot-hist-' || x, ?, ?, ?, \
                       'noise-command', 'noise-message', 'user', 0, 'succeeded', x + 100, 0, \
                       0, 0, 0, 0, 0, 0, 0, '[]', '[]', NULL, 0 FROM n",
        )
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(acting.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let active_subagent = Id::new();
    let queued_subagent_run = Id::new();
    insert_run(
        &pool,
        queued_subagent_run,
        &RunSeed {
            status: "queued",
            ..RunSeed::child(chat, None, bot, acting, 4)
        },
    )
    .await;
    sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
        .bind(active_subagent.to_string())
        .bind(queued_subagent_run.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let bound_task = Id::new();
    insert_task(
        &pool,
        bound_task,
        chat,
        "claimed",
        Some(queued_main),
        &[],
        300000,
    )
    .await;
    insert_cursor(&pool, chat, Id::new(), 250000, None, None).await;

    let deliveries = read_projection(
        &pool,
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
        deliveries.iter().map(|run| run.id).collect::<Vec<_>>(),
        [expected]
    );
    assert_eq!(
        read_projection(&pool, ReadRequest::ActiveRunCount { bot })
            .await
            .unwrap()
            .active_run_count()
            .unwrap(),
        1,
        "the queued Run is the only active place under finished noise"
    );
    assert_eq!(
        read_projection(&pool, ReadRequest::PendingQuestionIds { chat })
            .await
            .unwrap()
            .pending_question_ids()
            .unwrap(),
        [pending],
        "a Chat's decided Questions do not outnumber its one pending"
    );
    let lane = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: Some(chat),
            thread: None,
            subagent: None,
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(lane.queued, Some(queued_main));
    assert!(lane.active_run.is_none());
    let sub_lane = read_projection(
        &pool,
        ReadRequest::LaneRuns(LaneRunQuery {
            bot,
            chat: None,
            thread: None,
            subagent: Some(active_subagent),
        }),
    )
    .await
    .unwrap()
    .lane_runs()
    .unwrap();
    assert_eq!(sub_lane.queued, Some(queued_subagent_run));
    assert!(sub_lane.active_run.is_none());
    let active_subs = read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot })
        .await
        .unwrap()
        .active_subagent_runs()
        .unwrap();
    assert_eq!(
        active_subs
            .iter()
            .map(|entry| (entry.run, entry.subagent))
            .collect::<Vec<_>>(),
        vec![(queued_subagent_run, active_subagent)]
    );
    assert_eq!(
        read_projection(&pool, ReadRequest::ActiveTaskForRun { run: queued_main })
            .await
            .unwrap()
            .active_task_for_run()
            .unwrap(),
        Some(bound_task)
    );
    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::QueuePlace(QueuePlaceQuery {
                bot,
                chat,
                thread: None,
                before: Seq::from_i64(3).unwrap(),
            }),
        )
        .await
        .unwrap()
        .queue_place()
        .unwrap(),
        2
    );
    let context = read_projection(
        &pool,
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
    assert_eq!(context.active_runs, [queued_main]);
    assert_eq!(context.deliveries_since_user, 0);
    pool.close().await;
}

#[tokio::test]
async fn runtime_reads_use_their_partial_indexes() {
    let pool = pool().await;
    let mut connection = pool.acquire().await.unwrap();
    async fn plan(connection: &mut sqlx::SqliteConnection, sql: &str) -> String {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join("\n")
    }
    let deliveries = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_pending_delivery \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL AND delivered = 0 \
               AND status IN ('succeeded', 'failed', 'cancelled') ORDER BY seq ASC",
    )
    .await;
    assert!(deliveries.contains("runs_pending_delivery"), "{deliveries}");
    let active = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running')",
    )
    .await;
    assert!(active.contains("runs_active_bot"), "{active}");
    let handoffs = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM messages \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND seq > 1 \
               AND handoff_json IS NOT NULL",
    )
    .await;
    assert!(handoffs.contains("messages_chat_thread_seq"), "{handoffs}");
    let completion = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT task_id FROM tasks \
             WHERE active_run_id = 'run'",
    )
    .await;
    assert!(completion.contains("tasks_active_run"), "{completion}");
    let questions = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT question_id FROM questions \
             INDEXED BY questions_pending \
             WHERE chat_id = 'chat' AND decision_json IS NULL AND expired = 0 AND closed = 0",
    )
    .await;
    assert!(questions.contains("questions_pending"), "{questions}");
    let lane = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
    )
    .await;
    assert!(lane.contains("runs_active_bot"), "{lane}");
    assert!(!lane.contains("TEMP B-TREE"), "{lane}");
    let thread_lane = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot_chat \
             WHERE bot_id = 'bot' AND chat_id = 'group' AND thread_id = 'thread' \
               AND subagent IS NULL \
               AND status IN ('queued', 'running') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
    )
    .await;
    assert!(
        thread_lane.contains("runs_active_bot_chat"),
        "{thread_lane}"
    );
    assert!(!thread_lane.contains("TEMP B-TREE"), "{thread_lane}");
    let chat_lane = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot_chat \
             WHERE bot_id = 'bot' AND chat_id = 'chat' AND thread_id IS NULL \
               AND subagent IS NULL \
               AND status IN ('queued', 'running') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
    )
    .await;
    assert!(chat_lane.contains("runs_active_bot_chat"), "{chat_lane}");
    assert!(!chat_lane.contains("TEMP B-TREE"), "{chat_lane}");
    let thread_place = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs \
             INDEXED BY runs_active_bot_chat \
             WHERE bot_id = 'bot' AND chat_id = 'group' AND thread_id = 'thread' \
               AND subagent IS NULL \
               AND status IN ('queued', 'running') AND seq < 5",
    )
    .await;
    assert!(
        thread_place.contains("runs_active_bot_chat"),
        "{thread_place}"
    );
    let subagent_lane = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent = 'subagent' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
    )
    .await;
    assert!(
        subagent_lane.contains("runs_active_subagent"),
        "{subagent_lane}"
    );
    assert!(!subagent_lane.contains("TEMP B-TREE"), "{subagent_lane}");
    let subagent_active = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id, subagent FROM runs \
             INDEXED BY runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') ORDER BY seq ASC",
    )
    .await;
    assert!(
        subagent_active.contains("runs_active_subagent"),
        "{subagent_active}"
    );
    let delivery_active = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') \
               AND chat_id = 'chat' AND acting_id = 'acting'",
    )
    .await;
    assert!(
        delivery_active.contains("runs_active_bot"),
        "{delivery_active}"
    );
    let cursor_max = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COALESCE(MAX(seq), 0) FROM messages \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND bot_id IS NULL",
    )
    .await;
    assert!(
        cursor_max.contains("messages_chat_thread_seq"),
        "{cursor_max}"
    );
    let delivery_budget = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs AS r \
             INDEXED BY runs_chat_seq \
             WHERE r.chat_id = 'chat' AND r.seq > 10 \
               AND r.bot_id = 'bot' AND r.acting_id = 'acting' \
               AND r.origin = 'subagent_delivery' \
               AND (SELECT m.thread_id FROM messages AS m \
                    WHERE m.message_id = r.message_id AND m.chat_id = r.chat_id) = 'thread'",
    )
    .await;
    assert!(
        delivery_budget.contains("runs_chat_seq"),
        "{delivery_budget}"
    );
    let automation_admitted = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM standing_firings \
             WHERE run_id IS NOT NULL AND fired_at > 10 AND fired_at <= 20",
    )
    .await;
    assert!(
        automation_admitted.contains("standing_firings_admitted"),
        "{automation_admitted}"
    );
    let automation_bounds = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT MIN(seq), MAX(seq) FROM events \
             WHERE at > 10 AND at <= 20",
    )
    .await;
    assert!(
        automation_bounds.contains("events_at"),
        "{automation_bounds}"
    );
    let automation_unfired = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs AS r \
             INDEXED BY runs_seq_desc \
             JOIN events AS e ON e.seq = r.seq \
             WHERE r.seq >= 1 AND r.seq <= 10 \
               AND r.quiet = 1 AND r.origin IN ('automation', 'standing_work') \
               AND r.standing_work_id IS NOT NULL AND r.standing_scheduled_at IS NOT NULL \
               AND e.at > 10 AND e.at <= 20 \
               AND NOT EXISTS (SELECT 1 FROM standing_firings AS f \
                               WHERE f.work_id = r.standing_work_id \
                                 AND f.scheduled_at = r.standing_scheduled_at)",
    )
    .await;
    assert!(
        automation_unfired.contains("runs_seq_desc"),
        "{automation_unfired}"
    );
    let place = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND seq < 5",
    )
    .await;
    assert!(place.contains("runs_active_bot"), "{place}");
    let active_task = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT task_id FROM tasks \
             INDEXED BY tasks_active_run \
             WHERE active_run_id = 'run' LIMIT 1",
    )
    .await;
    assert!(active_task.contains("tasks_active_run"), "{active_task}");
    let automation_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_standing_active \
             WHERE origin IN ('automation', 'standing_work') AND status IN ('queued', 'running', 'waiting') \
               AND standing_work_id = 'work' ORDER BY seq ASC",
        )
        .await;
    assert!(
        automation_active.contains("runs_standing_active"),
        "{automation_active}"
    );
    assert!(
        !automation_active.contains("TEMP B-TREE"),
        "{automation_active}"
    );
    let automation_quiet = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_standing_quiet \
             WHERE quiet = 1 AND standing_work_id = 'work' AND standing_scheduled_at = 100 \
             ORDER BY seq ASC LIMIT 1",
    )
    .await;
    assert!(
        automation_quiet.contains("runs_standing_quiet"),
        "{automation_quiet}"
    );
    assert!(
        !automation_quiet.contains("TEMP B-TREE"),
        "{automation_quiet}"
    );

    let bot_messages = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT DISTINCT chat_id FROM messages \
             WHERE bot_id IS NOT NULL AND bot_id = 'bot-1'",
    )
    .await;
    assert!(
        bot_messages.contains("messages_bot_chat"),
        "bot message group lookup must use messages_bot_chat: {bot_messages}"
    );
    let handoff_messages = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT chat_id, handoff_json FROM messages \
             WHERE handoff_json IS NOT NULL AND handoff_json LIKE '%bot-1%'",
    )
    .await;
    assert!(
        handoff_messages.contains("messages_handoff_chat"),
        "handoff lookup must use messages_handoff_chat: {handoff_messages}"
    );
    let file_scope_author = plan(
        &mut connection,
        "EXPLAIN QUERY PLAN SELECT DISTINCT chat_id FROM file_scopes \
             WHERE author = '{\"kind\":\"bot\",\"id\":\"bot-1\"}'",
    )
    .await;
    assert!(
        file_scope_author.contains("file_scopes_author_chat"),
        "file_scopes author group lookup must use file_scopes_author_chat: {file_scope_author}"
    );
}

#[tokio::test]
async fn steer_messages_point_read_chunks_large_batches_and_scopes_files() {
    let pool = pool().await;
    let (chat, other_chat) = (Id::new(), Id::new());
    let shared_file = Id::new();
    let author = serde_json::to_string(&neha::record::Author::User(Id::new())).unwrap();
    for (file_chat, name) in [(chat, "target.txt"), (other_chat, "foreign.txt")] {
        sqlx::query(
            "INSERT INTO file_scopes \
                 (chat_id, file_id, name, name_folded, media_type, size, sha256, author, at, seq) \
                 VALUES (?, ?, ?, ?, 'text/plain', 42, 'abc', ?, 0, 1)",
        )
        .bind(file_chat.to_string())
        .bind(shared_file.to_string())
        .bind(name)
        .bind(name)
        .bind(&author)
        .execute(&pool)
        .await
        .unwrap();
    }
    // Exceed SQLite's 999 bind parameter limit on both `messages` (1005
    // steer IDs) and `file_scopes` (1005 unique file IDs + `chat_id`).
    let mut steer_ids = Vec::with_capacity(1005);
    for index in 0..1005i64 {
        let id = Id::new();
        steer_ids.push(id);
        let file_id = if index == 0 {
            shared_file
        } else {
            let extra = Id::new();
            let name = format!("f-{index}.txt");
            sqlx::query(
                "INSERT INTO file_scopes \
                     (chat_id, file_id, name, name_folded, media_type, size, sha256, author, at, \
                      seq) \
                     VALUES (?, ?, ?, ?, 'text/plain', 42, 'abc', ?, 0, ?)",
            )
            .bind(chat.to_string())
            .bind(extra.to_string())
            .bind(&name)
            .bind(&name)
            .bind(&author)
            .bind(index + 1)
            .execute(&pool)
            .await
            .unwrap();
            extra
        };
        sqlx::query(
            "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, file_id, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, NULL, ?, ?, ?, ?, 0, ?, '[]', '[]', 0, 0)",
        )
        .bind(id.to_string())
        .bind(chat.to_string())
        .bind(&author)
        .bind(format!("steer-{index}"))
        .bind(format!("steer-{index}"))
        .bind(file_id.to_string())
        .bind(index + 1)
        .execute(&pool)
        .await
        .unwrap();
    }
    let foreign_msg = Id::new();
    sqlx::query(
        "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted) \
             VALUES (?, ?, NULL, ?, 'foreign', 'foreign', 0, 2000, '[]', '[]', 0, 0)",
    )
    .bind(foreign_msg.to_string())
    .bind(other_chat.to_string())
    .bind(&author)
    .execute(&pool)
    .await
    .unwrap();
    let mut requested = steer_ids.clone();
    requested.push(foreign_msg);

    let steers = read_projection(
        &pool,
        ReadRequest::SteerMessages {
            chat,
            message_ids: requested,
        },
    )
    .await
    .unwrap()
    .steer_messages()
    .unwrap();
    assert_eq!(steers.messages.len(), 1005);
    assert_eq!(steers.files.len(), 1005);
    assert!(!steers.messages.contains_key(&foreign_msg));
    let first = &steers.messages[&steer_ids[0]];
    assert!(
        steers.model_text(first).contains("name=\"target.txt\""),
        "file must resolve from chat-scoped file_scopes"
    );
    let last = &steers.messages[&steer_ids[1004]];
    assert!(
        steers.model_text(last).contains("name=\"f-1004.txt\""),
        "chunked file_scopes lookup must return files past the 997-file boundary"
    );
    pool.close().await;
}

#[tokio::test]
async fn automation_reads_cover_active_occurrences_handled_and_unfired_under_noise() {
    let pool = pool().await;
    let (chat, bot, acting) = (Id::new(), Id::new(), Id::new());
    let (work, other_work) = (Id::new(), Id::new());
    let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
    let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();
    let t3 = neha::time::Timestamp::from_microseconds(3_000_000).unwrap();
    let t4 = neha::time::Timestamp::from_microseconds(4_000_000).unwrap();

    // A few thousand completed Runs with no Automation dwarf the four
    // relevant Runs, so a Standing read that drops its predicate returns
    // extra rows. The partial indexes these reads need are asserted in
    // `runtime_reads_use_their_partial_indexes`.
    sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                 plan_json, delivered\
              ) SELECT 'noise-st-' || x, 'c', 'b', 'a', 'cmd', 'm', 'user', 0, 'succeeded', \
                       x + 100, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0 FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();

    let (active_work_run, active_other_run, quiet_fired_run, quiet_unfired_run) =
        (Id::new(), Id::new(), Id::new(), Id::new());
    for (run, sw, quiet, status, at, seq) in [
        (active_work_run, work, 0, "queued", t1.as_microseconds(), 1),
        (
            active_other_run,
            other_work,
            0,
            "running",
            t1.as_microseconds(),
            2,
        ),
        (
            quiet_fired_run,
            work,
            1,
            "succeeded",
            t2.as_microseconds(),
            3,
        ),
        (
            quiet_unfired_run,
            work,
            1,
            "succeeded",
            t3.as_microseconds(),
            4,
        ),
    ] {
        sqlx::query(
                "INSERT INTO runs (\
                     run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                     standing_work_id, quiet, standing_scheduled_at, status, seq, usage_seq, \
                     cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                     usage_output, usage_reasoning, usage_web_search_requests, steps_json, plan_json, delivered\
                 ) VALUES (?, ?, ?, ?, 'cmd', 'm', 'automation', ?, ?, ?, ?, ?, 0, \
                            0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string())
            .bind(sw.to_string())
            .bind(quiet)
            .bind(at)
            .bind(status)
            .bind(seq)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO standing_firings \
             (work_id, scheduled_at, fired_at, outcome_json, seq) \
             VALUES (?, ?, ?, ?, 10)",
    )
    .bind(work.to_string())
    .bind(t2.as_microseconds())
    .bind(t2.as_microseconds())
    .bind(
        serde_json::to_string(&neha::record::AutomationOutcome::Checked {
            run: quiet_fired_run,
        })
        .unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        read_projection(
            &pool,
            ReadRequest::AutomationActiveRuns { work: Some(work) }
        )
        .await
        .unwrap()
        .automation_active_runs()
        .unwrap(),
        [active_work_run]
    );
    assert_eq!(
        read_projection(&pool, ReadRequest::AutomationActiveRuns { work: None })
            .await
            .unwrap()
            .automation_active_runs()
            .unwrap(),
        [active_work_run, active_other_run]
    );
    let occ_t2 = read_projection(
        &pool,
        ReadRequest::AutomationOccurrence {
            work,
            scheduled_at: t2,
        },
    )
    .await
    .unwrap()
    .automation_occurrence()
    .unwrap();
    assert!(occ_t2.firing.is_some());
    assert_eq!(occ_t2.check_run, Some(quiet_fired_run));
    let occ_t4 = read_projection(
        &pool,
        ReadRequest::AutomationOccurrence {
            work,
            scheduled_at: t4,
        },
    )
    .await
    .unwrap()
    .automation_occurrence()
    .unwrap();
    assert!(occ_t4.firing.is_none());
    assert!(occ_t4.check_run.is_none());

    let handled = read_projection(
        &pool,
        ReadRequest::AutomationHandledOccurrences {
            work,
            from: t1,
            until: Some(t3),
        },
    )
    .await
    .unwrap()
    .automation_handled_occurrences()
    .unwrap();
    assert!(handled.contains(&t2));
    assert!(handled.contains(&t3));
    assert!(!handled.contains(&t1));

    assert_eq!(
        read_projection(&pool, ReadRequest::AutomationUnfiredChecks)
            .await
            .unwrap()
            .automation_unfired_checks()
            .unwrap(),
        [quiet_unfired_run]
    );
    pool.close().await;
}

#[tokio::test]
async fn history_snapshot_reads_compaction_first_and_chunks_steers() {
    let pool = pool().await;
    let (chat, bot, acting, thread) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (run, catalog_child, anchor_msg, catalog_anchor_msg, boundary_msg) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let author = serde_json::to_string(&neha::record::Author::User(acting)).unwrap();
    for seq in 1..=55i64 {
        let id = match seq {
            10 => anchor_msg,
            12 => catalog_anchor_msg,
            50 => boundary_msg,
            _ => Id::new(),
        };
        sqlx::query(
            "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, '[]', '[]', 0, 0)",
        )
        .bind(id.to_string())
        .bind(chat.to_string())
        .bind(thread.to_string())
        .bind(&author)
        .bind(format!("msg-{seq}"))
        .bind(format!("msg-{seq}"))
        .bind(seq * 1_000_000)
        .bind(seq)
        .execute(&pool)
        .await
        .unwrap();
    }
    // 1005 steer messages after cutoff (seq 60..=1064) to exercise chunking.
    let mut steers = Vec::with_capacity(1005);
    for offset in 0..1005i64 {
        let id = Id::new();
        steers.push(id);
        sqlx::query(
            "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, ?, 'steer', 'steer', 0, ?, '[]', '[]', 0, 0)",
        )
        .bind(id.to_string())
        .bind(chat.to_string())
        .bind(thread.to_string())
        .bind(&author)
        .bind(60 + offset)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO compactions \
             (chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq) \
             VALUES (?, ?, ?, ?, 50, 'prior summary', 50)",
    )
    .bind(chat.to_string())
    .bind(thread.to_string())
    .bind(thread.to_string())
    .bind(bot.to_string())
    .execute(&pool)
    .await
    .unwrap();
    insert_run(
        &pool,
        run,
        &RunSeed {
            status: "running",
            ..RunSeed::main(chat, Some(thread), bot, acting, 55)
        },
    )
    .await;
    sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
        .bind(anchor_msg.to_string())
        .bind(run.to_string())
        .execute(&pool)
        .await
        .unwrap();
    insert_run(
        &pool,
        catalog_child,
        &RunSeed::child(chat, Some(thread), bot, acting, 12),
    )
    .await;
    sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
        .bind(catalog_anchor_msg.to_string())
        .bind(catalog_child.to_string())
        .execute(&pool)
        .await
        .unwrap();

    let snapshot = read_projection(
        &pool,
        ReadRequest::HistorySnapshot(crate::store::read::HistoryRequest {
            run,
            chat,
            thread: Some(thread),
            group: true,
            bot,
            acting,
            after: Seq::ZERO,
            cutoff: Seq::from_i64(55).unwrap(),
            run_seq: Seq::from_i64(55).unwrap(),
            subagent: None,
            message_ids: steers.clone(),
            run_ids: Vec::new(),
            include_subagent_catalog: true,
        }),
    )
    .await
    .unwrap()
    .history_snapshot()
    .unwrap();

    assert_eq!(
        snapshot.messages.len(),
        1 + 5 + 2 + 1005,
        "boundary(50) + post-compaction(51..=55) + 2 anchors(10,12) + 1005 steers"
    );
    assert!(snapshot.message(boundary_msg).is_some());
    assert!(snapshot.message(anchor_msg).is_some());
    assert!(snapshot.message(catalog_anchor_msg).is_some());
    assert_eq!(snapshot.consumed_messages.len(), 1005);
    assert!(!snapshot.consumed_messages.contains(&anchor_msg));
    let thread = snapshot
        .message(anchor_msg)
        .and_then(|message| message.thread_id);
    let summary = snapshot.compactions.iter().find(|view| {
        view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
    });
    let after = summary.map_or(Seq::ZERO, |view| view.up_to_seq);
    let cursors: Vec<Seq> = snapshot
        .messages
        .iter()
        .filter(|message| {
            message.chat == snapshot.chat && message.seq > after && message.seq <= snapshot.cutoff
        })
        .filter(|message| !snapshot.group || message.thread_id == thread)
        .filter(|message| neha_record::state::speaks_to_the_model(message))
        .map(|message| message.seq)
        .collect();
    assert_eq!(
        cursors.iter().map(|seq| seq.as_i64()).collect::<Vec<_>>(),
        vec![51, 52, 53, 54, 55]
    );
    pool.close().await;
}
