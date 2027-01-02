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

use neha::coding_conversation::{
    CodingConversationTurn, CodingTurnStatus, is_safe_session_id, sanitize_turn_prompt,
};
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunQueued, RunStatus};

use crate::ports::PlaneHolder;
use crate::process_events::USER_STOPPED_REASON;
use crate::run::conversation::{decode_snapshot, fit_turn, scrub_turn};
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

/// Parses one `process-wake:{computer}:{session}:{tag}` command fingerprint.
///
/// The Computer id is a UUID without `:`, so the first separator ends it and
/// the last separator names the trailing wake tag. A session id may itself
/// contain `:`, so it is the whole middle segment rather than a fixed
/// three-part split.
fn parse_wake_command_fingerprint(fingerprint: &str) -> Option<(Id, &str, &str)> {
    let rest = fingerprint.strip_prefix("process-wake:")?;
    let (computer, rest) = rest.split_once(':')?;
    let (session, tag) = rest.rsplit_once(':')?;
    if session.is_empty() || tag.is_empty() {
        return None;
    }
    let computer = computer.parse::<Id>().ok()?;
    Some((computer, session, tag))
}

/// The most causal hops a legacy `ProcessEvent` wake lineage may walk before
/// it fails closed to unattended work.
const MAX_LEGACY_WAKE_HOPS: usize = 32;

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
    // checks, and origin-Run locale/time-zone lookup; the record reads and the
    // append below must not run under it.
    let (is_threaded_container, origin_locale, origin_time_zone, space_owned_computer, solo_owner) = {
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
        let origin_time_zone = state
            .runs
            .values()
            .filter(|run| {
                run.chat == row.chat_id
                    && run.bot == row.bot_id
                    && run.acting == row.acting_user_id
                    && run.session_time_zone.is_some()
            })
            .max_by_key(|run| (run.message == row.origin_message_id, run.seq))
            .and_then(|run| run.session_time_zone.clone());
        (
            is_threaded_container,
            origin_locale,
            origin_time_zone,
            space_owned_computer,
            solo_owner,
        )
    };
    // The anchor Message routes the Run into its Thread. Hot state keeps no
    // Message history (the reducer writes it to the cold projection), so the
    // Thread is resolved from the record. A 1:1 Chat Automation Run has no
    // recorded anchor Message (its synthetic `run.message` is never written to
    // `messages`), so when `!is_threaded_container` and `origin_run_id`
    // positively resolves to that Automation Run in this Chat, we wake into
    // the 1:1 Chat with `anchor = None`. Every other missing anchor fails
    // closed.
    let anchor = match plane
        .store
        .reader()
        .message_by_id(row.origin_message_id)
        .await
    {
        Ok(Some(message)) if message.chat == row.chat_id => Some(message),
        Ok(None) if !is_threaded_container => {
            let Some(origin_run_id) = row.origin_run_id else {
                return WakeOutcome::Refused;
            };
            let Ok(mut runs) = load_runs_for_trust(plane, &[origin_run_id]).await else {
                return WakeOutcome::Failed;
            };
            let verified_chat_automation = runs.remove(&origin_run_id).is_some_and(|loaded| {
                (loaded.run.origin == RunOrigin::Automation
                    || (matches!(
                        loaded.run.origin,
                        RunOrigin::ProcessEvent | RunOrigin::SubagentDelivery
                    ) && loaded.run.origin_automation.is_some()))
                    && loaded.run.chat == row.chat_id
                    && loaded.run.bot == row.bot_id
                    && loaded.run.acting == row.acting_user_id
                    && loaded.run.message == row.origin_message_id
            });
            if verified_chat_automation {
                None
            } else {
                return WakeOutcome::Refused;
            }
        }
        // A deleted or foreign anchor cannot route the wake. The process stays
        // readable, but its Conversation no longer exists as it was.
        Ok(_) => return WakeOutcome::Refused,
        Err(_) => return WakeOutcome::Failed,
    };
    if is_threaded_container {
        let Some(anchor_msg) = anchor.as_ref() else {
            return WakeOutcome::Refused;
        };
        let thread = anchor_msg.thread_id.unwrap_or(anchor_msg.id);
        match plane.store.reader().thread(Some(row.chat_id), thread).await {
            Ok(Some(view)) if view.archived_at.is_none() => {}
            Ok(_) => return WakeOutcome::Refused,
            Err(_) => return WakeOutcome::Failed,
        }
    }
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
    // A paused Task waits for the User to continue it. Its Thread is not
    // "waiting" in the Run sense, and the paused Task holds no binding, so an
    // automatic ProcessEvent wake would resume stopped work nobody asked to
    // resume. Refuse every wake for that Thread, including a soft watch.
    //
    // Otherwise, when a `notify_on_exit` background process wakes inside a
    // bound Board Task Thread (standalone Board or attached Group Board) for
    // the same Bot and Acting User, link the wake to the Task's active binding
    // Run so the Board commit reactor continues the Task claim through the
    // wake instead of settling prematurely or losing the Task chain. Detached
    // (`notify_on_exit: false`) processes do not hold or link to Board Tasks.
    let mut subagent_parent = None;
    if is_threaded_container && let Some(anchor_msg) = anchor.as_ref() {
        let thread = anchor_msg.thread_id.unwrap_or(anchor_msg.id);
        if let Ok(tasks) = plane
            .store
            .reader()
            .tasks_for_threads(&[(row.chat_id, thread)])
            .await
        {
            if tasks
                .iter()
                .any(|task| task.state == neha::record::TaskState::Paused)
            {
                return WakeOutcome::Refused;
            }
            if row.notify_on_exit {
                let matching: Vec<_> = tasks
                    .into_iter()
                    .filter(|task| {
                        neha_record::state::task_chain::is_bound_task(task)
                            && task.claimed_by == Some(row.bot_id)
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
    }
    let wake_trust = resolve_wake_trust(
        plane,
        &row,
        anchor.as_ref(),
        subagent_parent,
        space_owned_computer,
        solo_owner,
    )
    .await;
    let (external_taint, origin_automation, watched_header) = match wake_trust {
        WakeTrust::Watched { external_taint } => (Some(external_taint), None, true),
        WakeTrust::Schedule(work_id) => (Some(false), Some(work_id), false),
        WakeTrust::Unattended => (Some(true), None, false),
    };
    let mut wake_text = wake_text(&row, &kind, scrubber.as_ref());
    if watched_header && let Some((first_line, rest)) = wake_text.split_once('\n') {
        wake_text = format!("{first_line}\n[neha-wake] trust=watched\n{rest}");
    }
    if let Some(thread) = anchor.as_ref().and_then(|message| message.thread_id) {
        wake_text = format!("[neha-wake] thread={thread}\n{wake_text}");
    }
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
    let session_time_zone =
        origin_time_zone.or_else(|| plane.computer.latest_session_time_zone(row.acting_user_id));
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
        session_time_zone,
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

/// Resolved trust and external-taint classification for a queued
/// `ProcessEvent` wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WakeTrust {
    /// Owner-watched solo work on a Space-owned Hosted or owner-owned Local
    /// Computer. Carries `external_taint` independently so anti-exfiltration,
    /// Automation gates, and Auto review still see prior external reads
    /// without demoting the owner's watched tier.
    Watched { external_taint: bool },
    /// Clean verified owner Schedule Automation lineage.
    Schedule(Id),
    /// Unattended / externally tainted wake (fail-closed default).
    Unattended,
}

/// A Run loaded for wake-trust inspection alongside whether it came from Hot
/// state.
struct LoadedTrustRun {
    run: neha_record::state::RunView,
    is_hot: bool,
}

/// Whether a Run carries any Automation identity, which never inherits
/// watched-process trust through a legacy lineage walk.
fn has_automation_identity(run: &neha_record::state::RunView) -> bool {
    run.origin == RunOrigin::Automation
        || run.automation.is_some()
        || run.origin_automation.is_some()
        || run.quiet
}

/// Whether a Run belongs to the same Conversation, Bot, and acting User as
/// the wake being resolved.
fn run_in_wake_scope(run: &neha_record::state::RunView, row: &BackgroundProcessRow) -> bool {
    run.chat == row.chat_id && run.bot == row.bot_id && run.acting == row.acting_user_id
}

/// Derives the candidate deterministic wake tags for one legacy `ProcessEvent`
/// wake input when its `commands` row has been trimmed.
///
/// Only the system header lines before `Last output:` are inspected, matching
/// the exact headlines `wake_text` produces. Unrecognized text returns an
/// empty list so the caller fails closed.
fn legacy_wake_candidate_tags(input: &str) -> Vec<String> {
    let mut lines = input.lines().skip_while(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("[neha-wake] ") || trimmed.starts_with("[background process ")
    });
    let Some(headline) = lines.next().map(str::trim) else {
        return Vec::new();
    };
    match headline {
        "A background process you started has ended." => {
            vec![ENDED_WAKE_TAG.to_owned(), RECONCILED_WAKE_TAG.to_owned()]
        }
        "The final output of a background process you started arrived late, after its end was already recorded." =>
        {
            vec![ENDED_WAKE_TAG.to_owned()]
        }
        "A background process you started has gone quiet." => lines
            .take_while(|line| line.trim() != "Last output:")
            .take(4)
            .find_map(|line| {
                let rest = line.trim().strip_prefix("Watch: ")?;
                let (watch_id, _) = rest.split_once(" fired ")?;
                let watch_id = watch_id.parse::<u64>().ok()?;
                Some(format!("watch-{watch_id}"))
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Lazily loaded owner-scoped background processes used only when a legacy
/// wake's `commands` row was trimmed and the session has to be verified against
/// the wake's deterministic command id. A failed load is cached as a miss so
/// the whole walk stays fail-closed.
#[derive(Default)]
struct LegacyOwnerProcesses {
    rows: Option<Vec<BackgroundProcessRow>>,
    failed: bool,
}

impl LegacyOwnerProcesses {
    async fn unique_session_row(
        &mut self,
        plane: &PlaneHolder,
        row: &BackgroundProcessRow,
        command: Id,
        session_id: &str,
        candidate_tags: &[String],
    ) -> Option<BackgroundProcessRow> {
        if candidate_tags.is_empty() {
            return None;
        }
        if !self.failed && self.rows.is_none() {
            match plane
                .store
                .processes()
                .background_processes_for_owner(row.bot_id, row.owner_key.clone())
                .await
            {
                Ok(rows) => self.rows = Some(rows),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::process",
                        session = %row.session_id,
                        %error,
                        "could not load background processes for a legacy wake lineage; keeping the wake unattended"
                    );
                    self.failed = true;
                }
            }
        }
        let rows = if self.failed {
            None
        } else {
            self.rows.as_deref()
        }?;
        let mut matches = rows.iter().filter(|candidate| {
            candidate.session_id == session_id
                && candidate_tags
                    .iter()
                    .any(|tag| wake_command(candidate.computer_id, session_id, tag).0 == command)
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first.clone())
    }
}

/// One loaded ancestor Run and the anchor context of the process row that
/// preceded it in the lineage walk.
struct LegacyRunStep {
    loaded: LoadedTrustRun,
    anchor_message: Id,
    anchor_is_owner_user: bool,
}

/// The next step of a bounded legacy lineage walk.
enum LegacyWalk {
    /// A legacy `ProcessEvent` wake Run whose system header names the
    /// predecessor process session.
    ProcessWake { command: Id, input: Option<String> },
    /// A loaded ancestor Run to classify with the current anchor context.
    Run(Box<LegacyRunStep>),
}

/// Loads one ancestor Run for a legacy lineage walk.
async fn load_legacy_ancestor(plane: &PlaneHolder, run_id: Id) -> Option<LoadedTrustRun> {
    match load_runs_for_trust(plane, &[run_id]).await {
        Ok(mut runs) => runs.remove(&run_id),
        Err(error) => {
            tracing::warn!(
                target: "neha::process",
                run = %run_id,
                %error,
                "could not load a legacy wake ancestor Run; keeping the wake unattended"
            );
            None
        }
    }
}

/// Locates the background process row whose session woke `command`.
///
/// The `process-wake:` command fingerprint is the exact `(computer, session,
/// tag)` proof. When the `commands` row was trimmed (`None`), the walk derives
/// the wake's candidate tags from `input` and accepts a unique owner-scoped
/// row whose deterministic `wake_command(computer, session, tag)` matches
/// `command`. Non-`process-wake:` command records, store failures, ambiguous
/// collisions, and fingerprint or command mismatches all return `None`, which
/// the caller treats as fail-closed.
async fn legacy_previous_process_row(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    command: Id,
    expected_sid: &str,
    input: &str,
    owner_processes: &mut LegacyOwnerProcesses,
) -> Option<BackgroundProcessRow> {
    let record = match plane.store.command(command).await {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(
                target: "neha::process",
                session = %row.session_id,
                %error,
                "could not read a legacy wake's command record; keeping the wake unattended"
            );
            return None;
        }
    };
    let Some(record) = record else {
        let tags = legacy_wake_candidate_tags(input);
        return owner_processes
            .unique_session_row(plane, row, command, expected_sid, &tags)
            .await;
    };
    let (computer, session, tag) = parse_wake_command_fingerprint(&record.fingerprint)?;
    if session != expected_sid || wake_command(computer, session, tag).0 != command {
        return None;
    }
    match plane
        .store
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(
                target: "neha::process",
                session = %row.session_id,
                %error,
                "could not read a legacy wake's predecessor process; keeping the wake unattended"
            );
            None
        }
    }
}

/// Positively proves owner-watched lineage for one legacy `ProcessEvent`
/// candidate by walking its explicit causal ancestry backward within a fixed
/// hop budget.
///
/// The walk starts at `primary`, an unproven `ProcessEvent` wake Run. Each
/// hop extracts the predecessor session from the wake's system header,
/// locates that process row without cross-computer ambiguity, checks its
/// domain, Space-owned Computer, and explicit `origin_run_id`, loads the
/// predecessor Run, refuses any Watcher or Automation identity, and stops on
/// an owner-watched `User` or `BoardTask` Run. Missing rows, read failures,
/// `origin_run_id == None`, non-Space-owned Computers, cycles, and more than
/// [`MAX_LEGACY_WAKE_HOPS`] hops all fail closed.
async fn legacy_process_run_proves_watched(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    primary: &neha_record::state::RunView,
    anchor_is_owner_user: bool,
    owner_processes: &mut LegacyOwnerProcesses,
) -> bool {
    let mut hops = 0usize;
    let mut visited = std::collections::HashSet::new();
    visited.insert(primary.id);
    let mut walk = LegacyWalk::ProcessWake {
        command: primary.command,
        input: primary.input.clone(),
    };
    loop {
        match walk {
            LegacyWalk::ProcessWake { command, input } => {
                if hops >= MAX_LEGACY_WAKE_HOPS {
                    return false;
                }
                hops += 1;
                let Some(step) = resolve_legacy_process_step(
                    plane,
                    row,
                    command,
                    input.as_deref(),
                    anchor_is_owner_user,
                    owner_processes,
                )
                .await
                else {
                    return false;
                };
                if !visited.insert(step.loaded.run.id) {
                    return false;
                }
                walk = LegacyWalk::Run(Box::new(step));
            }
            LegacyWalk::Run(step) => {
                let LegacyRunStep {
                    loaded,
                    anchor_message,
                    anchor_is_owner_user: prev_anchor_is_owner_user,
                } = *step;
                if neha_record::state::taint::watcher_trigger(&loaded.run)
                    || has_automation_identity(&loaded.run)
                {
                    return false;
                }
                match loaded.run.origin {
                    RunOrigin::User => {
                        if loaded.is_hot {
                            let Ok(state) = plane.state.read() else {
                                tracing::warn!(
                                    target: "neha::process",
                                    session = %row.session_id,
                                    "could not read the Space state for a legacy wake lineage; keeping the wake unattended"
                                );
                                return false;
                            };
                            return state.attended_runs.contains(&loaded.run.id);
                        }
                        return loaded.run.message == anchor_message && prev_anchor_is_owner_user;
                    }
                    RunOrigin::BoardTask => return true,
                    RunOrigin::ProcessEvent => {
                        let proved = if loaded.is_hot {
                            loaded.run.origin_attended
                        } else {
                            loaded.run.origin_automation.is_none()
                                && (neha_record::state::parse_process_wake_attended(
                                    loaded.run.origin,
                                    loaded.run.input.as_deref(),
                                ) || loaded.run.external_taint == Some(false))
                        };
                        if proved {
                            return true;
                        }
                        walk = LegacyWalk::ProcessWake {
                            command: loaded.run.command,
                            input: loaded.run.input,
                        };
                    }
                    RunOrigin::Subagent | RunOrigin::SubagentDelivery => {
                        if loaded.is_hot {
                            return loaded.run.origin_attended;
                        }
                        let Some(parent_id) = loaded.run.subagent_parent else {
                            return loaded.run.origin == RunOrigin::SubagentDelivery
                                && loaded.run.origin_automation.is_none()
                                && loaded.run.message == anchor_message
                                && prev_anchor_is_owner_user;
                        };
                        if hops >= MAX_LEGACY_WAKE_HOPS || !visited.insert(parent_id) {
                            return false;
                        }
                        hops += 1;
                        let Some(parent) = load_legacy_ancestor(plane, parent_id).await else {
                            return false;
                        };
                        if !run_in_wake_scope(&parent.run, row) {
                            return false;
                        }
                        walk = LegacyWalk::Run(Box::new(LegacyRunStep {
                            loaded: parent,
                            anchor_message,
                            anchor_is_owner_user: prev_anchor_is_owner_user,
                        }));
                    }
                    RunOrigin::Automation => return false,
                }
            }
        }
    }
}

/// Resolves one `ProcessWake` hop to its predecessor process row and loaded
/// ancestor Run, applying the domain, Space-owned Computer, explicit
/// `origin_run_id`, and anchor-Message checks. Any failure returns `None`,
/// which fails the walk closed.
async fn resolve_legacy_process_step(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    command: Id,
    input: Option<&str>,
    anchor_is_owner_user: bool,
    owner_processes: &mut LegacyOwnerProcesses,
) -> Option<LegacyRunStep> {
    let input = input?;
    let expected_sid = wake_session_id(Some(input))?;
    let prev_row =
        legacy_previous_process_row(plane, row, command, expected_sid, input, owner_processes)
            .await?;
    if prev_row.chat_id != row.chat_id
        || prev_row.bot_id != row.bot_id
        || prev_row.acting_user_id != row.acting_user_id
    {
        return None;
    }
    let space_owned_computer = {
        let Ok(state) = plane.state.read() else {
            tracing::warn!(
                target: "neha::process",
                session = %row.session_id,
                "could not read the Space state for a legacy wake lineage; keeping the wake unattended"
            );
            return None;
        };
        state
            .computers
            .get(&prev_row.computer_id)
            .is_some_and(|view| {
                view.kind == "hosted" || (view.kind == "local" && view.owner == row.acting_user_id)
            })
    };
    if !space_owned_computer {
        return None;
    }
    let prev_run_id = prev_row.origin_run_id?;
    let prev_loaded = load_legacy_ancestor(plane, prev_run_id).await?;
    if !run_in_wake_scope(&prev_loaded.run, row) {
        return None;
    }
    let prev_anchor_is_owner_user = if prev_row.origin_message_id == row.origin_message_id {
        anchor_is_owner_user
    } else {
        match plane
            .store
            .reader()
            .message_by_id(prev_row.origin_message_id)
            .await
        {
            Ok(Some(message))
                if message.chat == row.chat_id
                    && message.author == Author::User(row.acting_user_id)
                    && message.acting.is_none() =>
            {
                true
            }
            Ok(_) => return None,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    session = %row.session_id,
                    %error,
                    "could not read a legacy wake ancestor's anchor Message; keeping the wake unattended"
                );
                return None;
            }
        }
    };
    Some(LegacyRunStep {
        loaded: prev_loaded,
        anchor_message: prev_row.origin_message_id,
        anchor_is_owner_user: prev_anchor_is_owner_user,
    })
}

/// Resolves trust and external taint for a queued `ProcessEvent` wake.
///
/// A wake receives [`WakeTrust::Watched`] only when the background process runs
/// on a Space-owned Hosted or owner-owned Local Computer inside a solo owner
/// container, every referenced candidate Run (plus its 1-hop `subagent_parent`)
/// resolves cleanly within scope and is free of Watcher triggers and unverified
/// Automation identity, and every primary Run positively proves owner-watched
/// origin. Inherited external taint (from the process row or primary Run) rides
/// on [`WakeTrust::Watched::external_taint`] without demoting `OwnerWatched`.
/// Clean verified owner Schedule lineages keep [`WakeTrust::Schedule`]; tainted
/// Schedules, missing Runs, scope mismatches, handoffs, and any failure fail
/// closed to [`WakeTrust::Unattended`].
async fn resolve_wake_trust(
    plane: &PlaneHolder,
    row: &BackgroundProcessRow,
    anchor: Option<&neha_record::state::MessageView>,
    subagent_parent: Option<Id>,
    space_owned_computer: bool,
    solo_owner: bool,
) -> WakeTrust {
    if !space_owned_computer || !solo_owner {
        return WakeTrust::Unattended;
    }
    let mut explicit_ids = Vec::new();
    for id in [row.origin_run_id, subagent_parent].into_iter().flatten() {
        if !explicit_ids.contains(&id) {
            explicit_ids.push(id);
        }
    }
    let mut anchor_ids = Vec::new();
    if let Some(anchor) = anchor {
        for id in anchor.run.into_iter().chain(
            row.origin_run_id
                .is_none()
                .then_some(anchor.runs.as_slice())
                .into_iter()
                .flatten()
                .copied(),
        ) {
            if !anchor_ids.contains(&id) {
                anchor_ids.push(id);
            }
        }
    }
    let mut initial_ids = explicit_ids.clone();
    for &id in &anchor_ids {
        if !initial_ids.contains(&id) {
            initial_ids.push(id);
        }
    }
    if initial_ids.is_empty() {
        return WakeTrust::Unattended;
    }
    let mut runs = match load_runs_for_trust(plane, &initial_ids).await {
        Ok(runs) => runs,
        Err(error) => {
            tracing::warn!(
                target: "neha::process",
                session = %row.session_id,
                %error,
                "could not load a background wake's starting Run; keeping the wake unattended"
            );
            return WakeTrust::Unattended;
        }
    };
    if initial_ids.iter().any(|id| !runs.contains_key(id)) {
        return WakeTrust::Unattended;
    }
    for &id in &explicit_ids {
        let Some(loaded) = runs.get(&id) else {
            return WakeTrust::Unattended;
        };
        if loaded.run.chat != row.chat_id
            || loaded.run.bot != row.bot_id
            || loaded.run.acting != row.acting_user_id
        {
            return WakeTrust::Unattended;
        }
    }
    let mut inspected_bot_ids = explicit_ids.clone();
    for &id in &anchor_ids {
        let Some(loaded) = runs.get(&id) else {
            return WakeTrust::Unattended;
        };
        if loaded.run.chat != row.chat_id || loaded.run.acting != row.acting_user_id {
            return WakeTrust::Unattended;
        }
        if loaded.run.bot == row.bot_id && !inspected_bot_ids.contains(&id) {
            inspected_bot_ids.push(id);
        }
    }
    if row.origin_run_id.is_none() && inspected_bot_ids.is_empty() {
        return WakeTrust::Unattended;
    }
    // A Subagent never nests, so one parent hop keeps a Watcher's or
    // Schedule's derived background process honest and proves cold Subagent
    // lineage without restoring an unbounded walk.
    let mut parent_ids: Vec<Id> = Vec::new();
    for id in &inspected_bot_ids {
        if let Some(parent_id) = runs.get(id).and_then(|loaded| loaded.run.subagent_parent)
            && !runs.contains_key(&parent_id)
            && !parent_ids.contains(&parent_id)
        {
            parent_ids.push(parent_id);
        }
    }
    if !parent_ids.is_empty() {
        let parents = match load_runs_for_trust(plane, &parent_ids).await {
            Ok(parents) => parents,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    session = %row.session_id,
                    %error,
                    "could not load a background wake's parent Run; keeping the wake unattended"
                );
                return WakeTrust::Unattended;
            }
        };
        if parent_ids.iter().any(|id| !parents.contains_key(id)) {
            return WakeTrust::Unattended;
        }
        runs.extend(parents);
    }
    let mut all_bot_ids = inspected_bot_ids.clone();
    for id in &inspected_bot_ids {
        if let Some(parent_id) = runs.get(id).and_then(|loaded| loaded.run.subagent_parent) {
            let Some(parent) = runs.get(&parent_id) else {
                return WakeTrust::Unattended;
            };
            if parent.run.chat != row.chat_id
                || parent.run.bot != row.bot_id
                || parent.run.acting != row.acting_user_id
            {
                return WakeTrust::Unattended;
            }
            if !all_bot_ids.contains(&parent_id) {
                all_bot_ids.push(parent_id);
            }
        }
    }

    let primary_ids = if row.origin_run_id.is_some() {
        explicit_ids
    } else {
        inspected_bot_ids
    };
    let anchor_is_owner_user =
        anchor.is_some_and(|m| m.author == Author::User(row.acting_user_id) && m.acting.is_none());

    let (mut all_prove_watched, primary_schedule, legacy_process_candidates) = {
        let state = match plane.state.read() {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    session = %row.session_id,
                    %error,
                    "could not read the Space state for background wake trust; keeping the wake unattended"
                );
                return WakeTrust::Unattended;
            }
        };
        for id in &all_bot_ids {
            let Some(loaded) = runs.get(id) else {
                return WakeTrust::Unattended;
            };
            let run = &loaded.run;
            if neha_record::state::taint::watcher_trigger(run) {
                return WakeTrust::Unattended;
            }
            if has_automation_identity(run) && verified_owner_schedule(&state, run, row).is_none() {
                return WakeTrust::Unattended;
            }
        }
        let mut all_prove_watched = true;
        let mut primary_schedule: Option<Id> = None;
        let mut legacy_process_candidates: Vec<Id> = Vec::new();
        for id in &primary_ids {
            let Some(loaded) = runs.get(id) else {
                return WakeTrust::Unattended;
            };
            let schedule_id = verified_owner_schedule(&state, &loaded.run, row).or_else(|| {
                matches!(
                    loaded.run.origin,
                    RunOrigin::Subagent | RunOrigin::SubagentDelivery
                )
                .then_some(loaded.run.subagent_parent)
                .flatten()
                .and_then(|parent_id| runs.get(&parent_id))
                .and_then(|parent| verified_owner_schedule(&state, &parent.run, row))
            });
            if let Some(work_id) = schedule_id {
                if let Some(existing) = primary_schedule
                    && existing != work_id
                {
                    return WakeTrust::Unattended;
                }
                primary_schedule = Some(work_id);
                all_prove_watched = false;
            } else if !run_proves_watched(&state, loaded, &runs, row, anchor_is_owner_user, true) {
                let legacy_candidate = primary_schedule.is_none()
                    && loaded.run.origin == RunOrigin::ProcessEvent
                    && loaded.run.origin_automation.is_none()
                    && !neha_record::state::taint::watcher_trigger(&loaded.run)
                    && !has_automation_identity(&loaded.run);
                if !legacy_candidate {
                    return WakeTrust::Unattended;
                }
                if !legacy_process_candidates.contains(id) {
                    legacy_process_candidates.push(*id);
                }
                all_prove_watched = false;
            }
        }
        (
            all_prove_watched,
            primary_schedule,
            legacy_process_candidates,
        )
    };
    let legacy_self_healed = !legacy_process_candidates.is_empty();
    if legacy_self_healed {
        let mut owner_processes = LegacyOwnerProcesses::default();
        for id in &legacy_process_candidates {
            let Some(loaded) = runs.get(id) else {
                return WakeTrust::Unattended;
            };
            if !legacy_process_run_proves_watched(
                plane,
                row,
                &loaded.run,
                anchor_is_owner_user,
                &mut owner_processes,
            )
            .await
            {
                return WakeTrust::Unattended;
            }
        }
        if primary_schedule.is_none() {
            all_prove_watched = true;
        }
    }

    let mut external_taint = row.externally_tainted;
    if !external_taint {
        for id in &primary_ids {
            let Some(loaded) = runs.get(id) else {
                return WakeTrust::Unattended;
            };
            let run_tainted = if loaded.is_hot || !loaded.run.status.is_terminal() {
                neha_record::state::taint::run_external_tainted(
                    &plane.store,
                    &plane.state,
                    loaded.run.id,
                )
                .await
            } else {
                loaded.run.external_taint != Some(false)
            };
            if run_tainted {
                external_taint = true;
                break;
            }
        }
    }
    if legacy_self_healed {
        // A self-healed legacy lineage proves origin only; its external
        // cleanliness is unknown, so it stays conservatively externally
        // tainted for Auto review and Automation/Space-management gates.
        external_taint = true;
    }

    if all_prove_watched {
        WakeTrust::Watched { external_taint }
    } else if let Some(work_id) = primary_schedule {
        if external_taint {
            WakeTrust::Unattended
        } else {
            WakeTrust::Schedule(work_id)
        }
    } else {
        WakeTrust::Unattended
    }
}

/// Returns whether a loaded candidate Run positively proves owner-watched
/// origin trust.
fn run_proves_watched(
    state: &neha_record::state::State,
    loaded: &LoadedTrustRun,
    runs: &std::collections::HashMap<Id, LoadedTrustRun>,
    row: &BackgroundProcessRow,
    anchor_is_owner_user: bool,
    allow_parent_hop: bool,
) -> bool {
    let run = &loaded.run;
    match run.origin {
        RunOrigin::User => {
            if loaded.is_hot {
                state.attended_runs.contains(&run.id)
            } else {
                run.message == row.origin_message_id && anchor_is_owner_user
            }
        }
        RunOrigin::BoardTask => true,
        RunOrigin::ProcessEvent => {
            if loaded.is_hot {
                run.origin_attended
            } else {
                run.origin_automation.is_none()
                    && (neha_record::state::parse_process_wake_attended(
                        run.origin,
                        run.input.as_deref(),
                    ) || run.external_taint == Some(false))
            }
        }
        RunOrigin::Subagent => {
            if loaded.is_hot {
                run.origin_attended
            } else if allow_parent_hop {
                run.subagent_parent
                    .and_then(|parent_id| runs.get(&parent_id))
                    .is_some_and(|parent| {
                        run_proves_watched(state, parent, runs, row, anchor_is_owner_user, false)
                    })
            } else {
                false
            }
        }
        RunOrigin::SubagentDelivery => {
            if loaded.is_hot {
                run.origin_attended
            } else if let Some(parent_id) = run.subagent_parent {
                allow_parent_hop
                    && runs.get(&parent_id).is_some_and(|parent| {
                        run_proves_watched(state, parent, runs, row, anchor_is_owner_user, false)
                    })
            } else {
                run.origin_automation.is_none()
                    && run.message == row.origin_message_id
                    && anchor_is_owner_user
            }
        }
        RunOrigin::Automation => false,
    }
}

/// A failed trust lookup keeps the wake unattended.
#[derive(Debug)]
enum WakeTrustLoadError {
    StateLock,
    Store(neha_record::store::StoreError),
}

impl std::fmt::Display for WakeTrustLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StateLock => f.write_str("the Space state is locked"),
            Self::Store(error) => error.fmt(f),
        }
    }
}

/// Loads up to the fixed set of trust candidates from Hot state or one cold
/// projection batch. A state-lock or store failure is an error, never an empty
/// answer.
async fn load_runs_for_trust(
    plane: &PlaneHolder,
    run_ids: &[Id],
) -> Result<std::collections::HashMap<Id, LoadedTrustRun>, WakeTrustLoadError> {
    let mut runs = std::collections::HashMap::new();
    let mut missing = Vec::new();
    {
        let state = plane
            .state
            .read()
            .map_err(|_| WakeTrustLoadError::StateLock)?;
        for run_id in run_ids {
            if let Some(run) = state.runs.get(run_id) {
                runs.insert(
                    *run_id,
                    LoadedTrustRun {
                        run: run.clone(),
                        is_hot: true,
                    },
                );
            } else if !missing.contains(run_id) {
                missing.push(*run_id);
            }
        }
    }
    if !missing.is_empty() {
        let batch = plane
            .store
            .reader()
            .runs_by_ids(&missing)
            .await
            .map_err(WakeTrustLoadError::Store)?;
        for snapshot in batch.runs {
            if missing.contains(&snapshot.run.id) {
                runs.insert(
                    snapshot.run.id,
                    LoadedTrustRun {
                        run: snapshot.run,
                        is_hot: false,
                    },
                );
            }
        }
    }
    Ok(runs)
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
            // A captured, scrubbed coding-agent turn is the refined answer the
            // Bot should read; raw NDJSON output stays the fallback for turns
            // with no natural-language replies.
            let conversation = row
                .conversation_snapshot
                .as_deref()
                .and_then(decode_snapshot)
                .and_then(|mut turn| {
                    let kind = crate::process_events::coding_agent_kind(row)?;
                    sanitize_turn_prompt(kind, &mut turn, &row.command_summary);
                    turn.replies
                        .iter()
                        .any(|reply| !reply.trim().is_empty())
                        .then_some(turn)
                });
            let has_conversation = conversation.is_some();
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
                if (has_final_output(snapshot.as_deref()) || has_conversation) && scrubber.is_some()
                {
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
            } else if row.agent_tool.is_some() {
                if conversation.is_some() {
                    text.push_str(
                        "Tell the User only what they need to know; answer NO_REPLY when there \
                         is nothing to say.\n",
                    );
                } else {
                    text.push_str(
                        "Use process_read with view: \"conversation\" to read the coding \
                         session's reply (or view: \"stream\" for raw output). Tell the User \
                         only what they need to know; answer NO_REPLY when there is nothing to \
                         say.\n",
                    );
                }
            } else {
                text.push_str(
                    "Its output is kept, so process_read continues from where you last read. \
                     Tell the User only what they need to know; answer NO_REPLY when there is \
                     nothing to say.\n",
                );
            }
            if let Some(turn) = conversation.as_ref() {
                append_conversation(&mut text, turn, row, scrubber, can_read);
            } else {
                append_snapshot(&mut text, snapshot.as_deref(), scrubber, can_read);
            }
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
            let is_coding = row.agent_tool.is_some();
            if is_coding {
                text.push_str(
                    ".\nIt may be waiting for input, finished a step, or still be \
                     working. Use process_read with view: \"conversation\" to check the \
                     coding session's progress instead of paging the raw stream.\n",
                );
            } else {
                text.push_str(
                    ".\nIt may be waiting for input, finished a step, or still be \
                     working. Its output is kept, so process_read continues from \
                     where you last read.\n",
                );
            }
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
                if is_coding {
                    text.push_str(
                        " Use process_list and process_read (view: \"conversation\") when you \
                         need its progress; if it needs an answer now, use process_write.\n",
                    );
                } else {
                    text.push_str(
                        " Use process_list and process_read when you need its output; if it needs \
                         an answer now, use process_write.\n",
                    );
                }
            } else if is_coding {
                text.push_str(
                    "If it needs an answer, use process_write. If it is still working, renew \
                     the silence wake with process_read (view: \"conversation\") or \
                     process_write; answer NO_REPLY when there is nothing to tell the User.\n",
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
        if row.agent_tool.is_some() {
            text.push_str(
                "\nYou have used all automatic wakeups for this process. No further silence \
                 wake will fire, and a new watch will be refused, until the User writes again. \
                 Use process_list and process_read (view: \"conversation\") when you need its \
                 reply.\n",
            );
        } else {
            text.push_str(
                "\nYou have used all automatic wakeups for this process. No further silence \
                 wake will fire, and a new watch will be refused, until the User writes again. \
                 Use process_list and process_read when you need its output.\n",
            );
        }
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

/// Appends the refined natural-language turn a coding agent produced.
///
/// The turn is sanitized, scrubbed with the same rules as a raw snapshot, and
/// held to [`MAX_WAKE_SNAPSHOT_BYTES`]. When the redaction rules cannot be
/// verified, the whole turn is withheld instead of showing partial text.
fn append_conversation(
    text: &mut String,
    turn: &CodingConversationTurn,
    row: &BackgroundProcessRow,
    scrubber: Option<&crate::run::redaction::Scrubbed>,
    can_read: bool,
) {
    let Some(scrubber) = scrubber else {
        text.push_str(
            "\nIts output is withheld because this Space cannot verify its redaction rules.\n",
        );
        return;
    };
    let turn = fit_turn(scrub_turn(turn, scrubber));
    let session_id = turn
        .agent_session_id
        .clone()
        .or_else(|| {
            row.agent_session_id
                .as_deref()
                .map(|session_id| scrubber.text(session_id))
        })
        .filter(|session_id| is_safe_session_id(session_id));
    let mut section = String::new();
    if let Some(session_id) = session_id {
        section.push_str(&format!("Coding agent session: {session_id}\n"));
    }
    section.push_str(&format!("Status: {}\n", status_word(turn.status)));
    if let Some(error) = turn
        .error
        .as_deref()
        .filter(|error| !error.trim().is_empty())
    {
        section.push_str(&format!("Error: {error}\n"));
    }
    section.push_str("Reply:\n");
    section.push_str(&turn.replies.join("\n\n"));
    if turn.truncated {
        section.push_str("\n[conversation truncated]");
    }
    let trimmed = floor_char_boundary(&section, MAX_WAKE_SNAPSHOT_BYTES);
    text.push('\n');
    text.push_str(&section[..trimmed]);
    if trimmed < section.len() {
        if can_read {
            text.push_str(
                "\n[reply truncated; read the rest with process_read view: \"conversation\"]\n",
            );
        } else {
            text.push_str("\n[reply truncated]\n");
        }
    } else if !section.ends_with('\n') {
        text.push('\n');
    }
}

/// The stable word a wake uses for one terminal turn status.
fn status_word(status: CodingTurnStatus) -> &'static str {
    match status {
        CodingTurnStatus::Running => "running",
        CodingTurnStatus::Completed => "completed",
        CodingTurnStatus::Failed => "failed",
        CodingTurnStatus::Stopped => "stopped",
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
        ENDED_WAKE_TAG, EndStage, MAX_PROCESS_AUTO_WAKES, MAX_WAKE_SNAPSHOT_BYTES,
        RECONCILED_WAKE_TAG, WakeKind, append_snapshot, floor_char_boundary,
        legacy_wake_candidate_tags, parse_wake_command_fingerprint, wake_command,
        wake_computer_refusal, wake_text,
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

    /// A captured coding-agent turn reaches the wake as the session id and
    /// scrubbed natural-language reply, never the raw NDJSON tail.
    #[test]
    fn an_exit_wake_prefers_the_captured_conversation_over_raw_output() {
        let mut row = row();
        row.agent_tool = Some("codex".to_owned());
        row.conversation_snapshot = Some(
            serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
                agent_session_id: Some("sess-7".to_owned()),
                prompt: Some("$(cat $WS/brief.txt)".to_owned()),
                replies: vec![
                    "All tests passed with vault-value".to_owned(),
                    "Final summary".to_owned(),
                ],
                status: neha::coding_conversation::CodingTurnStatus::Failed,
                error: Some("exit 2 after vault-value".to_owned()),
                ..neha::coding_conversation::CodingConversationTurn::default()
            })
            .unwrap(),
        );
        let scrubber = Scrubbed::new(Some("bot-token-value"), &["vault-value".to_owned()]);
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: Some(2),
                signal: None,
                stop_reason: None,
                snapshot: Some("{\"type\":\"result\",\"huge\":\"RAW-NDJSON-TAIL\"}\n"),
                stage: EndStage::Confirmed,
            },
            Some(&scrubber),
        );
        assert!(text.contains("Coding agent session: sess-7"), "{text}");
        assert!(text.contains("Status: failed"), "{text}");
        assert!(text.contains("Error: exit 2 after [redacted]"), "{text}");
        assert!(
            text.contains("Reply:\nAll tests passed with [redacted]"),
            "{text}"
        );
        assert!(text.contains("Final summary"), "{text}");
        assert!(!text.contains("vault-value"), "{text}");
        assert!(!text.contains("RAW-NDJSON-TAIL"), "{text}");
        assert!(!text.contains("Last output:"), "{text}");
        assert!(!text.contains("$(cat"), "{text}");
    }

    /// A turn with no replies falls back to the raw output snapshot unchanged.
    #[test]
    fn an_exit_wake_falls_back_to_the_raw_snapshot_without_replies() {
        let mut row = row();
        row.agent_tool = Some("codex".to_owned());
        row.conversation_snapshot = Some(
            serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
                agent_session_id: Some("sess-7".to_owned()),
                prompt: Some("fix the build".to_owned()),
                status: neha::coding_conversation::CodingTurnStatus::Completed,
                ..neha::coding_conversation::CodingConversationTurn::default()
            })
            .unwrap(),
        );
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("plain raw output tail\n"),
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            text.contains("Last output:\nplain raw output tail"),
            "{text}"
        );
        assert!(!text.contains("Reply:"), "{text}");
        assert!(!text.contains("Coding agent session:"), "{text}");
    }

    #[test]
    fn a_conversation_wake_without_verifiable_redaction_withholds_its_text() {
        let mut row = row();
        row.agent_tool = Some("codex".to_owned());
        row.conversation_snapshot = Some(
            serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
                agent_session_id: Some("sess-7".to_owned()),
                replies: vec!["secret reply".to_owned()],
                status: neha::coding_conversation::CodingTurnStatus::Completed,
                ..neha::coding_conversation::CodingConversationTurn::default()
            })
            .unwrap(),
        );
        let text = wake_text(
            &row,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("secret raw\n"),
                stage: EndStage::Confirmed,
            },
            None,
        );
        assert!(text.contains("withheld"), "{text}");
        assert!(!text.contains("secret reply"), "{text}");
        assert!(!text.contains("secret raw"), "{text}");
    }

    #[test]
    fn a_long_conversation_reply_is_bounded_and_marked_truncated() {
        let mut row = row();
        row.agent_tool = Some("codex".to_owned());
        let huge = "é".repeat(MAX_WAKE_SNAPSHOT_BYTES + 200);
        row.conversation_snapshot = Some(
            serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
                agent_session_id: Some("sess-7".to_owned()),
                replies: vec![huge],
                status: neha::coding_conversation::CodingTurnStatus::Completed,
                ..neha::coding_conversation::CodingConversationTurn::default()
            })
            .unwrap(),
        );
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
        assert!(text.contains("truncated"), "{text}");
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
        assert!(
            text.len() <= MAX_WAKE_SNAPSHOT_BYTES + 1024,
            "wake text grew past its snapshot budget: {} bytes",
            text.len()
        );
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
    fn wake_fingerprints_parse_their_exact_computer_session_and_tag() {
        let computer = Id::new();
        let (_, fingerprint) = wake_command(computer, "process-1", "ended");
        assert_eq!(
            parse_wake_command_fingerprint(&fingerprint),
            Some((computer, "process-1", "ended"))
        );
        // A session id may itself contain ':'; the first separator ends the
        // Computer id and the last separator before the tag keeps it whole.
        let (_, colon_fingerprint) = wake_command(computer, "a:b:c", "watch-12");
        assert_eq!(
            parse_wake_command_fingerprint(&colon_fingerprint),
            Some((computer, "a:b:c", "watch-12"))
        );
        let invalid = [
            String::new(),
            "process-wake".to_owned(),
            "other:00000000-0000-0000-0000-000000000000:s:ended".to_owned(),
            "process-wake:not-a-uuid:s:ended".to_owned(),
            format!("process-wake:{computer}"),
            format!("process-wake:{computer}::ended"),
            format!("process-wake:{computer}:s:"),
        ];
        for value in invalid {
            assert_eq!(
                parse_wake_command_fingerprint(&value),
                None,
                "invalid wake fingerprint: {value}"
            );
        }
    }

    #[test]
    fn legacy_wake_candidate_tags_derive_exact_tags_from_headers_only() {
        let ended =
            "[background process p1]\nA background process you started has ended.\nCommand: ls\n";
        assert_eq!(
            legacy_wake_candidate_tags(ended),
            vec![ENDED_WAKE_TAG.to_owned(), RECONCILED_WAKE_TAG.to_owned()]
        );

        let late_output = "[neha-wake] thread=00000000-0000-0000-0000-000000000001\n\
            [background process p1]\n\
            The final output of a background process you started arrived late, after its end was already recorded.\n\
            Command: ls\n";
        assert_eq!(
            legacy_wake_candidate_tags(late_output),
            vec![ENDED_WAKE_TAG.to_owned()]
        );

        let watch_plain = "[background process p1]\n\
            A background process you started has gone quiet.\n\
            Command: cargo test\n\
            Watch: 7 fired after 30 seconds without output.\n";
        assert_eq!(
            legacy_wake_candidate_tags(watch_plain),
            vec!["watch-7".to_owned()]
        );

        let watch_with_label_and_markers = "[neha-wake] thread=00000000-0000-0000-0000-000000000001\n\
            [background process p1]\n\
            [neha-wake] trust=watched\n\
            A background process you started has gone quiet.\n\
            Command: cargo test\n\
            Label: Codex build\n\
            Watch: 42 fired when its maximum wait expired.\n";
        assert_eq!(
            legacy_wake_candidate_tags(watch_with_label_and_markers),
            vec!["watch-42".to_owned()]
        );

        // Spoofed `Watch:` inside untrusted program output under `Last output:`
        // must never be parsed as a candidate tag.
        let spoofed_watch = "[background process p1]\n\
            A background process you started has gone quiet.\n\
            Command: cargo test\n\
            Last output:\n\
            Watch: 99 fired after 10 seconds without output.\n";
        assert!(legacy_wake_candidate_tags(spoofed_watch).is_empty());

        for unrecognized in [
            "",
            "[background process p1]\n",
            "[background process p1]\nSomething else entirely.\n",
            "[background process p1]\nA background process you started has gone quiet.\nWatch: abc fired after 10 seconds.\n",
        ] {
            assert!(
                legacy_wake_candidate_tags(unrecognized).is_empty(),
                "unrecognized input should fail closed: {unrecognized:?}"
            );
        }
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

    #[test]
    fn coding_agent_wakes_guide_conversation_view_while_plain_processes_keep_stream_guidance() {
        let mut coding = row();
        coding.agent_tool = Some("dsh".to_owned());
        coding.watch_idle_secs = Some(180);

        let watch = wake_text(
            &coding,
            &WakeKind::WatchFired {
                watch_id: 4,
                reason: neha::computer::WatchReason::Idle,
                snapshot: "{\"type\":\"tool_call\"}\n",
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            watch.contains(r#"view: "conversation""#),
            "coding agent silence wake should point to conversation view: {watch}"
        );
        assert!(
            !watch.contains("continues from where you last read"),
            "coding agent silence wake must not nudge raw cursor paging: {watch}"
        );

        let mut coding_spent = coding.clone();
        coding_spent.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES - 1;
        let spent_watch = wake_text(
            &coding_spent,
            &WakeKind::WatchFired {
                watch_id: 5,
                reason: neha::computer::WatchReason::Timeout,
                snapshot: "{\"type\":\"tool_call\"}\n",
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            spent_watch.contains(r#"process_read (view: "conversation")"#),
            "budget-spent coding agent wake should still point to conversation view: {spent_watch}"
        );

        let ended_without_turn = wake_text(
            &coding,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("{\"type\":\"result\"}\n"),
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            ended_without_turn.contains(r#"view: "conversation""#),
            "coding agent exit wake without inline conversation should point to conversation view: {ended_without_turn}"
        );

        let mut coding_with_turn = coding.clone();
        coding_with_turn.conversation_snapshot = Some(
            serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
                agent_session_id: Some("sess-9".to_owned()),
                replies: vec!["All checks passed.".to_owned()],
                ..Default::default()
            })
            .unwrap(),
        );
        let ended_with_turn = wake_text(
            &coding_with_turn,
            &WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("{\"type\":\"result\"}\n"),
                stage: EndStage::Confirmed,
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            !ended_with_turn.contains("continues from where you last read"),
            "coding agent exit wake with inline conversation must not nudge raw cursor paging: {ended_with_turn}"
        );
        assert!(
            ended_with_turn.contains("All checks passed."),
            "inline conversation reply must still be rendered: {ended_with_turn}"
        );

        let plain = wake_text(
            &row(),
            &WakeKind::WatchFired {
                watch_id: 4,
                reason: neha::computer::WatchReason::Idle,
                snapshot: "compiling...\n",
            },
            Some(&Scrubbed::empty()),
        );
        assert!(
            plain.contains("continues from where you last read"),
            "non-coding background process keeps stream guidance: {plain}"
        );
        assert!(
            !plain.contains(r#"view: "conversation""#),
            "non-coding background process must not mention conversation view: {plain}"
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
