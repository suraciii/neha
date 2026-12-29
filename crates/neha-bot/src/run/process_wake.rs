//! Waking a Conversation when one of its background processes ends or goes
//! quiet.
//!
//! A background process outlives the Run that started it. The Computer reports
//! its end, or the silence watch it was armed with, on the Computer channel.
//! The Space then records one ordinary `RunQueued` whose origin is
//! [`RunOrigin::ProcessEvent`]: the Run reads a snapshot of the process's own
//! output as its last User turn and may answer, act on the machine, or reply
//! nothing at all and keep waiting.
//!
//! Every wake is a provider call, so three rules bound it. A duplicate frame
//! appends nothing because the command id is deterministic and the record
//! returns the existing command. A soft watch wake is dropped when the Thread
//! already waits for a person: the next human Message will resume the work
//! anyway. And one process may wake its Conversation only a bounded number of
//! times before a human writes again, so a chatty program cannot spend an
//! owner's budget in a loop.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunQueued, RunStatus};

use crate::ports::PlaneHolder;
use crate::process_events::USER_STOPPED_REASON;
use neha_record::state::{ContainerKind, StateAccess as _};
use neha_record::store::AppendRequest;
use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

/// The most automatic silence or provisional wakes one process may cause
/// between human Messages.
///
/// Eight automatic wakes are allowed, plus one final exit notice (`woke <=
/// MAX_PROCESS_AUTO_WAKES`), matching `docs/tools.md`. The single exception is
/// [`EndStage::LateOutput`]: when a reconciled end already took the final
/// notice slot and the Computer's exit notice later brings final output, that
/// one supplemental wake is admitted once (`woke <= MAX_PROCESS_AUTO_WAKES +
/// 1`) so the snapshot is not lost. It is only produced by
/// `process_events::on_ended` for a row already ended with non-empty output.
pub const MAX_PROCESS_AUTO_WAKES: u32 = 8;

/// Longest adaptive maximum wait window applied when re-arming a silence watch
/// after repeated automatic wakes without human input, in seconds.
pub use neha::computer::MAX_ADAPTIVE_WATCH_MAX_SECS;

/// Computes the maximum wait window (in seconds) when re-arming a silence
/// watch after `consecutive_auto_wakes` automatic wakes without human input.
///
/// Fresh sessions keep their configured window so quick check-ins stay
/// responsive; long-running background jobs stretch progressively up to 60
/// minutes per watch so the 8-wake cap covers multi-hour coding runs cleanly.
#[must_use]
pub fn adaptive_watch_max_secs(base_max_secs: u32, consecutive_auto_wakes: u32) -> u32 {
    let floor = match consecutive_auto_wakes {
        0 | 1 => 0,
        2 => 900,
        3 => 1_200,
        4 => 1_800,
        _ => MAX_ADAPTIVE_WATCH_MAX_SECS,
    };
    base_max_secs.max(floor).min(MAX_ADAPTIVE_WATCH_MAX_SECS)
}

/// The most snapshot text one wake carries.
///
/// A snapshot crosses into the record and from there into every client's
/// history, so the bound is the same one a process read answers with.
const MAX_WAKE_SNAPSHOT_BYTES: usize = 16 * 1024;

/// Why a background process woke its Conversation.
pub enum WakeKind<'a> {
    /// The process exited.
    Ended {
        /// Its exit code, when it exited normally.
        exit_code: Option<i32>,
        /// The signal that ended it, when one did.
        signal: Option<&'a str>,
        /// Why the Computer ended it, when the process did not end itself.
        stop_reason: Option<&'a str>,
        /// Its last output, when the Computer sent one.
        snapshot: Option<&'a str>,
        /// How this notice relates to the row's recorded end.
        stage: EndStage,
    },
    /// The process stayed silent for its watch's window.
    WatchFired {
        /// The watch generation that fired.
        watch_id: u64,
        /// Whether it fired for silence or for its maximum wait.
        reason: neha::computer::WatchReason,
        /// The rendered screen or the raw tail the Computer sent.
        snapshot: &'a str,
    },
}

/// How an exit notice relates to the row's recorded end and earlier wakes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndStage {
    /// The notice that records a running process's end.
    Confirmed,
    /// An end recorded without the Computer's own exit notice.
    Reconciled,
    /// The Computer's exit notice arrived after a reconciled end and brought
    /// final output the reconciled wake could not carry. This is the only
    /// stage admitted after the eight-wake plus final-notice budget.
    LateOutput,
}

impl WakeKind<'_> {
    /// The stable tag that names this wake in its deterministic ids.
    fn tag(&self) -> String {
        match self {
            Self::Ended {
                stage: EndStage::Reconciled,
                ..
            } => RECONCILED_WAKE_TAG.to_owned(),
            Self::Ended { .. } => ENDED_WAKE_TAG.to_owned(),
            Self::WatchFired { watch_id, .. } => format!("watch-{watch_id}"),
        }
    }

    /// Whether this wake is a soft observation that may yield to a waiting
    /// Thread.
    fn is_soft(&self) -> bool {
        matches!(self, Self::WatchFired { .. })
    }
}

/// The outcome of offering one wake to the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeOutcome {
    /// A new wake Run was recorded for this Bot.
    Queued(Id),
    /// The deterministic wake already exists; a duplicate changed nothing.
    Existing,
    /// The wake was deliberately not recorded (policy, state, or budget).
    Refused,
    /// A transient read or write failed; a later notice may still record it.
    Failed,
}

impl WakeOutcome {
    /// The Bot to wake when this call recorded a new wake.
    pub fn queued_bot(self) -> Option<Id> {
        match self {
            Self::Queued(bot) => Some(bot),
            Self::Existing | Self::Refused | Self::Failed => None,
        }
    }

    /// Whether a user-stop mark may be consumed: every outcome except a
    /// transient failure has settled.
    pub fn settled(self) -> bool {
        !matches!(self, Self::Failed)
    }
}

/// The tag of an ordinary confirmed or late-output exit wake.
pub const ENDED_WAKE_TAG: &str = "ended";

/// The tag of an exit wake recorded without the Computer's exit notice.
const RECONCILED_WAKE_TAG: &str = "ended-reconciled";

/// Returns the deterministic command id and fingerprint for one wake tag.
///
/// Both the wake append and the terminal-wake existence check use this one
/// derivation so a command recorded under another fingerprint can never be
/// mistaken for the wake itself.
pub fn wake_command(computer: Id, session: &str, tag: &str) -> (Id, String) {
    let command = Id::from_deterministic(
        0,
        &[
            b"process-wake",
            computer.to_string().as_bytes(),
            session.as_bytes(),
            tag.as_bytes(),
        ],
    );
    let fingerprint = format!("process-wake:{computer}:{session}:{tag}");
    (command, fingerprint)
}

/// Whether a terminal exit wake for this session is already recorded.
///
/// Both terminal tags are checked: a reconciled wake and an ordinary end wake
/// share the terminal handoff, so either proves the end was reported. The
/// stored command must carry this wake's fingerprint; an unrelated command on
/// the deterministic id is not a recorded wake.
pub async fn terminal_wake_recorded(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
) -> Result<bool, neha_record::store::StoreError> {
    for tag in [ENDED_WAKE_TAG, RECONCILED_WAKE_TAG] {
        let (command, fingerprint) = wake_command(computer, session, tag);
        if let Some(record) = plane.store.command(command).await?
            && record.fingerprint == fingerprint
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Records one wake and reports whether a new Run was appended.
///
/// A wake may append nothing because the process is unknown here, its owner
/// may no longer act, the Thread is waiting for a person, the same wake was
/// already recorded, or the automatic-wake budget is spent. Those are settled
/// refusals. A transient store failure is reported as [`WakeOutcome::Failed`]
/// so a caller holding a user-stop mark can keep it for a later exit notice;
/// it still says nothing to a Computer channel.
pub async fn enqueue(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
    kind: WakeKind<'_>,
) -> WakeOutcome {
    if plane.is_closed() {
        return WakeOutcome::Refused;
    }
    let row = match plane
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return WakeOutcome::Refused,
        Err(_) => return WakeOutcome::Failed,
    };
    // A watch belongs to a live process. An exit notice may still arrive after
    // the row was marked exited; only then does it wake.
    if kind.is_soft() && row.status != BackgroundProcessStatus::Running {
        return WakeOutcome::Refused;
    }
    if !kind.is_soft() && !row.notify_on_exit {
        return WakeOutcome::Refused;
    }
    let woke = row.consecutive_auto_wakes;
    let allowed = if kind.is_soft() {
        woke < MAX_PROCESS_AUTO_WAKES
    } else {
        // A final exit notice may follow the eight automatic wakes once. Only
        // a late-output notice may follow a reconciled final notice as well,
        // because the caller only builds it for non-empty final output.
        let limit = match kind {
            WakeKind::Ended {
                stage: EndStage::LateOutput,
                ..
            } => MAX_PROCESS_AUTO_WAKES + 1,
            WakeKind::Ended { .. } | WakeKind::WatchFired { .. } => MAX_PROCESS_AUTO_WAKES,
        };
        woke <= limit
    };
    if !allowed {
        return WakeOutcome::Refused;
    }
    // Hold the state lock only for the admission checks, space-owned/solo
    // checks, and origin-Run locale lookup; the record reads and the append
    // below must not run under it.
    let (is_threaded_container, origin_locale, space_owned_computer, solo_owner) = {
        let Ok(state) = plane.state.read() else {
            return WakeOutcome::Failed;
        };
        if !state.bots.contains_key(&row.bot_id) {
            return WakeOutcome::Refused;
        }
        if wake_computer_refusal(&state, &row, computer).is_some() {
            return WakeOutcome::Refused;
        }
        if !state.reads_conversation(row.chat_id, row.acting_user_id)
            || !state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
        {
            return WakeOutcome::Refused;
        }
        let is_threaded_container = match state.container_kind(row.chat_id) {
            Some(ContainerKind::Board) => {
                if state
                    .boards
                    .get(&row.chat_id)
                    .is_none_or(|board| board.archived)
                {
                    return WakeOutcome::Refused;
                }
                true
            }
            Some(ContainerKind::Group) => true,
            Some(ContainerKind::Chat) => false,
            None => return WakeOutcome::Refused,
        };
        if kind.is_soft() && thread_is_waiting(&state, &row) {
            return WakeOutcome::Refused;
        }
        if kind.is_soft() && watch_wake_already_active(&state, &row) {
            // A slow lane or active wake can leave a previous ProcessEvent
            // queued, running, or waiting for this session while another watch
            // fires. That wake already reads the same session, so a second Run
            // would only spend another provider call.
            return WakeOutcome::Refused;
        }
        let space_owned_computer = state.computers.get(&computer).is_some_and(|view| {
            view.kind == "hosted" || (view.kind == "local" && view.owner == row.acting_user_id)
        });
        let solo_owner =
            neha_record::state::is_solo_owner_container(&*state, row.chat_id, row.acting_user_id);
        let origin_locale = state
            .runs
            .values()
            .filter(|run| {
                run.chat == row.chat_id
                    && run.bot == row.bot_id
                    && run.acting == row.acting_user_id
                    && run.locale.is_some()
            })
            .max_by_key(|run| (run.message == row.origin_message_id, run.seq))
            .and_then(|run| run.locale.clone());
        (
            is_threaded_container,
            origin_locale,
            space_owned_computer,
            solo_owner,
        )
    };
    // The anchor Message routes the Run into its Thread. Hot state keeps no
    // Message history (the reducer writes it to the cold projection), so the
    // Thread is resolved from the record. The marker line carries it into
    // the recorded input, which is how the replay after a restart routes the
    // same Run the same way without a new wire field.
    let anchor = match plane
        .store
        .reader()
        .message_by_id(row.origin_message_id)
        .await
    {
        Ok(Some(message)) if message.chat == row.chat_id => message,
        // A deleted or foreign anchor cannot route the wake. The process stays
        // readable, but its Conversation no longer exists as it was.
        Ok(_) => return WakeOutcome::Refused,
        Err(_) => return WakeOutcome::Failed,
    };
    let launch = plane.process_sessions().launch_secrets(computer, session);
    // The launch values alone are not enough: a Vault value added or rotated
    // on this Computer after the process started can still be printed by it.
    // Resolve the same current + historical scrubber a client inspect uses, so
    // a wake can never record a value the read path would have removed.
    let scrubber = match launch.as_deref() {
        Some(launch) => {
            crate::run::redaction::inspect_scrubber(
                &plane.state,
                plane.store.backend(),
                Some(plane.secrets.as_ref()),
                row.acting_user_id,
                computer,
                launch,
            )
            .await
        }
        None => None,
    };
    let mut wake_text = wake_text(&row, &kind, scrubber.as_ref());
    if let Some(thread) = anchor.thread_id {
        wake_text = format!("[neha-wake] thread={thread}\n{wake_text}");
    }
    let tag = kind.tag();
    let run = Id::from_deterministic(
        0,
        &[
            b"process-wake-run",
            computer.to_string().as_bytes(),
            session.as_bytes(),
            tag.as_bytes(),
        ],
    );
    // When a `notify_on_exit` background process wakes inside a bound Board
    // Task Thread (standalone Board or attached Group Board) for the same Bot
    // and Acting User, link the wake to the Task's active binding Run so the
    // Board commit reactor continues the Task claim through the wake instead
    // of settling prematurely or losing the Task chain. Detached
    // (`notify_on_exit: false`) processes do not hold or link to Board Tasks.
    let mut subagent_parent = None;
    if is_threaded_container && row.notify_on_exit {
        let thread = anchor.thread_id.unwrap_or(anchor.id);
        if let Ok(tasks) = plane
            .store
            .reader()
            .tasks_for_threads(&[(row.chat_id, thread)])
            .await
        {
            let matching: Vec<_> = tasks
                .into_iter()
                .filter(|task| {
                    neha_record::state::task_chain::is_bound(task.state)
                        && task.claimed_by == Some(row.bot_id)
                        && task.active_run.is_some()
                })
                .collect();
            if matching.len() == 1
                && let Some(binding) = matching[0].active_run
            {
                let binding_acting = {
                    let hot = plane
                        .state
                        .read()
                        .ok()
                        .and_then(|state| state.runs.get(&binding).map(|run| run.acting));
                    match hot {
                        Some(acting) => Some(acting),
                        None => plane
                            .store
                            .reader()
                            .run_by_id(binding)
                            .await
                            .ok()
                            .flatten()
                            .map(|run| run.acting),
                    }
                };
                if binding_acting == Some(row.acting_user_id) {
                    subagent_parent = Some(binding);
                }
            }
        }
    }
    let (external_taint, origin_automation) = resolve_wake_trust(
        plane,
        &row,
        &anchor,
        subagent_parent,
        space_owned_computer,
        solo_owner,
    )
    .await;
    let (command, fingerprint) = wake_command(computer, session, &tag);
    let raw_locale = match origin_locale {
        Some(locale) => Some(locale),
        None => plane
            .store
            .reader()
            .last_run_locale(row.chat_id, row.acting_user_id)
            .await
            .ok()
            .flatten(),
    };
    let locale = crate::run::admission::normalize_locale(raw_locale.as_deref()).map(str::to_owned);
    let data = RunQueued {
        run,
        chat: row.chat_id,
        bot: row.bot_id,
        command,
        // The anchor Message only routes the Run into its Thread; the wake
        // text itself is the Run's input.
        message: row.origin_message_id,
        settles_command: false,
        allow_silent: true,
        origin: RunOrigin::ProcessEvent,
        automation: None,
        origin_automation,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone: None,
        locale,
        subagent: None,
        subagent_title: None,
        subagent_parent,
        input: Some(wake_text),
        external_taint,
    };
    let Ok(draft) = serde_json::to_value(data) else {
        return WakeOutcome::Failed;
    };
    let draft = EventDraft::new(EventKind::RunQueued, Author::Bot(row.bot_id), draft)
        .acting(row.acting_user_id);
    let request = AppendRequest::new(command, fingerprint, vec![draft]);
    let appended = match plane.store.append(request).await {
        Ok(appended) => appended,
        Err(_) => return WakeOutcome::Failed,
    };
    if appended.existing {
        return WakeOutcome::Existing;
    }
    let _ = plane
        .store
        .processes()
        .bump_background_process_auto_wakes(computer, session.to_owned())
        .await;
    WakeOutcome::Queued(row.bot_id)
}

/// Resolves `(external_taint, origin_automation)` for a queued
/// `ProcessEvent` wake.
///
/// Returns whether `run` is a `ProcessEvent` wake explicitly belonging to a
/// different background session than `session_id`.
///
/// A `ProcessEvent` run without a recognizable marker returns `false` so
/// callers fail closed and still inspect it.
fn belongs_to_other_session(run: &neha_record::state::RunView, session_id: &str) -> bool {
    run.origin == RunOrigin::ProcessEvent
        && wake_session_id(run.input.as_deref()).is_some_and(|other| other != session_id)
}

/// Resolves whether one `ProcessEvent` wake starts clean (`Some(false)`) or
/// externally tainted (`Some(true)`), and whether it carries a verified owner
/// Schedule Automation lineage.
///
/// A wake is clean only when the background process runs on a Space-owned
/// Hosted or owner-owned Local Computer inside a solo owner container, has not
/// been externally tainted by a `process_write`, its starting Run (or bound
/// parent / anchor) proves owner-watched, solo Board Task, or clean owner
/// Schedule lineage, and no causal ancestor or prior wake of this same session
/// is externally tainted or a Watcher. Every other wake fails closed to
/// `Some(true)`.
async fn resolve_wake_trust(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    anchor: &neha_record::state::MessageView,
    subagent_parent: Option<Id>,
    space_owned_computer: bool,
    solo_owner: bool,
) -> (Option<bool>, Option<Id>) {
    if !space_owned_computer || !solo_owner || row.externally_tainted {
        return (Some(true), None);
    }
    let anchor_is_owner_user =
        anchor.author == Author::User(row.acting_user_id) && anchor.acting.is_none();

    if let Some(origin_run_id) = row.origin_run_id {
        return resolve_wake_trust_by_origin_run(
            plane,
            row,
            origin_run_id,
            anchor_is_owner_user,
            subagent_parent,
        )
        .await;
    }

    let (hot_parent, hot_origins, hot_ids, anchor_cold_ids) = {
        let Ok(state) = plane.state.read() else {
            return (Some(true), None);
        };
        let hot_parent = subagent_parent.and_then(|id| state.runs.get(&id).cloned());
        let hot_origins: Vec<neha_record::state::RunView> = state
            .runs
            .values()
            .filter(|run| {
                run.chat == row.chat_id
                    && run.bot == row.bot_id
                    && run.acting == row.acting_user_id
                    && run.message == row.origin_message_id
                    && Some(run.id) != subagent_parent
            })
            .cloned()
            .collect();
        let mut hot_ids: std::collections::HashSet<Id> =
            hot_origins.iter().map(|run| run.id).collect();
        if let Some(parent) = &hot_parent {
            hot_ids.insert(parent.id);
        }
        let mut anchor_cold_ids = Vec::new();
        if let Some(parent_id) = subagent_parent
            && hot_parent.is_none()
        {
            anchor_cold_ids.push(parent_id);
        }
        for id in anchor.run.into_iter().chain(anchor.runs.iter().copied()) {
            if !state.runs.contains_key(&id) && !anchor_cold_ids.contains(&id) {
                anchor_cold_ids.push(id);
            }
        }
        (hot_parent, hot_origins, hot_ids, anchor_cold_ids)
    };

    // Legacy row without `origin_run_id`: inspect every projected Run anchored
    // to `row.origin_message_id` for this `(chat, bot, acting)` scope, because
    // a legacy row cannot prove which Run started it.
    let mut cold_runs: std::collections::HashMap<Id, neha_record::state::RunView> = match plane
        .store
        .reader()
        .runs_for_anchor_message(
            row.chat_id,
            row.bot_id,
            row.acting_user_id,
            row.origin_message_id,
        )
        .await
    {
        Ok(batch) => batch
            .runs
            .into_iter()
            .map(|snapshot| (snapshot.run.id, snapshot.run))
            .collect(),
        Err(_) => return (Some(true), None),
    };

    // Also load any cold `subagent_parent` (which may anchor to a different
    // Message in a Board Task thread) and any cold id named on `anchor` that
    // was not returned above (for example another Bot's Run on the same
    // Message, or a missing row that must fail closed).
    let missing_ids: Vec<Id> = anchor_cold_ids
        .iter()
        .copied()
        .filter(|id| !cold_runs.contains_key(id))
        .collect();
    if !missing_ids.is_empty() {
        match plane.store.reader().runs_by_ids(&missing_ids).await {
            Ok(batch) => {
                for snapshot in batch.runs {
                    cold_runs.insert(snapshot.run.id, snapshot.run);
                }
            }
            Err(_) => return (Some(true), None),
        }
    }
    // Every referenced cold Run must resolve cleanly: a missing origin row
    // cannot prove itself clean, so fail closed to external taint.
    if anchor_cold_ids.iter().any(|id| !cold_runs.contains_key(id)) {
        return (Some(true), None);
    }

    let mut origin_automation: Option<Id> = None;
    let mut parent_trusted = false;

    if let Some(parent_id) = subagent_parent {
        let (parent, parent_is_hot) = match hot_parent {
            Some(view) => (view, true),
            None => match cold_runs.get(&parent_id).cloned() {
                Some(view) => (view, false),
                None => return (Some(true), None),
            },
        };
        if neha_record::state::taint::watcher_trigger(&parent) {
            return (Some(true), None);
        }
        let parent_tainted = if parent_is_hot || !parent.status.is_terminal() {
            neha_record::state::taint::run_external_tainted(&plane.store, &plane.state, parent_id)
                .await
        } else {
            parent.external_taint != Some(false)
        };
        if parent_tainted {
            return (Some(true), None);
        }
        let Ok(state) = plane.state.read() else {
            return (Some(true), None);
        };
        if let Some(work_id) = verified_owner_schedule(&state, &parent, row) {
            origin_automation = Some(work_id);
        } else {
            parent_trusted =
                run_proves_watched(&state, &parent, row, parent_is_hot, anchor_is_owner_user);
        }
    }

    for origin in &hot_origins {
        if neha_record::state::taint::watcher_trigger(origin) {
            return (Some(true), None);
        }
        if neha_record::state::taint::run_external_tainted(&plane.store, &plane.state, origin.id)
            .await
        {
            return (Some(true), None);
        }
        if origin_automation.is_none()
            && let Ok(state) = plane.state.read()
        {
            origin_automation = verified_owner_schedule(&state, origin, row);
        }
    }

    for origin in cold_runs.values().filter(|run| {
        run.chat == row.chat_id
            && run.bot == row.bot_id
            && run.acting == row.acting_user_id
            && Some(run.id) != subagent_parent
            && !hot_ids.contains(&run.id)
    }) {
        if neha_record::state::taint::watcher_trigger(origin) {
            return (Some(true), None);
        }
        let origin_tainted = if !origin.status.is_terminal() {
            neha_record::state::taint::run_external_tainted(&plane.store, &plane.state, origin.id)
                .await
        } else {
            origin.external_taint != Some(false)
        };
        if origin_tainted {
            return (Some(true), None);
        }
        if origin_automation.is_none()
            && let Ok(state) = plane.state.read()
        {
            origin_automation = verified_owner_schedule(&state, origin, row);
        }
    }

    if anchor_is_owner_user || parent_trusted || origin_automation.is_some() {
        (Some(false), origin_automation)
    } else {
        (Some(true), None)
    }
}

/// Returns whether a single clean Run proves owner-watched origin trust.
fn run_proves_watched(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
    row: &BackgroundProcessRow,
    is_hot: bool,
    anchor_is_owner_user: bool,
) -> bool {
    match run.origin {
        RunOrigin::BoardTask => true,
        RunOrigin::User => {
            if is_hot {
                state.attended_runs.contains(&run.id)
            } else {
                run.message == row.origin_message_id && anchor_is_owner_user
            }
        }
        RunOrigin::Subagent | RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent => {
            run.origin_attended
        }
        RunOrigin::Automation => false,
    }
}

/// Loads a Run from Hot state or the projected store, returning `(run, is_hot)`.
async fn load_run_for_trust(
    plane: &PlaneHolder,
    run_id: Id,
) -> Option<(neha_record::state::RunView, bool)> {
    if let Some(hot) = plane
        .state
        .read()
        .ok()
        .and_then(|state| state.runs.get(&run_id).cloned())
    {
        return Some((hot, true));
    }
    let batch = plane.store.reader().runs_by_ids(&[run_id]).await.ok()?;
    batch
        .runs
        .into_iter()
        .find(|snapshot| snapshot.run.id == run_id)
        .map(|snapshot| (snapshot.run, false))
}

/// Checks whether one causal Run is free of Watcher triggers and external taint.
async fn causal_run_is_clean(
    plane: &PlaneHolder,
    run: &neha_record::state::RunView,
    is_hot: bool,
) -> bool {
    if neha_record::state::taint::watcher_trigger(run) {
        return false;
    }
    let tainted = if is_hot || !run.status.is_terminal() {
        neha_record::state::taint::run_external_tainted(&plane.store, &plane.state, run.id).await
    } else {
        run.external_taint != Some(false)
    };
    !tainted
}

/// Walks a causal Run and its `subagent_parent` ancestor chain up to
/// `MAX_ANCESTOR_DEPTH`, verifying `(chat, bot, acting)` scope and cleanliness
/// at every step. Returns `false` (fail closed) on missing rows, scope
/// mismatch, cycle/depth overflow, Watcher trigger, or external taint.
async fn walk_causal_ancestors(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    start_id: Id,
    anchor_is_owner_user: bool,
    visited: &mut std::collections::HashSet<Id>,
    origin_automation: &mut Option<Id>,
    origin_trusted: &mut bool,
) -> bool {
    const MAX_ANCESTOR_DEPTH: usize = 16;

    let mut path = std::collections::HashSet::new();
    let mut cursor = Some(start_id);
    let mut depth = 0usize;
    while let Some(id) = cursor {
        if depth >= MAX_ANCESTOR_DEPTH || !path.insert(id) {
            return false;
        }
        if !visited.insert(id) {
            // Already verified cleanly by an earlier walk.
            return true;
        }
        depth += 1;
        let Some((run, is_hot)) = load_run_for_trust(plane, id).await else {
            return false;
        };
        if run.chat != row.chat_id || run.bot != row.bot_id || run.acting != row.acting_user_id {
            return false;
        }
        if !causal_run_is_clean(plane, &run, is_hot).await {
            return false;
        }
        let Ok(state) = plane.state.read() else {
            return false;
        };
        if origin_automation.is_none() {
            *origin_automation = verified_owner_schedule(&state, &run, row);
        }
        if id == start_id && !*origin_trusted {
            *origin_trusted = run_proves_watched(&state, &run, row, is_hot, anchor_is_owner_user);
        }
        cursor = run.subagent_parent;
    }
    true
}

/// Narrowed causal trust check used when `BackgroundProcessRow::origin_run_id`
/// is recorded (schema v75+).
///
/// Inspects only:
/// 1. The starting Run `origin_run_id` and its `subagent_parent` ancestor chain;
/// 2. Any active Board Task binding `subagent_parent` and its ancestor chain;
/// 3. Prior `ProcessEvent` wakes of THIS SAME `row.session_id` anchored to
///    `row.origin_message_id` (plus `row.externally_tainted` for cross-Run
///    `process_write` calls, checked by the caller).
async fn resolve_wake_trust_by_origin_run(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    origin_run_id: Id,
    anchor_is_owner_user: bool,
    subagent_parent: Option<Id>,
) -> (Option<bool>, Option<Id>) {
    let mut visited = std::collections::HashSet::new();
    let mut origin_automation: Option<Id> = None;
    let mut origin_trusted = false;

    // 1. Walk `origin_run_id` and any `subagent_parent` ancestors.
    if !walk_causal_ancestors(
        plane,
        row,
        origin_run_id,
        anchor_is_owner_user,
        &mut visited,
        &mut origin_automation,
        &mut origin_trusted,
    )
    .await
    {
        return (Some(true), None);
    }

    // 2. Walk the active Board Task binding parent and its ancestors, if set.
    if let Some(parent_id) = subagent_parent
        && !walk_causal_ancestors(
            plane,
            row,
            parent_id,
            anchor_is_owner_user,
            &mut visited,
            &mut origin_automation,
            &mut origin_trusted,
        )
        .await
    {
        return (Some(true), None);
    }

    // 3. Check prior `ProcessEvent` wakes of THIS SAME `row.session_id` on
    // `row.origin_message_id` (hot + cold) so a tainted earlier wake of this
    // session cannot launder taint into a later wake via `process_write`.
    let hot_session_wakes: Vec<neha_record::state::RunView> = {
        let Ok(state) = plane.state.read() else {
            return (Some(true), None);
        };
        state
            .runs
            .values()
            .filter(|run| {
                run.chat == row.chat_id
                    && run.bot == row.bot_id
                    && run.acting == row.acting_user_id
                    && run.message == row.origin_message_id
                    && run.origin == RunOrigin::ProcessEvent
                    && !belongs_to_other_session(run, &row.session_id)
            })
            .cloned()
            .collect()
    };
    for wake in &hot_session_wakes {
        if !visited.insert(wake.id) {
            continue;
        }
        if !causal_run_is_clean(plane, wake, true).await {
            return (Some(true), None);
        }
    }

    let cold_anchor_runs = match plane
        .store
        .reader()
        .runs_for_anchor_message(
            row.chat_id,
            row.bot_id,
            row.acting_user_id,
            row.origin_message_id,
        )
        .await
    {
        Ok(batch) => batch.runs,
        Err(_) => return (Some(true), None),
    };
    for snapshot in cold_anchor_runs {
        let wake = snapshot.run;
        if wake.origin != RunOrigin::ProcessEvent
            || belongs_to_other_session(&wake, &row.session_id)
            || !visited.insert(wake.id)
        {
            continue;
        }
        if !causal_run_is_clean(plane, &wake, false).await {
            return (Some(true), None);
        }
    }

    if origin_trusted || origin_automation.is_some() {
        (Some(false), origin_automation)
    } else {
        (Some(true), None)
    }
}

/// Returns the verified owner Schedule Automation id carried by `run`, if
/// any. Watchers, quiet checks, mismatched conversations, and prompts edited by
/// another user return `None`.
fn verified_owner_schedule(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
    row: &BackgroundProcessRow,
) -> Option<Id> {
    if run.quiet || neha_record::state::taint::watcher_trigger(run) {
        return None;
    }
    let work_id = run.origin_automation.or_else(|| {
        (run.origin == RunOrigin::Automation)
            .then_some(run.automation)
            .flatten()
    })?;
    state
        .automation
        .get(&work_id)
        .is_some_and(|work| {
            matches!(work.trigger, neha::record::AutomationTrigger::Schedule(_))
                && work.bot == row.bot_id
                && work.conversation == row.chat_id
                && work.creator == row.acting_user_id
                && work.prompt_author == Some(row.acting_user_id)
        })
        .then_some(work_id)
}

/// Returns why one background process may not wake its Bot on `computer`.
///
/// The Bot's Home Computer is always valid. A Granted Computer is valid only
/// while the Grant still names the Bot, the Computer is the owner's Local
/// machine, and the wake's Conversation is still the owner's alone. A Bot that
/// moved to another Computer, or whose Grant or solo container was withdrawn,
/// must not wake a Run that would act on a machine it no longer owns there.
fn wake_computer_refusal(
    state: &neha_record::state::State,
    row: &BackgroundProcessRow,
    computer: Id,
) -> Option<&'static str> {
    let Some(bot) = state.bots.get(&row.bot_id) else {
        return Some("the background process's Bot is gone");
    };
    if bot.computer == computer {
        return None;
    }
    let Some(view) = state.computers.get(&computer) else {
        return Some("the background process's Computer is gone");
    };
    if view.kind != "local" {
        return Some(
            "a background process on a non-Home Computer can wake its Bot only on a granted Local Computer",
        );
    }
    if row.acting_user_id != bot.owner || view.owner != row.acting_user_id {
        return Some("a granted Computer's background process can wake only for its owner");
    }
    if !state.has_computer_grant(computer, row.bot_id) {
        return Some("the Bot no longer holds a grant for the Computer");
    }
    if !neha_record::state::is_solo_owner_container(state, row.chat_id, row.acting_user_id) {
        return Some("the background process's Conversation is no longer the owner's alone");
    }
    None
}

/// Whether the wake's Thread has a Run waiting for a person.
///
/// A soft watch wake yields to that Run: the human answer starts the next turn
/// anyway, and a second unattended turn could only consume the same waiting
/// state. An exit notice is terminal and always wakes.
fn thread_is_waiting(state: &neha_record::state::State, row: &BackgroundProcessRow) -> bool {
    state.runs.values().any(|run| {
        run.chat == row.chat_id
            && run.thread_id == row.thread_id
            && run.bot == row.bot_id
            && run.status == RunStatus::Waiting
    })
}

/// Renders the one User turn a process wake reads.
fn wake_text(
    row: &BackgroundProcessRow,
    kind: &WakeKind<'_>,
    scrubber: Option<&crate::run::redaction::Scrubbed>,
) -> String {
    let mut text = String::new();
    let stop_reason = match kind {
        WakeKind::Ended { stop_reason, .. } => *stop_reason,
        WakeKind::WatchFired { .. } => None,
    };
    let user_stopped = stop_reason == Some(USER_STOPPED_REASON);
    // A Computer-side stop or reclaim closes the session too, so a later
    // process_read may be refused even when the stop was not a user's.
    let can_read = stop_reason.is_none();
    // A machine-readable marker lets a later wake tell whether this session's
    // Run is still queued.
    text.push_str(&format!("[background process {}]\n", row.session_id));
    match kind {
        WakeKind::Ended {
            exit_code,
            signal,
            stop_reason,
            snapshot,
            stage,
        } => {
            let late = *stage == EndStage::LateOutput;
            if late {
                text.push_str(
                    "The final output of a background process you started arrived late, after \
                     its end was already recorded.\n",
                );
            } else {
                text.push_str("A background process you started has ended.\n");
            }
            text.push_str(&format!("Command: {}\n", row.command_summary));
            if !row.label.is_empty() {
                text.push_str(&format!("Label: {}\n", row.label));
            }
            if !row.cwd.is_empty() {
                text.push_str(&format!("Working directory: {}\n", row.cwd));
            }
            text.push_str("End: ");
            if user_stopped {
                text.push_str("stopped directly by a user.\n");
            } else if let Some(reason) = stop_reason {
                text.push_str(&format!("ended by the Computer ({reason})\n"));
            } else if let Some(signal) = signal {
                text.push_str(&format!("signal {signal}\n"));
            } else if let Some(code) = exit_code {
                text.push_str(&format!("exit code {code}\n"));
            } else {
                text.push_str("the Computer reported no status\n");
            }
            if user_stopped {
                text.push_str(
                    "This background process was stopped directly by a user. Do not restart it \
                     unless the User asks.",
                );
                if has_final_output(snapshot.as_deref()) && scrubber.is_some() {
                    text.push_str(
                        " Its final output is below; the session is closed and cannot be read \
                         with process_read.",
                    );
                } else {
                    text.push_str(" The session is closed and cannot be read with process_read.");
                }
                text.push_str(
                    " Reply briefly only if something needs to be handed off; otherwise answer \
                     NO_REPLY.\n",
                );
            } else if stop_reason.is_some() {
                // A stop reason other than a user stop still ended the session
                // on the Computer's side; a later read may already be refused,
                // so never promise that the output stays readable.
                text.push_str(
                    "Tell the User only what they need to know; answer NO_REPLY when there is \
                     nothing to say.\n",
                );
            } else if late {
                text.push_str(
                    "This final output arrived after the process's end was already recorded. \
                     Tell the User only what they need to know; answer NO_REPLY when there is \
                     nothing to say.\n",
                );
            } else {
                text.push_str(
                    "Its output is kept, so process_read continues from where you last read. \
                     Tell the User only what they need to know; answer NO_REPLY when there is \
                     nothing to say.\n",
                );
            }
            append_snapshot(&mut text, snapshot.as_deref(), scrubber, can_read);
        }
        WakeKind::WatchFired {
            watch_id,
            reason,
            snapshot,
        } => {
            text.push_str("A background process you started has gone quiet.\n");
            text.push_str(&format!("Command: {}\n", row.command_summary));
            if !row.label.is_empty() {
                text.push_str(&format!("Label: {}\n", row.label));
            }
            text.push_str(&format!("Watch: {watch_id} fired "));
            match reason {
                neha::computer::WatchReason::Idle => {
                    let idle = row.watch_idle_secs.unwrap_or_default();
                    text.push_str(&format!("after {idle} seconds without output"));
                }
                neha::computer::WatchReason::Timeout => {
                    text.push_str("when its maximum wait expired");
                }
            }
            let budget_spent =
                row.consecutive_auto_wakes.saturating_add(1) >= MAX_PROCESS_AUTO_WAKES;
            text.push_str(
                ".\nIt may be waiting for input, finished a step, or still be \
                 working. Its output is kept, so process_read continues from \
                 where you last read.\n",
            );
            if budget_spent {
                text.push_str(
                    "You have used all automatic wakeups for this process. No further silence \
                     wake will fire, and a new watch will be refused, until the User writes \
                     again. Do not try to arm another silence watch and do not promise further \
                     periodic progress updates.",
                );
                if row.notify_on_exit {
                    text.push_str(
                        " The process will still notify this Conversation automatically when it \
                         exits, and the User can reply anytime to check in sooner.",
                    );
                }
                text.push_str(
                    " Use process_list and process_read when you need its output; if it needs \
                     an answer now, use process_write.\n",
                );
            } else {
                text.push_str(
                    "If it needs an answer, use process_write. If it is still working, renew \
                     the silence wake with process_read or process_write; answer NO_REPLY when \
                     there is nothing to tell the User.\n",
                );
            }
            append_snapshot(&mut text, Some(snapshot), scrubber, true);
        }
    }
    // A stop reason from the Computer or a user closes the session, so the
    // budget note must not point the Model at process_read. The normal ended
    // path (`stop_reason == None`) keeps the trailing note; silence wakes placed
    // their budget-spent guidance above the snapshot so long output never hides it.
    if can_read
        && !matches!(kind, WakeKind::WatchFired { .. })
        && row.consecutive_auto_wakes.saturating_add(1) >= MAX_PROCESS_AUTO_WAKES
    {
        text.push_str(
            "\nYou have used all automatic wakeups for this process. No further silence \
             wake will fire, and a new watch will be refused, until the User writes again. \
             Use process_list and process_read when you need its output.\n",
        );
    }
    text
}

/// Extracts the session id from a `ProcessEvent` wake input's system header.
///
/// Only the first two lines (the optional `[neha-wake] thread=...` routing
/// marker and the `[background process <id>]` header) are inspected so
/// untrusted program output under `Last output:` can never forge a session id.
#[must_use]
pub(crate) fn wake_session_id(input: Option<&str>) -> Option<&str> {
    input?.lines().take(2).find_map(|line| {
        line.trim()
            .strip_prefix("[background process ")?
            .strip_suffix(']')
    })
}

/// Whether one `ProcessEvent` wake input is a soft silence-watch notice.
#[must_use]
pub(crate) fn is_watch_wake_input(input: Option<&str>) -> bool {
    let Some(input) = input else {
        return false;
    };
    let mut lines = input.lines().skip_while(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("[neha-wake] ") || trimmed.starts_with("[background process ")
    });
    lines
        .next()
        .is_some_and(|line| line.trim() == "A background process you started has gone quiet.")
}

/// Whether one `ProcessEvent` wake input reports a direct user stop.
#[must_use]
pub(crate) fn is_user_stop_wake_input(input: Option<&str>) -> bool {
    let Some(input) = input else {
        return false;
    };
    input
        .lines()
        .take_while(|line| line.trim() != "Last output:")
        .take(10)
        .any(|line| line.trim() == "End: stopped directly by a user.")
}

/// Whether one active `ProcessEvent` Run already handles this session.
///
/// The wake text's header carries the machine-readable session marker, so an
/// active (`Queued`, `Running`, or `Waiting`) `ProcessEvent` Run for the same
/// `(Conversation, Thread, Bot, Acting)` naming the same session absorbs a
/// redundant silence watch.
fn watch_wake_already_active(
    state: &neha_record::state::State,
    row: &BackgroundProcessRow,
) -> bool {
    state.runs.values().any(|run| {
        run.chat == row.chat_id
            && run.thread_id == row.thread_id
            && run.bot == row.bot_id
            && run.acting == row.acting_user_id
            && run.origin == RunOrigin::ProcessEvent
            && run.status.is_active()
            && wake_session_id(run.input.as_deref()) == Some(row.session_id.as_str())
    })
}

/// Whether a wake snapshot carries visible final output.
pub fn has_final_output(snapshot: Option<&str>) -> bool {
    snapshot.is_some_and(|snapshot| !snapshot.trim().is_empty())
}

/// Appends the process's own output, scrubbed and bounded.
///
/// The snapshot is scrubbed with the launch rules the session started under,
/// exactly like an ordinary read. When those rules cannot be named (a lost
/// `space_secrets` row or a restart that could not unseal it), the output is
/// withheld whole: a value this Space cannot prove it would remove must never
/// enter the record.
///
/// `can_read` is false when the session is closed to `process_read`: the
/// truncation marker must then not point the Model at a read that will fail.
fn append_snapshot(
    text: &mut String,
    snapshot: Option<&str>,
    scrubber: Option<&crate::run::redaction::Scrubbed>,
    can_read: bool,
) {
    let Some(snapshot) = snapshot.filter(|snapshot| !snapshot.trim().is_empty()) else {
        return;
    };
    let Some(scrubber) = scrubber else {
        text.push_str(
            "\nIts output is withheld because this Space cannot verify its redaction rules.\n",
        );
        return;
    };
    let scrubbed = scrubber.text(snapshot);
    let trimmed = floor_char_boundary(&scrubbed, MAX_WAKE_SNAPSHOT_BYTES);
    text.push_str("\nLast output:\n");
    text.push_str(&scrubbed[..trimmed]);
    if trimmed < scrubbed.len() {
        if can_read {
            text.push_str("\n[output truncated; read the rest with process_read]\n");
        } else {
            text.push_str("\n[output truncated]\n");
        }
    } else if !scrubbed.ends_with('\n') {
        text.push('\n');
    }
}

/// Cuts `limit` down to the nearest character boundary of `text`.
fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut limit = limit.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, Event, EventKind, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::state::StateCollections as _;
    use serde_json::json;

    use super::{
        EndStage, MAX_PROCESS_AUTO_WAKES, MAX_WAKE_SNAPSHOT_BYTES, WakeKind, append_snapshot,
        floor_char_boundary, wake_computer_refusal, wake_text,
    };
    use crate::process_events::USER_STOPPED_REASON;
    use crate::run::redaction::Scrubbed;
    use neha::id::Id;
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    fn row() -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: Id::new(),
            session_id: "process-1".to_owned(),
            bot_id: Id::new(),
            chat_id: Id::new(),
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: Id::new(),
            owner_key: "owner".to_owned(),
            label: "Codex build".to_owned(),
            command_summary: "codex exec 'build the app'".to_owned(),
            cwd: "/data/app".to_owned(),
            pty: true,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        }
    }

    #[test]
    fn an_exit_wake_names_the_outcome_and_keeps_the_session_reachable() {
        let scrubber = Scrubbed::new(Some("bot-token-value"), &["vault-value".to_owned()]);
        let text = wake_text(
            &row(),
            &WakeKind::Ended {
                exit_code: Some(2),
                signal: None,
                stop_reason: None,
                snapshot: Some("build failed after bot-token-value\n"),
                stage: EndStage::Confirmed,
            },
            Some(&scrubber),
        );
        assert!(text.contains("has ended"));
        assert!(text.contains("exit code 2"));
        assert!(text.contains("codex exec 'build the app'"));
        assert!(text.contains("process_read"));
        assert!(
            !text.contains("bot-token-value"),
            "a launch secret never enters the wake input: {text}"
        );
        assert!(text.contains("build failed after"), "{text}");
        assert!(text.contains("[background process process-1]"));
    }

    #[test]
    fn append_snapshot_scrubs_a_newer_vault_value() {
        let mut text = String::new();
        let scrubber = Scrubbed::new(None, &["rotated-vault-value".to_owned()]);
        append_snapshot(
            &mut text,
            Some("prefix rotated-vault-value suffix\n"),
            Some(&scrubber),
            true,
        );
        assert!(
            !text.contains("rotated-vault-value"),
            "a value added after the start is still removed: {text}"
        );
        assert!(text.contains("prefix"), "{text}");
    }

    #[test]
    fn a_wake_whose_redaction_rules_are_lost_withholds_the_output() {
        let text = wake_text(
            &row(),
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("some output\n"),
                stage: EndStage::Confirmed,
            },
            None,
        );
        assert!(
            text.contains("withheld"),
            "output without verifiable redaction rules is withheld: {text}"
        );
        assert!(!text.contains("some output"));
    }

    #[test]
    fn a_silence_wake_explains_the_watch_and_how_to_renew_it() {
        let mut row = row();
        row.watch_idle_secs = Some(30);
        let text = wake_text(
            &row,
            &WakeKind::WatchFired {
                watch_id: 3,
                reason: neha::computer::WatchReason::Idle,
                snapshot: "$ ",
            },
            Some(&Scrubbed::empty()),
        );
        assert!(text.contains("gone quiet"));
        assert!(text.contains("30 seconds"));
        assert!(text.contains("process_write"));
        assert!(text.contains("NO_REPLY"));
    }

    #[test]
    fn the_eighth_wake_says_the_budget_is_spent() {
        let mut row = row();
        // The counter holds the wakes already spent, so the eighth and last
        // allowed wake is composed while it reads seven.
        row.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 1;
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(text.contains("used all automatic wakeups"), "{text}");

        // The seventh wake still has one left, so it must not claim the budget
        // is spent.
        row.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 2;
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(!text.contains("used all automatic wakeups"), "{text}");
    }

    #[test]
    fn a_long_snapshot_is_cut_on_a_character_boundary() {
        let mut text = String::new();
        let snapshot = "é".repeat(MAX_WAKE_SNAPSHOT_BYTES);
        append_snapshot(&mut text, Some(&snapshot), Some(&Scrubbed::empty()), true);
        assert!(text.contains("truncated"));
        assert!(text.contains("read the rest with process_read"));
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
        assert_eq!(floor_char_boundary(&snapshot, 1), 0);
        assert_eq!(floor_char_boundary(&snapshot, 2), 2);
    }

    /// A person's stop is reported as exactly that: the Computer's kill signal
    /// is not the cause, the session cannot be read again, no further budget
    /// note may point at process_read, and truncation does not invite one.
    #[test]
    fn a_user_stopped_wake_forbids_restart_and_says_the_session_is_closed() {
        let mut row = row();
        row.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 1;
        let snapshot = format!("{}\n", "x".repeat(MAX_WAKE_SNAPSHOT_BYTES + 1));
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: None,
                signal: Some("SIGKILL"),
                stop_reason: Some(USER_STOPPED_REASON),
                snapshot: Some(&snapshot),
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(text.contains("End: stopped directly by a user."), "{text}");
        assert!(
            text.contains("Do not restart it unless the User asks"),
            "{text}"
        );
        assert!(text.contains("cannot be read with process_read"), "{text}");
        assert!(text.contains("[output truncated]\n"), "{text}");
        assert!(!text.contains("SIGKILL"), "{text}");
        assert!(!text.contains("Its output is kept"), "{text}");
        assert!(!text.contains("read the rest with process_read"), "{text}");
        assert!(!text.contains("used all automatic wakeups"), "{text}");
    }

    /// A reconciled user stop wakes under its own deterministic id and does
    /// not promise output it does not carry; the Computer's own exit notice
    /// can still append the final snapshot under the ordinary id.
    #[test]
    fn a_reconciled_user_stop_omits_the_missing_output_and_keeps_its_own_id() {
        let reconciled = WakeKind::Ended {
            exit_code: None,
            signal: None,
            stop_reason: Some(USER_STOPPED_REASON),
            snapshot: None,
            stage: EndStage::Reconciled,
        };
        assert_eq!(reconciled.tag(), "ended-reconciled");
        let text = wake_text(&row(), &reconciled, Some(&Scrubbed::empty()));
        assert!(text.contains("End: stopped directly by a user."), "{text}");
        assert!(
            text.contains("Do not restart it unless the User asks"),
            "{text}"
        );
        assert!(text.contains("cannot be read with process_read"), "{text}");
        assert!(!text.contains("final output is below"), "{text}");
        assert!(!text.contains("Last output"), "{text}");

        let confirmed = WakeKind::Ended {
            exit_code: None,
            signal: None,
            stop_reason: Some(USER_STOPPED_REASON),
            snapshot: Some("last words\n"),
            stage: EndStage::Confirmed,
        };
        assert_eq!(confirmed.tag(), "ended");
        let text = wake_text(&row(), &confirmed, Some(&Scrubbed::empty()));
        assert!(text.contains("Its final output is below;"), "{text}");
        assert!(text.contains("last words"), "{text}");
    }

    /// Another Computer stop reason ends the session too, so its wake must not
    /// promise that process_read continues to work.
    #[test]
    fn a_computer_stop_reason_does_not_claim_the_output_stays_readable() {
        let text = wake_text(
            &row(),
            &WakeKind::Ended {
                exit_code: None,
                signal: None,
                stop_reason: Some(
                    "the Hosted Computer's background-process lifetime limit was reached",
                ),
                snapshot: None,
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(text.contains("ended by the Computer"), "{text}");
        assert!(!text.contains("Its output is kept"), "{text}");
        assert!(text.contains("NO_REPLY"), "{text}");
    }

    /// A user stop whose scrubber could not be resolved must not announce
    /// final output first and then withhold it, and a session closed by the
    /// Computer must not point the Model at process_read or Promise output.
    #[test]
    fn a_stopped_wake_without_output_or_scrubber_never_points_at_process_read() {
        let stopped = wake_text(
            &row(),
            &WakeKind::Ended {
                exit_code: None,
                signal: Some("SIGKILL"),
                stop_reason: Some(USER_STOPPED_REASON),
                snapshot: Some("secret output\n"),
                stage: EndStage::Confirmed,
            },
            None,
        );
        assert!(
            stopped.contains("cannot be read with process_read"),
            "{stopped}"
        );
        assert!(
            !stopped.contains("final output is below"),
            "withheld output is never announced as shown below: {stopped}"
        );
        assert!(stopped.contains("withheld"), "{stopped}");
        assert!(!stopped.contains("secret output"), "{stopped}");

        let mut spent = row();
        spent.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 1;
        let snapshot = format!("{}\n", "x".repeat(MAX_WAKE_SNAPSHOT_BYTES + 1));
        let reclaimed = wake_text(
            &spent,
            &WakeKind::Ended {
                exit_code: None,
                signal: None,
                stop_reason: Some("the Computer reclaimed this process"),
                snapshot: Some(&snapshot),
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            reclaimed.contains("ended by the Computer (the Computer reclaimed this process)"),
            "{reclaimed}"
        );
        assert!(reclaimed.contains("[output truncated]\n"), "{reclaimed}");
        assert!(
            !reclaimed.contains("read the rest with process_read"),
            "{reclaimed}"
        );
        assert!(
            !reclaimed.contains("Use process_list and process_read"),
            "a Computer-closed session skips the process_read budget footer: {reclaimed}"
        );
        assert!(!reclaimed.contains("Its output is kept"), "{reclaimed}");
    }

    /// A late final-output wake says why it arrived late instead of repeating
    /// the end notice or claiming the output stays readable.
    #[test]
    fn a_late_output_wake_names_the_late_final_output() {
        let text = wake_text(
            &row(),
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("late line\n"),
                stage: EndStage::LateOutput,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            text.contains("arrived late, after its end was already recorded"),
            "{text}"
        );
        assert!(text.contains("late line"), "{text}");
        assert!(text.contains("End: exit code 0"), "{text}");
        assert!(
            !text.contains("A background process you started has ended."),
            "{text}"
        );
        assert!(!text.contains("Its output is kept"), "{text}");
        assert!(text.starts_with("[background process process-1]\n"));
    }

    #[test]
    fn only_visible_snapshot_text_counts_as_final_output() {
        assert!(!super::has_final_output(None));
        assert!(!super::has_final_output(Some("")));
        assert!(!super::has_final_output(Some(" \n\t")));
        assert!(super::has_final_output(Some("line\n")));
    }

    #[test]
    fn adaptive_watch_max_secs_stretches_across_repeated_wakes() {
        assert_eq!(super::adaptive_watch_max_secs(600, 0), 600);
        assert_eq!(super::adaptive_watch_max_secs(600, 1), 600);
        assert_eq!(super::adaptive_watch_max_secs(600, 2), 900);
        assert_eq!(super::adaptive_watch_max_secs(600, 3), 1_200);
        assert_eq!(super::adaptive_watch_max_secs(600, 4), 1_800);
        assert_eq!(super::adaptive_watch_max_secs(600, 5), 3_600);
        assert_eq!(super::adaptive_watch_max_secs(600, 8), 3_600);
        // Preserves a larger configured base while respecting the 60m ceiling.
        assert_eq!(super::adaptive_watch_max_secs(1_500, 2), 1_500);
        assert_eq!(super::adaptive_watch_max_secs(1_500, 4), 1_800);
        assert_eq!(super::adaptive_watch_max_secs(9_999, 0), 3_600);
    }

    #[test]
    fn final_silence_watch_wake_places_budget_guidance_before_output_and_notes_exit_wake() {
        let mut spent = row();
        spent.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 1;
        spent.notify_on_exit = true;
        let text = wake_text(
            &spent,
            &WakeKind::WatchFired {
                watch_id: 8,
                reason: neha::computer::WatchReason::Timeout,
                snapshot: "still compiling crate 42/100\n",
            },
            Some(&Scrubbed::empty()),
        );
        let budget_pos = text
            .find("used all automatic wakeups")
            .expect("budget-spent notice must appear");
        let output_pos = text
            .find("Last output:")
            .expect("snapshot section must appear");
        assert!(
            budget_pos < output_pos,
            "budget guidance must precede Last output: {text}"
        );
        assert!(
            !text.contains("renew the silence wake"),
            "final wake must not tell the Model to renew the silence wake: {text}"
        );
        assert!(
            text.contains(
                "Do not try to arm another silence watch and do not promise further periodic progress updates"
            ),
            "final wake must forbid promising periodic updates: {text}"
        );
        assert!(
            text.contains("notify this Conversation automatically when it exits"),
            "notify_on_exit=true should reassure the Model that exit wake remains active: {text}"
        );

        // When notify_on_exit is false, do not promise an automatic exit wake.
        spent.notify_on_exit = false;
        let detached = wake_text(
            &spent,
            &WakeKind::WatchFired {
                watch_id: 8,
                reason: neha::computer::WatchReason::Timeout,
                snapshot: "still running\n",
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            !detached.contains("notify this Conversation automatically when it exits"),
            "detached process must not promise an automatic exit wake: {detached}"
        );
    }

    fn apply(
        state: &mut neha_record::state::ReplayState,
        kind: EventKind,
        author: Author,
        data: serde_json::Value,
        seq: i64,
    ) {
        state
            .apply(&Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author,
                acting: None,
                command: Some(Id::new()),
                data,
            })
            .unwrap();
    }

    struct WakeComputer {
        state: neha_record::state::ReplayState,
        owner: Id,
        bot: Id,
        home: Id,
        granted: Id,
        chat: Id,
    }

    fn wake_computer() -> WakeComputer {
        let owner = Id::new();
        let bot = Id::new();
        let home = Id::new();
        let granted = Id::new();
        let chat = Id::new();
        let mut state = neha_record::state::ReplayState::default();
        apply(
            &mut state,
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": false}),
            1,
        );
        for (id, seq) in [(home, 2), (granted, 3)] {
            apply(
                &mut state,
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": id,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/workspace",
                    "sharing": "shared",
                }),
                seq,
            );
        }
        apply(
            &mut state,
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": home,
                "chat": chat,
            }),
            4,
        );
        apply(
            &mut state,
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
            5,
        );
        apply(
            &mut state,
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            json!({"computer": granted, "bot": bot}),
            6,
        );
        WakeComputer {
            state,
            owner,
            bot,
            home,
            granted,
            chat,
        }
    }

    fn wake_row(fixture: &WakeComputer, computer: Id) -> BackgroundProcessRow {
        let mut row = row();
        row.computer_id = computer;
        row.bot_id = fixture.bot;
        row.chat_id = fixture.chat;
        row.acting_user_id = fixture.owner;
        row
    }

    #[test]
    fn a_wake_admits_a_home_or_an_active_granted_local_computer() {
        let fixture = wake_computer();
        // The Bot's Home Computer wakes as before.
        assert_eq!(
            wake_computer_refusal(
                fixture.state.hot(),
                &wake_row(&fixture, fixture.home),
                fixture.home,
            ),
            None
        );
        // A granted Local Computer wakes while the Grant, the owner, and the
        // owner's solo Chat all still hold.
        assert_eq!(
            wake_computer_refusal(
                fixture.state.hot(),
                &wake_row(&fixture, fixture.granted),
                fixture.granted,
            ),
            None
        );
        // A Bot that later moved elsewhere still wakes for a process whose
        // Grant, owner, and solo Conversation remain valid.
        let mut moved = wake_computer();
        moved.state.bots.get_mut(&moved.bot).unwrap().computer = Id::new();
        assert_eq!(
            wake_computer_refusal(
                moved.state.hot(),
                &wake_row(&moved, moved.granted),
                moved.granted,
            ),
            None
        );
    }

    #[test]
    fn a_wake_refuses_a_revoked_or_shared_granted_computer() {
        let mut fixture = wake_computer();
        let granted_row = wake_row(&fixture, fixture.granted);

        // A revoked Grant cannot wake.
        fixture
            .state
            .remove_computer_grant(&(fixture.granted, fixture.bot));
        assert!(
            wake_computer_refusal(fixture.state.hot(), &granted_row, fixture.granted)
                .is_some_and(|reason| reason.contains("grant"))
        );

        // Restore the Grant, then make the Conversation shared.
        apply(
            &mut fixture.state,
            EventKind::ComputerGrantAdded,
            Author::User(fixture.owner),
            json!({"computer": fixture.granted, "bot": fixture.bot}),
            7,
        );
        fixture.state.chats.get_mut(&fixture.chat).unwrap().owner = Id::new();
        assert!(
            wake_computer_refusal(fixture.state.hot(), &granted_row, fixture.granted)
                .is_some_and(|reason| reason.contains("no longer the owner's alone"))
        );

        // A solo Chat on someone else's Local Computer is still refused.
        let mut fixture = wake_computer();
        fixture
            .state
            .computers
            .get_mut(&fixture.granted)
            .unwrap()
            .owner = Id::new();
        let row = wake_row(&fixture, fixture.granted);
        assert!(
            wake_computer_refusal(fixture.state.hot(), &row, fixture.granted)
                .is_some_and(|reason| reason.contains("only for its owner"))
        );

        // A wake acting for another User is refused even when the Chat is
        // that User's own solo Chat.
        let mut fixture = wake_computer();
        let other = Id::new();
        fixture.state.chats.get_mut(&fixture.chat).unwrap().owner = other;
        let mut row = wake_row(&fixture, fixture.granted);
        row.acting_user_id = other;
        assert!(
            wake_computer_refusal(fixture.state.hot(), &row, fixture.granted)
                .is_some_and(|reason| reason.contains("only for its owner"))
        );

        // SSH and Hosted Computers never host a granted background process.
        let mut fixture = wake_computer();
        fixture
            .state
            .computers
            .get_mut(&fixture.granted)
            .unwrap()
            .kind = "ssh".to_owned();
        let row = wake_row(&fixture, fixture.granted);
        assert!(
            wake_computer_refusal(fixture.state.hot(), &row, fixture.granted)
                .is_some_and(|reason| reason.contains("Local Computer"))
        );

        let mut fixture = wake_computer();
        fixture.state.computers.remove(&fixture.granted);
        let row = wake_row(&fixture, fixture.granted);
        assert!(
            wake_computer_refusal(fixture.state.hot(), &row, fixture.granted)
                .is_some_and(|reason| reason.contains("Computer is gone"))
        );
    }
}
