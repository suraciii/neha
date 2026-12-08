//! Transitional serialized Space snapshots.
//!
//! The public wire serde model intentionally omits runtime-only fields. A
//! snapshot stores that model plus a small runtime sidecar, so restoring a
//! snapshot does not silently lose an in-flight Run's recovery state.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::state::{AccessView, RunView, State};

/// The in-process State layout version. A change invalidates old snapshots.
///
/// Version 3 adds the event time to `MemoryView`. Version 4 adds the app
/// context a Message carries, so an older process discards a snapshot instead
/// of restoring one that silently lost it.
pub const STATE_FORMAT_VERSION: i32 = 4;

#[derive(Serialize, Deserialize)]
struct SnapshotDocument {
    version: i32,
    state: State,
    runtime: SnapshotRuntime,
}

#[derive(Default, Serialize, Deserialize)]
struct SnapshotRuntime {
    steps: HashMap<(Id, u32), Vec<neha::record::SkippedCall>>,
    actions: HashMap<Id, SnapshotAction>,
    runs: HashMap<Id, SnapshotRun>,
    approvals: HashMap<Id, bool>,
    standing_work: HashMap<Id, SnapshotStandingWork>,
    resume_notes: HashMap<Id, String>,
    recovered_runs: HashSet<Id>,
    final_recovered_runs: HashSet<Id>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotStandingWork {
    trigger_generation: u64,
    last_failed_run: Option<Id>,
    fingerprint: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotAction {
    finished: bool,
    shell: Option<Box<neha_computer::ShellOutput>>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotRun {
    settles_command: bool,
    allow_silent: bool,
    standing_work: Option<Id>,
    standing_command: Option<String>,
    standing_interval: Option<u64>,
    standing_generation: Option<u64>,
    standing_scheduled_at: Option<Timestamp>,
    standing_manual: bool,
    standing_instruction: Option<String>,
    session_time_zone: Option<String>,
    budget_deadline: Option<Timestamp>,
    /// The parent Run of a Subagent Run. Older snapshots have none.
    #[serde(default)]
    subagent_parent: Option<Id>,
    /// The Run's anchor Thread, captured when it was queued. Older snapshots
    /// have none.
    #[serde(default)]
    thread_id: Option<Id>,
    started: Option<Seq>,
    started_at: Option<Timestamp>,
    /// The event time of the end. Older snapshots have none.
    #[serde(default)]
    finished_at: Option<Timestamp>,
    cwd_writable: bool,
    computer: Option<Id>,
    access: Option<AccessView>,
}

/// Encodes a complete projection snapshot.
pub fn encode(state: &State) -> Result<Vec<u8>, String> {
    let mut runtime = SnapshotRuntime::default();
    for run in state.runs.values() {
        runtime.runs.insert(
            run.id,
            SnapshotRun {
                settles_command: run.settles_command,
                allow_silent: run.allow_silent,
                standing_work: run.standing_work,
                standing_command: run.standing_command.clone(),
                standing_interval: run.standing_interval,
                standing_generation: run.standing_generation,
                standing_scheduled_at: run.standing_scheduled_at,
                standing_manual: run.standing_manual,
                standing_instruction: run.standing_instruction.clone(),
                session_time_zone: run.session_time_zone.clone(),
                budget_deadline: run.budget_deadline,
                subagent_parent: run.subagent_parent,
                thread_id: run.thread_id,
                started: run.started,
                started_at: run.started_at,
                finished_at: run.finished_at,
                cwd_writable: run.cwd_writable,
                computer: run.computer,
                access: run.access.clone(),
            },
        );
        for step in &run.steps {
            runtime
                .steps
                .insert((run.id, step.index), step.skipped.clone());
        }
        for action in &run.actions {
            runtime.actions.insert(
                action.id,
                SnapshotAction {
                    finished: action.finished,
                    shell: action.shell.clone(),
                },
            );
        }
    }
    for approval in &state.approvals {
        runtime
            .approvals
            .insert(approval.approval, approval.handoff);
    }
    for work in state.standing_work.values() {
        runtime.standing_work.insert(
            work.work,
            SnapshotStandingWork {
                trigger_generation: work.trigger_generation,
                last_failed_run: work.last_failed_run,
                fingerprint: work.fingerprint.clone(),
            },
        );
    }
    runtime.resume_notes = state.resume_notes.clone();
    runtime.recovered_runs = state.recovered_runs.clone();
    runtime.final_recovered_runs = state.final_recovered_runs.clone();
    serde_cbor_2::to_vec(&SnapshotDocument {
        version: STATE_FORMAT_VERSION,
        state: state.clone(),
        runtime,
    })
    .map_err(|error| format!("the Space snapshot could not be encoded: {error}"))
}

/// Decodes a snapshot and rejects an incompatible in-process layout.
///
/// The derived Page ACL index is not part of the serialized model, so it is
/// rebuilt before the State is returned: a caller replays the record's tail on
/// this State, and a Bot or User cascade reads the index to remove the Pages
/// it owns. Rebuilding only after that tail would resurrect what the cascade
/// deleted.
pub fn decode(bytes: &[u8]) -> Result<State, String> {
    let mut document: SnapshotDocument = serde_cbor_2::from_slice(bytes)
        .map_err(|error| format!("the Space snapshot could not be decoded: {error}"))?;
    if document.version != STATE_FORMAT_VERSION {
        return Err(format!(
            "the Space snapshot format {} is not supported",
            document.version
        ));
    }
    for (run_id, runtime) in document.runtime.runs {
        let Some(run) = document.state.runs.get_mut(&run_id) else {
            continue;
        };
        apply_run(run, runtime);
    }
    for (action_id, runtime) in document.runtime.actions {
        for run in document.state.runs.values_mut() {
            if let Some(action) = run.actions.iter_mut().find(|action| action.id == action_id) {
                action.finished = runtime.finished;
                action.shell = runtime.shell;
                break;
            }
        }
    }
    for ((run_id, step), skipped) in document.runtime.steps {
        if let Some(step) = document.state.runs.get_mut(&run_id).and_then(|run| {
            run.steps
                .iter_mut()
                .find(|candidate| candidate.index == step)
        }) {
            step.skipped = skipped;
        }
    }
    for (approval_id, handoff) in document.runtime.approvals {
        if let Some(approval) = document
            .state
            .approvals
            .iter_mut()
            .find(|approval| approval.approval == approval_id)
        {
            approval.handoff = handoff;
        }
    }
    for (work_id, runtime) in document.runtime.standing_work {
        if let Some(work) = document.state.standing_work.get_mut(&work_id) {
            work.trigger_generation = runtime.trigger_generation;
            work.last_failed_run = runtime.last_failed_run;
            work.fingerprint = runtime.fingerprint;
        }
    }
    document.state.resume_notes = document.runtime.resume_notes;
    document.state.recovered_runs = document.runtime.recovered_runs;
    document.state.final_recovered_runs = document.runtime.final_recovered_runs;
    document.state.rebuild_page_acls();
    // A snapshot written before the beside-Run index existed omits it; the
    // Run views it carries still prove which quiet and Subagent Runs are
    // active, so a later cascade guard does not miss them.
    document.state.rebuild_beside_runs();
    Ok(document.state)
}

fn apply_run(run: &mut RunView, runtime: SnapshotRun) {
    run.settles_command = runtime.settles_command;
    run.allow_silent = runtime.allow_silent;
    run.standing_work = runtime.standing_work;
    run.standing_command = runtime.standing_command;
    run.standing_interval = runtime.standing_interval;
    run.standing_generation = runtime.standing_generation;
    run.standing_scheduled_at = runtime.standing_scheduled_at;
    run.standing_manual = runtime.standing_manual;
    run.standing_instruction = runtime.standing_instruction;
    run.session_time_zone = runtime.session_time_zone;
    run.budget_deadline = runtime.budget_deadline;
    run.subagent_parent = runtime.subagent_parent;
    run.thread_id = runtime.thread_id;
    run.started = runtime.started;
    run.started_at = runtime.started_at;
    run.finished_at = runtime.finished_at;
    run.cwd_writable = runtime.cwd_writable;
    run.computer = runtime.computer;
    run.access = runtime.access;
}

#[cfg(test)]
mod tests {
    use super::{STATE_FORMAT_VERSION, SnapshotDocument, SnapshotRuntime, decode, encode};
    use crate::state::State;

    #[test]
    fn a_snapshot_round_trips_the_projection() {
        let mut state = State::default();
        let user = neha::id::Id::new();
        state
            .notification_mutes
            .insert((user, neha::record::NotificationScope::Space), true);
        state
            .vault_answers
            .insert((user, 1, "call".to_owned()), "answer".to_owned());
        let work = neha::id::Id::new();
        let run = neha::id::Id::new();
        state.standing_work.insert(
            work,
            crate::state::StandingWorkView {
                work,
                bot: user,
                conversation: user,
                creator: user,
                name: "watch".to_owned(),
                trigger: neha::record::StandingTrigger::Watch(neha::record::StandingWatch {
                    command: "true".to_owned(),
                    every_seconds: 900,
                }),
                prompt: "check".to_owned(),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 2,
                seq: neha::seq::Seq::from_i64(7).unwrap(),
                trigger_generation: 9,
                last_failed_run: Some(run),
                fingerprint: Some("f".repeat(64)),
            },
        );
        state.resume_notes.insert(run, "resume".to_owned());
        state.recovered_runs.insert(run);
        state.final_recovered_runs.insert(user);
        let bytes = encode(&state).unwrap();
        let decoded = decode(&bytes).unwrap();
        assert_eq!(
            decoded
                .notification_mutes
                .get(&(user, neha::record::NotificationScope::Space)),
            Some(&true)
        );
        assert_eq!(
            decoded.vault_answers.get(&(user, 1, "call".to_owned())),
            Some(&"answer".to_owned())
        );
        let work = decoded.standing_work.values().next().unwrap();
        assert_eq!(work.trigger_generation, 9);
        assert_eq!(work.last_failed_run, Some(run));
        assert_eq!(work.fingerprint, Some("f".repeat(64)));
        assert_eq!(decoded.resume_notes.get(&run), Some(&"resume".to_owned()));
        assert!(decoded.recovered_runs.contains(&run));
        assert!(decoded.final_recovered_runs.contains(&user));
    }

    #[test]
    fn an_incompatible_snapshot_is_rejected() {
        let document = SnapshotDocument {
            version: STATE_FORMAT_VERSION + 1,
            state: State::default(),
            runtime: SnapshotRuntime::default(),
        };
        let bytes = serde_cbor_2::to_vec(&document).unwrap();
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn a_snapshot_keeps_a_finished_runs_end_time() {
        let mut state = State::default();
        let run = neha::id::Id::new();
        let started = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
        let finished = neha::time::Timestamp::from_microseconds(2_500_000).unwrap();
        state.runs.insert(
            run,
            crate::state::RunView {
                id: run,
                chat: neha::id::Id::new(),
                bot: neha::id::Id::new(),
                acting: neha::id::Id::new(),
                command: neha::id::Id::new(),
                message: neha::id::Id::new(),
                thread_id: None,
                settles_command: true,
                allow_silent: false,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                result: None,
                delivered: false,
                seq: neha::seq::Seq::from_i64(1).unwrap(),
                started: Some(neha::seq::Seq::from_i64(2).unwrap()),
                started_at: Some(started),
                finished_at: Some(finished),
                status: crate::state::RunStatus::Succeeded,
                reply: None,
                usage: None,
                usage_seq: neha::seq::Seq::from_i64(3).unwrap(),
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
            },
        );
        let bytes = encode(&state).unwrap();
        let decoded = decode(&bytes).unwrap();
        let restored = decoded.runs.get(&run).expect("the Run survives");
        assert_eq!(restored.finished_at, Some(finished));
        assert_eq!(restored.started_at, Some(started));
    }

    #[test]
    fn a_snapshot_keeps_a_subagent_result_and_delivery() {
        use crate::state::RunView;
        use serde_json::json;

        let run_id = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let owner = neha::id::Id::new();
        let message = neha::id::Id::new();
        let command = neha::id::Id::new();
        let parent = neha::id::Id::new();
        let subagent = neha::id::Id::new();
        let mut state = State::default();
        let run: RunView = serde_json::from_value(json!({
            "id": run_id,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "command": command,
            "message": message,
            "seq": "1",
            "status": "running",
            "usage": null,
            "reply": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "once_grant": null,
            "computer": null,
            "access": null,
            "started": null,
            "started_at": null,
            "budget_deadline": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "waiting": null,
            "subagent": subagent,
            "subagent_title": "Research",
            "input": "Find X",
            "result": "42",
            "delivered": true,
        }))
        .unwrap();
        state.runs.insert(run_id, run);
        {
            let run = state.runs.get_mut(&run_id).unwrap();
            run.subagent_parent = Some(parent);
        }
        let decoded = decode(&encode(&state).unwrap()).unwrap();
        let run = &decoded.runs[&run_id];
        assert_eq!(run.input.as_deref(), Some("Find X"));
        assert_eq!(run.result.as_deref(), Some("42"));
        assert!(run.delivered);
        assert_eq!(run.subagent_parent, Some(parent));
    }
}
