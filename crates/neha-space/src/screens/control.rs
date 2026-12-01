//! What a screen's control change does to the runs waiting on it.
//!
//! A run stands aside before its next action on a screen a User holds, and
//! records a wait for control. The wait ends when the screen goes back to the
//! Bot: the record gets one `RunResumed` event for it, and the Bot's pump
//! wakes to continue the run. This module owns which waits a change ends,
//! the event each one writes, and the settlement that writes them in order
//! with every other change of the same screen.
//!
//! Two rules hold the settlement together. After the run's screen is
//! resolved, the settlement holds that screen's ordering guard from the
//! control check through the broadcast, so a release or claim that races the
//! run's wait is ordered before or after it and two of them never append two
//! resumes for one wait. And the Bot wakes only after the record holds its
//! resume: a settlement that wrote nothing, found the screen still held, or
//! could not append returns `None`, and the caller enqueues nothing.

use std::sync::Mutex;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunResumeReason, RunWaitReason, TakeoverAnswer};
use serde_json::json;
use tokio::sync::broadcast;

use crate::screens::Screens;
use crate::state::{AFTER_CONTROL_NOTE, State};
use crate::store::{AppendRequest, Projection, Store};

/// The record event that ends one run's wait and lets it continue.
pub(crate) fn run_resumed_draft(
    run: &crate::state::RunView,
    reason: RunResumeReason,
    instruction: &str,
) -> EventDraft {
    EventDraft::new(
        EventKind::RunResumed,
        Author::Bot(run.bot),
        json!({"run": run.id, "reason": reason, "instruction": instruction}),
    )
    .acting(run.acting)
}

/// The resume event for a run whose wait for control just ended, or `None`
/// when its wait is not one a release ends.
///
/// A wait a takeover acceptance turned into a wait for control ends as the
/// accepted takeover, which names the sentence it reads; any other wait for
/// control ends as the screen's User finishing with it.
fn control_resume_draft(run: &crate::state::RunView) -> Option<EventDraft> {
    let wait = run.waiting.as_ref()?;
    if wait.reason != RunWaitReason::Control {
        return None;
    }
    let reason = if wait.answer == Some(TakeoverAnswer::TakeControl) {
        RunResumeReason::TakeoverAccepted
    } else {
        RunResumeReason::Control
    };
    Some(run_resumed_draft(run, reason, AFTER_CONTROL_NOTE))
}

/// The drafts that resume the runs waiting on one released screen.
///
/// Only the runs whose wait is for control resume; a run waiting for an answer
/// keeps its request.
pub(crate) fn control_resume_drafts(
    state: &Mutex<State>,
    computer: Id,
    bot: Id,
) -> Vec<EventDraft> {
    let Ok(state) = state.lock() else {
        return Vec::new();
    };
    state
        .runs_waiting_for_control(computer, bot)
        .iter()
        .filter_map(control_resume_draft)
        .collect()
}

/// What the pump's free-screen resume needs from the Space.
///
/// The run's pump builds this after the run stands aside: the projection
/// that names the wait's screen, the screens that order its changes, and
/// the record and event stream its resume goes through. A release reaches
/// the same wait through its own command context.
pub(crate) struct ControlResume<'a> {
    pub(crate) state: &'a Mutex<State>,
    pub(crate) screens: &'a Screens,
    pub(crate) store: &'a Store,
    pub(crate) events: &'a broadcast::Sender<neha::record::Event>,
}

/// Resumes the runs whose wait for control one freed screen ends, and
/// returns the Bot to wake.
///
/// The run keeps the Computer it started on, and the wait it just recorded
/// names that Computer only through the run: a move must not make this check
/// look at the screen the Bot went to. The Bot's current assignment is the
/// fallback for a record that pinned no Computer.
///
/// From the control check through the broadcast the settlement holds the
/// screen's guard: a release or claim that races the run's wait is ordered
/// before or after it, so two of them can never append two resumes for one
/// wait. A projection that refuses an event is reported and the broadcast
/// still goes out, as every screen record does; an append that fails wakes
/// nothing.
pub(crate) async fn resume_if_free(resume: ControlResume<'_>, run: Id) -> Option<Id> {
    let (bot, computer) = {
        let state = resume.state.lock().ok()?;
        let view = state.runs.get(&run)?;
        let computer = view
            .computer
            .or_else(|| state.bots.get(&view.bot).map(|bot| bot.computer))?;
        (view.bot, computer)
    };
    #[cfg(any(test, feature = "test-support"))]
    pause_resume_free(bot).await;
    let ordering = resume.screens.lock_control(computer, bot).await;
    if resume.screens.controlled(computer, bot) {
        return None;
    }
    let drafts = control_resume_drafts(resume.state, computer, bot);
    if drafts.is_empty() {
        return None;
    }
    let appended = match resume
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("run.resume:{bot}"),
            drafts,
        ))
        .await
    {
        Ok(appended) => appended,
        Err(error) => {
            eprintln!("neha: cannot record a run's resume: {error}");
            return None;
        }
    };
    if let Ok(mut state) = resume.state.lock() {
        for event in &appended.events {
            if let Err(error) = state.apply(event) {
                eprintln!("neha: cannot project a screen change: {error}");
            }
        }
    }
    for event in &appended.events {
        let _ = resume.events.send(event.clone());
    }
    drop(ordering);
    Some(bot)
}

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

/// Where the tests hold a free-screen resume, per Bot: (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) type ResumeFreePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static RESUME_FREE_PAUSES: Mutex<Option<std::collections::HashMap<Id, ResumeFreePause>>> =
    Mutex::new(None);

/// Installs a pause before one Bot's free screen resumes its runs; returns
/// (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_resume_free_for_test(bot: Id) -> ResumeFreePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    RESUME_FREE_PAUSES
        .lock()
        .expect("resume free pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, pause.clone());
    pause
}

/// Waits before a free screen resumes its runs, when a test installed a pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_resume_free(bot: Id) {
    let pause = RESUME_FREE_PAUSES
        .lock()
        .expect("resume free pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}
