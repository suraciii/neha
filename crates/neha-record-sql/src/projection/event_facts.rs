//! One-time reconciliation of retained event facts at the schema 77 boundary.
//!
//! Schema 77 materializes the facts that previously lived only in the event
//! stream: a Task's origin Message and external taint, a Run's Schedule
//! lineage, enqueue time, and locale, plus the `finished_at` and Automation
//! prompt-author columns that already existed but could still be NULL on old
//! rows. A pre-77 Space, and any N-1 writer during a rolling upgrade, leaves
//! these columns empty; this replay fills them from the retained events and
//! leaves a value derived by a newer writer untouched.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{AutomationTrigger, Event, EventData, EventKind, RunOrigin, RunQueued};

use crate::db::{DbExec, batch_chunks};
use crate::store::read::TERMINAL_RUN_STATUSES;
use crate::store::{SqlError, rows::event_from_row};

/// Maximum rows one batched fact `UPDATE` touches per statement. Each row
/// contributes three bound parameters (the key twice and the value once), so
/// this stays inside SQLite's 999-parameter limit.
const FACT_UPDATE_CHUNK_ROWS: usize = 250;

const EVENT_BATCH_ROWS: i64 = 500;

/// Seeds schema 77 event-fact columns from the retained event stream.
///
/// SQLite calls this inside its upgrade transaction; PostgreSQL calls it at
/// contract, after the old writers have drained, never on a warm open.
pub async fn backfill_event_facts(exec: &mut DbExec<'_>) -> Result<(), SqlError> {
    let replay = replay_facts(exec).await?;

    let mut clean_tasks = Vec::new();
    let mut tainted_tasks = Vec::new();
    for (task, facts) in &replay.tasks {
        if facts.external_taint == 0 {
            clean_tasks.push(*task);
        } else {
            tainted_tasks.push(*task);
        }
    }
    set_task_external_taint(exec, false, &clean_tasks).await?;
    set_task_external_taint(exec, true, &tainted_tasks).await?;

    let task_origins: Vec<_> = replay
        .tasks
        .iter()
        .filter_map(|(task, facts)| {
            facts
                .origin_message
                .map(|message| (*task, FactValue::Text(message.to_string())))
        })
        .collect();
    apply_case_updates(exec, "tasks", "task_id", "origin_message_id", &task_origins).await?;

    let queued_at: Vec<_> = replay
        .queued
        .iter()
        .map(|(run, facts)| (*run, FactValue::Integer(facts.queued_at)))
        .collect();
    apply_case_updates(exec, "runs", "run_id", "queued_at", &queued_at).await?;

    let locales: Vec<_> = replay
        .queued
        .iter()
        .filter_map(|(run, facts)| {
            facts
                .locale
                .as_ref()
                .map(|locale| (*run, FactValue::Text(locale.clone())))
        })
        .collect();
    apply_case_updates(exec, "runs", "run_id", "locale", &locales).await?;

    let run_automations: Vec<_> = replay
        .queued
        .iter()
        .filter_map(|(run, facts)| {
            facts
                .origin_automation
                .map(|automation| (*run, FactValue::Text(automation.to_string())))
        })
        .collect();
    apply_case_updates(
        exec,
        "runs",
        "run_id",
        "origin_automation_id",
        &run_automations,
    )
    .await?;

    let prompt_authors: Vec<_> = replay
        .prompt_authors
        .iter()
        .map(|(work, author)| (*work, FactValue::Text(author.to_string())))
        .collect();
    apply_case_updates(
        exec,
        "standing_works",
        "work_id",
        "prompt_author_id",
        &prompt_authors,
    )
    .await?;

    backfill_run_finished_at(exec).await
}

/// The facts replayed from the retained event stream that the schema 77
/// columns need.
#[derive(Default)]
struct Replay {
    /// The first `TaskCreated` event recorded for each Task.
    tasks: BTreeMap<Id, TaskFacts>,
    /// Run lineage available for parent lookup. Existing `runs` rows seed it
    /// so a Subagent delivery keeps its lineage when the parent's own
    /// `RunQueued` event was already pruned; a replayed `RunQueued` replaces
    /// the row's queue-time facts.
    parents: BTreeMap<Id, ParentRun>,
    /// The queue-time facts of each Run whose `RunQueued` event is retained.
    queued: BTreeMap<Id, QueuedRun>,
    /// The acting User of each Automation's latest prompt-bearing event.
    prompt_authors: BTreeMap<Id, Id>,
    /// Schedule Automations as of the current replay position. Existing
    /// `standing_works` rows seed the current canonical state, so a long-lived
    /// Schedule whose `AutomationAdded` event was pruned still matches; retained
    /// `AutomationAdded`/`Updated`/`Removed` events overlay as they replay.
    automations: BTreeMap<Id, AutomationFacts>,
}

#[derive(Clone, Copy)]
struct TaskFacts {
    external_taint: i64,
    origin_message: Option<Id>,
}

struct QueuedRun {
    queued_at: i64,
    locale: Option<String>,
    origin_automation: Option<Id>,
}

#[derive(Clone, Copy)]
struct ParentRun {
    origin: RunOrigin,
    quiet: bool,
    automation: Option<Id>,
    origin_automation: Option<Id>,
}

#[derive(Clone, Copy)]
struct AutomationFacts {
    bot: Id,
    conversation: Id,
    is_schedule: bool,
}

async fn replay_facts(exec: &mut DbExec<'_>) -> Result<Replay, SqlError> {
    let mut replay = Replay {
        parents: load_run_parents(exec).await?,
        automations: load_standing_work_automations(exec).await?,
        ..Replay::default()
    };
    let kinds: Vec<_> = [
        EventKind::TaskCreated,
        EventKind::RunQueued,
        EventKind::AutomationAdded,
        EventKind::AutomationUpdated,
        EventKind::AutomationRemoved,
    ]
    .into_iter()
    .flat_map(EventKind::wire_names)
    .copied()
    .collect();
    let mut cursor = 0_i64;
    loop {
        let mut q = exec.sql();
        q.push(
            "SELECT seq, kind, class, version, at, author, acting, command, data FROM events WHERE ",
        )
        .where_space()
        .push("kind ")
        .in_strings(&kinds)
        .push(" AND seq > ")
        .bind(cursor)
        .push(" ORDER BY seq LIMIT ")
        .bind(EVENT_BATCH_ROWS);
        let batch = exec.fetch_all(q).await?;
        if batch.is_empty() {
            break;
        }
        for row in batch {
            cursor = row.get_i64("seq")?;
            let Some(event) = event_from_row(&row)? else {
                continue;
            };
            replay.apply(&event)?;
        }
    }
    Ok(replay)
}

async fn load_standing_work_automations(
    exec: &mut DbExec<'_>,
) -> Result<BTreeMap<Id, AutomationFacts>, SqlError> {
    let mut q = exec.sql();
    q.push("SELECT work_id, bot_id, conversation_id, trigger_json FROM standing_works")
        .where_space_only();
    let mut automations = BTreeMap::new();
    for row in exec.fetch_all(q).await? {
        let work = row
            .get_str("work_id")?
            .parse::<Id>()
            .map_err(|_| SqlError::Corrupt("an Automation id is not an id".to_owned()))?;
        let bot = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| SqlError::Corrupt("an Automation Bot is not an id".to_owned()))?;
        let conversation = row
            .get_str("conversation_id")?
            .parse::<Id>()
            .map_err(|_| SqlError::Corrupt("an Automation Conversation is not an id".to_owned()))?;
        let trigger: AutomationTrigger = serde_json::from_str(&row.get_str("trigger_json")?)
            .map_err(|error| {
                SqlError::Corrupt(format!("an Automation trigger is invalid: {error}"))
            })?;
        automations.insert(
            work,
            AutomationFacts {
                bot,
                conversation,
                is_schedule: matches!(trigger, AutomationTrigger::Schedule(_)),
            },
        );
    }
    Ok(automations)
}

async fn load_run_parents(exec: &mut DbExec<'_>) -> Result<BTreeMap<Id, ParentRun>, SqlError> {
    let mut ids_q = exec.sql();
    ids_q
        .push("SELECT DISTINCT subagent_parent FROM runs WHERE ")
        .where_space()
        .push("subagent_parent IS NOT NULL");
    let mut parent_ids = Vec::new();
    for row in exec.fetch_all(ids_q).await? {
        parent_ids.push(row.get_str("subagent_parent")?);
    }
    let mut parents = BTreeMap::new();
    for chunk in batch_chunks(exec.dialect(), &parent_ids) {
        let mut q = exec.sql();
        q.push(
            "SELECT run_id, origin, quiet, standing_work_id, origin_automation_id FROM runs WHERE ",
        )
        .where_space()
        .push("run_id ")
        .in_strings(chunk);
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run_id")?
                .parse::<Id>()
                .map_err(|_| SqlError::Corrupt("a Run id is not an id".to_owned()))?;
            let origin_text = row.get_str("origin")?;
            let origin: RunOrigin = serde_json::from_value(serde_json::Value::String(origin_text))
                .map_err(|error| SqlError::Corrupt(format!("a Run origin is invalid: {error}")))?;
            let automation = parse_optional_id(row.get_opt_str("standing_work_id")?)?;
            let origin_automation = parse_optional_id(row.get_opt_str("origin_automation_id")?)?;
            parents.insert(
                run,
                ParentRun {
                    origin,
                    quiet: row.get_int_flag("quiet")?,
                    automation,
                    origin_automation,
                },
            );
        }
    }
    Ok(parents)
}

fn parse_optional_id(text: Option<String>) -> Result<Option<Id>, SqlError> {
    text.map(|text| {
        text.parse::<Id>()
            .map_err(|_| SqlError::Corrupt("a Run fact is not an id".to_owned()))
    })
    .transpose()
}

impl Replay {
    fn apply(&mut self, event: &Event) -> Result<(), SqlError> {
        let decoded = event
            .kind
            .decode(&event.data)
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        match decoded {
            EventData::TaskCreated(data) => {
                self.tasks.entry(data.task).or_insert(TaskFacts {
                    external_taint: i64::from(matches!(data.external_taint, Some(true))),
                    origin_message: data.origin_message,
                });
            }
            EventData::AutomationAdded(data) => {
                let is_schedule = matches!(data.trigger, AutomationTrigger::Schedule(_));
                self.automations.insert(
                    data.work,
                    AutomationFacts {
                        bot: data.bot,
                        conversation: data.conversation,
                        is_schedule,
                    },
                );
                if let Some(acting) = event.acting {
                    self.prompt_authors.insert(data.work, acting);
                }
            }
            EventData::AutomationUpdated(data) => {
                if let Some(trigger) = &data.trigger
                    && let Some(automation) = self.automations.get_mut(&data.work)
                {
                    automation.is_schedule = matches!(trigger, AutomationTrigger::Schedule(_));
                }
                if data.prompt.is_some()
                    && let Some(acting) = event.acting
                {
                    self.prompt_authors.insert(data.work, acting);
                }
            }
            EventData::AutomationRemoved(data) => {
                self.automations.remove(&data.work);
            }
            EventData::RunQueued(data) => {
                if self.queued.contains_key(&data.run) {
                    return Ok(());
                }
                let origin_automation = self.origin_automation(&data);
                let recorded = self
                    .parents
                    .get(&data.run)
                    .and_then(|parent| parent.origin_automation);
                self.parents.insert(
                    data.run,
                    ParentRun {
                        origin: data.origin,
                        quiet: data.quiet,
                        automation: data.automation,
                        origin_automation: recorded.or(origin_automation),
                    },
                );
                self.queued.insert(
                    data.run,
                    QueuedRun {
                        queued_at: event.at.as_microseconds(),
                        locale: data.locale,
                        origin_automation,
                    },
                );
            }
            _ => unreachable!("only event-fact events are scanned"),
        }
        Ok(())
    }

    /// Mirrors the queue-time lineage rule of `state::runs::apply_queued`: only
    /// a Schedule Automation matching the child's Bot and Conversation grants
    /// scheduled lineage, inherited through a parent Run's captured value.
    fn origin_automation(&self, data: &RunQueued) -> Option<Id> {
        let matching = |work: Option<Id>| {
            work.filter(|id| {
                self.automations.get(id).is_some_and(|automation| {
                    automation.is_schedule
                        && automation.bot == data.bot
                        && automation.conversation == data.chat
                })
            })
        };
        match data.origin {
            RunOrigin::Automation => {
                if data.quiet {
                    None
                } else {
                    matching(data.automation)
                }
            }
            RunOrigin::Subagent | RunOrigin::SubagentDelivery => matching(data.origin_automation)
                .or_else(|| {
                    let parent = data
                        .subagent_parent
                        .and_then(|parent| self.parents.get(&parent))?;
                    matching(parent.origin_automation).or_else(|| {
                        (parent.origin == RunOrigin::Automation && !parent.quiet)
                            .then(|| matching(parent.automation))
                            .flatten()
                    })
                }),
            RunOrigin::ProcessEvent => matching(data.origin_automation),
            _ => None,
        }
    }
}

/// Writes `external_taint` for the Tasks with a retained `TaskCreated` event.
/// Only rows whose column is still NULL are touched.
async fn set_task_external_taint(
    exec: &mut DbExec<'_>,
    tainted: bool,
    tasks: &[Id],
) -> Result<(), SqlError> {
    for chunk in tasks.chunks(FACT_UPDATE_CHUNK_ROWS) {
        let mut q = exec.sql();
        q.push(if tainted {
            "UPDATE tasks SET external_taint = 1 WHERE "
        } else {
            "UPDATE tasks SET external_taint = 0 WHERE "
        })
        .where_space()
        .push("external_taint IS NULL AND task_id IN (");
        for (index, task) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.bind(*task);
        }
        q.push(")");
        exec.execute(q).await?;
    }
    Ok(())
}

enum FactValue {
    Text(String),
    Integer(i64),
}

/// Sets one nullable fact column from a `(key, value)` batch, keeping every
/// already non-NULL value. The `CASE` keeps each chunk to one round trip on
/// both SQLite and PostgreSQL.
async fn apply_case_updates(
    exec: &mut DbExec<'_>,
    table: &'static str,
    key_column: &'static str,
    value_column: &'static str,
    updates: &[(Id, FactValue)],
) -> Result<(), SqlError> {
    for chunk in updates.chunks(FACT_UPDATE_CHUNK_ROWS) {
        let mut q = exec.sql();
        q.push("UPDATE ")
            .push(table)
            .push(" SET ")
            .push(value_column)
            .push(" = CASE ")
            .push(key_column);
        for (key, value) in chunk {
            q.push(" WHEN ").bind(*key).push(" THEN ");
            match value {
                FactValue::Text(text) => {
                    q.bind(text.as_str());
                }
                FactValue::Integer(value) => {
                    q.bind(*value);
                }
            }
        }
        q.push(" ELSE ")
            .push(value_column)
            .push(" END WHERE ")
            .where_space()
            .push(value_column)
            .push(" IS NULL AND ")
            .push(key_column)
            .push(" IN (");
        for (index, (key, _)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.bind(*key);
        }
        q.push(")");
        exec.execute(q).await?;
    }
    Ok(())
}

/// Backfills the completion instant of terminal Runs whose `finished_at` is
/// NULL from the `RunFinished` event at their `usage_seq`, mirroring the old
/// read-time `COALESCE` without touching an already recorded instant or a
/// pruned event.
async fn backfill_run_finished_at(exec: &mut DbExec<'_>) -> Result<(), SqlError> {
    let mut q = exec.sql();
    q.push("UPDATE runs SET finished_at = (SELECT events.at FROM events WHERE ")
        .join_space("events", "runs")
        .push("events.seq = runs.usage_seq AND events.kind = ")
        .bind(EventKind::RunFinished.as_str())
        .push(") WHERE ")
        .where_space_of("runs")
        .push("finished_at IS NULL AND status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(")");
    exec.execute(q).await?;
    Ok(())
}
