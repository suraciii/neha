//! `cargo bench -p neha-record-sql --bench live_commit` measures SQLite live
//! commits, not startup replay. Each sample uses a fresh database and one Run.
//! Setup, request construction and verification are outside the timed region.

use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_record_sql::store::{AppendRequest, Store, StoreError};
use serde_json::json;

const STEPS: usize = 100;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("SQLite: {STEPS} steps, 4 KiB arguments, 8 KiB output; one commit per event");
    for _ in 0..5 {
        let home = tempfile::tempdir()?;
        let record = Store::open(&home.path().join("space.db")).await?;
        measure(&record).await?;
        record.backend().close().await?;
    }
    Ok(())
}

async fn measure(record: &Store) -> Result<(), StoreError> {
    let store = record.open_projected().await?;
    let user = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let command = Id::new();
    let run = Id::new();
    let by_user = |kind, data| EventDraft::new(kind, Author::User(user), data);
    let by_bot = |kind, data| EventDraft::new(kind, Author::Bot(bot), data).acting(user);
    let origin =
        json!({"run": run, "chat": chat, "bot": bot, "message": message, "command": command});
    let setup = vec![
        by_user(
            EventKind::UserJoined,
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        by_user(
            EventKind::ComputerCreated,
            json!({
                "computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/bench",
            }),
        ),
        by_user(
            EventKind::BotCreated,
            json!({
                "bot": bot, "owner": user, "name": "Bench", "computer": computer, "chat": chat,
            }),
        ),
        by_user(
            EventKind::ChatCreated,
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        by_user(
            EventKind::MessageAdded,
            json!({
                "message": message, "chat": chat, "text": "Run the tests", "run": run,
            }),
        ),
        by_bot(EventKind::RunQueued, origin.clone()),
        by_bot(EventKind::RunStarted, origin),
    ];
    store
        .append(AppendRequest::new(command, "setup", setup))
        .await?;

    let mut requests = Vec::with_capacity(3 * STEPS);
    for step in 1..=STEPS {
        let action = Id::new();
        for draft in [
            by_bot(
                EventKind::ActionStarted,
                json!({
                    "run": run, "step": step, "action": action, "tool": "shell",
                    "arguments": {"command": "x".repeat(4096)},
                }),
            ),
            by_bot(
                EventKind::ActionFinished,
                json!({
                    "run": run, "step": step, "action": action, "tool": "shell",
                    "status": "succeeded", "output": "y".repeat(8192),
                }),
            ),
            by_bot(
                EventKind::RunStep,
                json!({"run": run, "step": step, "tool_calls": 1}),
            ),
        ] {
            requests.push(AppendRequest::new(
                Id::new(),
                draft.kind.as_str(),
                vec![draft],
            ));
        }
    }

    let mut times = Vec::with_capacity(requests.len());
    for request in requests {
        let start = Instant::now();
        let result = store.append(request).await?;
        times.push(start.elapsed());
        assert!(!result.existing);
    }
    let state = store.shared_state();
    let state = state.read().unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.actions.len(), STEPS);
    assert_eq!(view.steps.len(), STEPS);
    times.sort_unstable();
    let percentile = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
    println!(
        "{} commits: total={:.3?} p50={:.3?} p99={:.3?}",
        times.len(),
        times.iter().sum::<Duration>(),
        percentile(50),
        percentile(99),
    );
    Ok(())
}
