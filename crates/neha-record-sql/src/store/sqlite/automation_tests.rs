use neha::id::Id;

use super::{ReadRequest, read_projection};
use crate::schema;
use crate::store::read::AutomationBaselineRequest;
use crate::store::read::automation_baseline_fixture::{self, Fixture, Seed};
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

async fn insert_seed(pool: &sqlx::SqlitePool, work: Id, seed: &Seed) {
    if seed.legacy {
        sqlx::query(
            "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'automation', ?, ?, ?, ?, ?, 0, 0, \
                  0, 0, 0, 0, 0, 0, '[]', '[]')",
        )
        .bind(seed.run.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(seed.quiet)
        .bind(work.to_string())
        .bind(seed.scheduled_at)
        .bind(seed.status)
        .bind(seed.seq)
        .execute(pool)
        .await
        .unwrap();
    } else {
        sqlx::query(
            "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, standing_command, standing_interval, \
                 standing_generation, standing_manual, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'automation', ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, \
                  0, 0, 0, 0, 0, 0, '[]', '[]')",
        )
        .bind(seed.run.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(seed.quiet)
        .bind(work.to_string())
        .bind(seed.scheduled_at)
        .bind(seed.command)
        .bind(seed.interval)
        .bind(seed.generation)
        .bind(seed.manual)
        .bind(seed.status)
        .bind(seed.seq)
        .execute(pool)
        .await
        .unwrap();
    }
    for (index, shell_json) in seed.action_shells.iter().enumerate() {
        sqlx::query(
            "INSERT INTO run_actions (\
                 action_id, run_id, step, seq, tool, arguments_json, finished, status, \
                 output, shell_json, truncated, omitted_bytes\
                 ) VALUES (?, ?, ?, ?, 'shell', '{}', 1, 'succeeded', '', ?, 0, 0)",
        )
        .bind(Id::new().to_string())
        .bind(seed.run.to_string())
        .bind(i64::try_from(index + 1).unwrap())
        .bind(seed.seq + i64::try_from(index).unwrap())
        .bind(shell_json.as_deref())
        .execute(pool)
        .await
        .unwrap();
    }
    if let Some(outcome) = &seed.outcome_json {
        sqlx::query(
            "INSERT INTO standing_firings \
                 (work_id, scheduled_at, fired_at, outcome_json, run_id) \
                 VALUES (?, ?, 0, ?, ?)",
        )
        .bind(work.to_string())
        .bind(seed.firing_scheduled_at)
        .bind(outcome)
        .bind(seed.firing_run_id.map(|id| id.to_string()))
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn insert_fixture(pool: &sqlx::SqlitePool, fixture: &Fixture) {
    for seed in &fixture.seeds {
        insert_seed(pool, fixture.work, seed).await;
    }
}

async fn baseline(pool: &sqlx::SqlitePool, request: AutomationBaselineRequest) -> Option<String> {
    let response = read_projection(pool, ReadRequest::AutomationBaseline(request))
        .await
        .unwrap();
    response
        .automation_baseline()
        .unwrap()
        .map(|shell| shell.stdout)
}

#[tokio::test]
async fn automation_baseline_filters_identity_and_orders_by_schedule_then_seq() {
    let pool = pool().await;
    let mut fixture = automation_baseline_fixture::contract_fixture();
    let mut current = fixture.seeds[0].clone();
    current.run = fixture.current_run;
    current.scheduled_at = 999;
    current.firing_scheduled_at = 3_000;
    current.legacy = true;
    current.outcome_json = Some(
        serde_json::to_string(&neha::record::AutomationOutcome::Checked {
            run: fixture.current_run,
        })
        .unwrap(),
    );
    fixture.seeds.push(current);
    insert_fixture(&pool, &fixture).await;

    assert_eq!(
        baseline(&pool, fixture.request(100, false))
            .await
            .as_deref(),
        Some("same-time")
    );
    assert_eq!(
        baseline(&pool, fixture.request(50, false)).await.as_deref(),
        Some("last")
    );
    assert_eq!(
        baseline(&pool, fixture.request(100, false))
            .await
            .as_deref(),
        Some("same-time"),
        "the same Work keeps its scheduled and manual baselines separate"
    );
    let manual = automation_baseline_fixture::manual_fixture();
    insert_fixture(&pool, &manual).await;
    assert_eq!(baseline(&pool, manual.request(100, false)).await, None);
    assert_eq!(
        baseline(&pool, manual.request(100, true)).await.as_deref(),
        Some("manual")
    );
    let mut empty = automation_baseline_fixture::contract_fixture();
    empty.work = Id::new();
    assert_eq!(baseline(&pool, empty.request(100, false)).await, None);
    pool.close().await;
}

#[tokio::test]
async fn automation_baseline_legacy_missing_and_malformed_rows_return_none() {
    let pool = pool().await;
    for fixture in [
        automation_baseline_fixture::legacy_fixture(),
        automation_baseline_fixture::mixed_legacy_fixture(),
        automation_baseline_fixture::malformed_fixture(false),
        automation_baseline_fixture::malformed_fixture(true),
    ] {
        insert_fixture(&pool, &fixture).await;
        assert_eq!(baseline(&pool, fixture.request(100, false)).await, None);
    }
    let mut missing_firing = automation_baseline_fixture::contract_fixture();
    missing_firing
        .seeds
        .retain(|seed| seed.outcome_json.is_none());
    insert_fixture(&pool, &missing_firing).await;
    assert_eq!(
        baseline(&pool, missing_firing.request(100, false)).await,
        None
    );
    pool.close().await;
}
