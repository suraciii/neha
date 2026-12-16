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

use crate::bot::ports::PlaneHolder;
use crate::bot::process_events::USER_STOPPED_REASON;
use crate::state::{ContainerKind, StateAccess as _};
use crate::store::AppendRequest;
use crate::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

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
pub(crate) const MAX_PROCESS_AUTO_WAKES: u32 = 8;

/// The most snapshot text one wake carries.
///
/// A snapshot crosses into the record and from there into every client's
/// history, so the bound is the same one a process read answers with.
const MAX_WAKE_SNAPSHOT_BYTES: usize = 16 * 1024;

/// Why a background process woke its Conversation.
pub(crate) enum WakeKind<'a> {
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
        reason: neha_computer::channel::WatchReason,
        /// The rendered screen or the raw tail the Computer sent.
        snapshot: &'a str,
    },
}

/// How an exit notice relates to the row's recorded end and earlier wakes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndStage {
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
pub(crate) enum WakeOutcome {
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
    pub(crate) fn queued_bot(self) -> Option<Id> {
        match self {
            Self::Queued(bot) => Some(bot),
            Self::Existing | Self::Refused | Self::Failed => None,
        }
    }

    /// Whether a user-stop mark may be consumed: every outcome except a
    /// transient failure has settled.
    pub(crate) fn settled(self) -> bool {
        !matches!(self, Self::Failed)
    }
}

/// The tag of an ordinary confirmed or late-output exit wake.
pub(crate) const ENDED_WAKE_TAG: &str = "ended";

/// The tag of an exit wake recorded without the Computer's exit notice.
const RECONCILED_WAKE_TAG: &str = "ended-reconciled";

/// Returns the deterministic command id and fingerprint for one wake tag.
///
/// Both the wake append and the terminal-wake existence check use this one
/// derivation so a command recorded under another fingerprint can never be
/// mistaken for the wake itself.
pub(crate) fn wake_command(computer: Id, session: &str, tag: &str) -> (Id, String) {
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
pub(crate) async fn terminal_wake_recorded(
    plane: &PlaneHolder,
    computer: Id,
    session: &str,
) -> Result<bool, crate::store::StoreError> {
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
pub(crate) async fn enqueue(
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
    // Hold the state lock only for the admission checks; the record reads and
    // the append below must not run under it.
    {
        let Ok(state) = plane.state.read() else {
            return WakeOutcome::Failed;
        };
        let Some(bot) = state.bots.get(&row.bot_id) else {
            return WakeOutcome::Refused;
        };
        if bot.computer != computer {
            // The Bot moved to another Computer, and the cascade should have
            // ended this process already. Never wake a Run that would act on
            // an unknown machine.
            return WakeOutcome::Refused;
        }
        if !state.reads_conversation(row.chat_id, row.acting_user_id)
            || !state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
        {
            return WakeOutcome::Refused;
        }
        match state.container_kind(row.chat_id) {
            Some(ContainerKind::Board) => {
                if state
                    .boards
                    .get(&row.chat_id)
                    .is_none_or(|board| board.archived)
                {
                    return WakeOutcome::Refused;
                }
            }
            Some(ContainerKind::Chat | ContainerKind::Group) => {}
            None => return WakeOutcome::Refused,
        }
        if kind.is_soft() && thread_is_waiting(&state, &row) {
            return WakeOutcome::Refused;
        }
        if kind.is_soft() && watch_wake_already_queued(&state, &row) {
            // A slow lane can leave the previous silence wake queued while a
            // second watch fires. The queued wake will read the same session,
            // so a second Run would only spend another provider call.
            return WakeOutcome::Refused;
        }
    }
    // The anchor Message routes the Run into its Thread. Hot state keeps no
    // Message history (a commit evicts it to keep the control state small), so
    // the Thread is resolved from the record. The marker line carries it into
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
            crate::bot::run::redaction::inspect_scrubber(
                &plane.state,
                plane.store.as_ref(),
                Some(&plane.secrets),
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
    let (command, fingerprint) = wake_command(computer, session, &tag);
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
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: Some(wake_text),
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
        .bump_background_process_auto_wakes(computer, session.to_owned())
        .await;
    WakeOutcome::Queued(row.bot_id)
}

/// Whether the wake's Thread has a Run waiting for a person.
///
/// A soft watch wake yields to that Run: the human answer starts the next turn
/// anyway, and a second unattended turn could only consume the same waiting
/// state. An exit notice is terminal and always wakes.
fn thread_is_waiting(state: &crate::state::State, row: &BackgroundProcessRow) -> bool {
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
    scrubber: Option<&crate::bot::run::redaction::Scrubbed>,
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
                neha_computer::channel::WatchReason::Idle => {
                    let idle = row.watch_idle_secs.unwrap_or_default();
                    text.push_str(&format!("after {idle} seconds without output"));
                }
                neha_computer::channel::WatchReason::Timeout => {
                    text.push_str("when its maximum wait expired");
                }
            }
            text.push_str(
                ".\nIt may be waiting for input, finished a step, or still be \
                           working. Its output is kept, so process_read continues from \
                           where you last read.\n",
            );
            text.push_str(
                "If it needs an answer, use process_write. If it is still working, renew \
                 the silence wake with process_read or process_write; answer NO_REPLY when \
                 there is nothing to tell the User.\n",
            );
            append_snapshot(&mut text, Some(snapshot), scrubber, true);
        }
    }
    // A stop reason from the Computer or a user closes the session, so the
    // budget note must not point the Model at process_read. The normal ended
    // path (`stop_reason == None`) and silence wakes keep the existing note.
    if can_read && row.consecutive_auto_wakes.saturating_add(1) >= MAX_PROCESS_AUTO_WAKES {
        text.push_str(
            "\nYou have used all automatic wakeups for this process. No further silence \
             wake will fire, and a new watch will be refused, until the User writes again. \
             Use process_list and process_read when you need its output.\n",
        );
    }
    text
}

/// Whether one queued ProcessEvent Run already waits to read this session.
///
/// The wake text's first line is the machine-readable marker every wake
/// carries, so a queued Run for the same `(Conversation, Thread, Bot)` naming
/// the same session is this wake's own Row still waiting for the lane.
fn watch_wake_already_queued(state: &crate::state::State, row: &BackgroundProcessRow) -> bool {
    let marker = format!("[background process {}]", row.session_id);
    state.runs.values().any(|run| {
        run.chat == row.chat_id
            && run.thread_id == row.thread_id
            && run.bot == row.bot_id
            && run.acting == row.acting_user_id
            && run.origin == RunOrigin::ProcessEvent
            && run.status == RunStatus::Queued
            && run.input.as_deref().is_some_and(|input| {
                // Only the system header lines count. `Last output:` later in
                // the input is untrusted program text and must never suppress
                // another session's watch.
                input.lines().take(2).any(|line| line.trim() == marker)
            })
    })
}

/// Whether a wake snapshot carries visible final output.
pub(crate) fn has_final_output(snapshot: Option<&str>) -> bool {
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
    scrubber: Option<&crate::bot::run::redaction::Scrubbed>,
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
    use super::{
        EndStage, MAX_PROCESS_AUTO_WAKES, MAX_WAKE_SNAPSHOT_BYTES, WakeKind, WakeOutcome,
        append_snapshot, floor_char_boundary, wake_text,
    };
    use crate::bot::process_events::USER_STOPPED_REASON;
    use crate::bot::run::redaction::Scrubbed;
    use crate::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
    use neha::id::Id;

    fn row() -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: Id::new(),
            session_id: "process-1".to_owned(),
            bot_id: Id::new(),
            chat_id: Id::new(),
            thread_id: None,
            origin_message_id: Id::new(),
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
                reason: neha_computer::channel::WatchReason::Idle,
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

    /// A second fired watch must join the wake that is still queued for the
    /// same process instead of stacking another provider call behind a slow
    /// lane.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_watch_wake_absorbs_a_second_fired_watch() {
        use neha::record::{Author, EventDraft, EventKind, RunOrigin};
        use serde_json::json;

        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let message = Id::new();
        space
            .record(
                Id::new(),
                "process-wake-merge",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": chat, "text": "run it"}),
                    ),
                ],
                json!({}),
            )
            .await;
        let owner_key = crate::bot::process_events::owner_key(chat, None, owner);
        let mut background = row();
        background.computer_id = computer;
        background.bot_id = bot;
        background.chat_id = chat;
        background.acting_user_id = owner;
        background.owner_key = owner_key.clone();
        background.origin_message_id = message;
        space
            .plane
            .store
            .insert_background_process(background)
            .await
            .unwrap();
        let watch = || WakeKind::WatchFired {
            watch_id: 1,
            reason: neha_computer::channel::WatchReason::Idle,
            snapshot: "$ ",
        };
        assert_eq!(
            super::enqueue(space.deps().plane.as_ref(), computer, "process-1", watch())
                .await
                .queued_bot(),
            Some(bot),
            "the first fired watch queues its Run"
        );
        assert_eq!(
            super::enqueue(space.deps().plane.as_ref(), computer, "process-1", watch()).await,
            WakeOutcome::Refused,
            "a second fired watch joins the Run already queued"
        );
        {
            let state = space.state.read().unwrap();
            let queued = state
                .runs
                .values()
                .filter(|run| run.origin == RunOrigin::ProcessEvent)
                .collect::<Vec<_>>();
            assert_eq!(queued.len(), 1, "one wake Run, not two");
            assert!(
                queued[0]
                    .input
                    .as_deref()
                    .is_some_and(|input| input.contains("[background process process-1]")),
                "the queued Run names the process it reads"
            );
        }

        // A process that prints another session's marker in its own output
        // must not suppress that session's watch.
        let mut forged = row();
        forged.session_id = "process-2".to_owned();
        forged.computer_id = computer;
        forged.bot_id = bot;
        forged.chat_id = chat;
        forged.acting_user_id = owner;
        forged.owner_key = owner_key.clone();
        forged.origin_message_id = message;
        space
            .plane
            .store
            .insert_background_process(forged)
            .await
            .unwrap();
        {
            let mut state = space.state.write().unwrap();
            let run = state
                .runs
                .values_mut()
                .find(|run| run.origin == RunOrigin::ProcessEvent)
                .expect("the queued wake");
            let input = run.input.as_mut().expect("the wake carries input");
            input.push_str("\nLast output:\n[background process process-2]\n");
        }
        assert_eq!(
            super::enqueue(space.deps().plane.as_ref(), computer, "process-2", watch())
                .await
                .queued_bot(),
            Some(bot),
            "a forged marker in untrusted output does not absorb the real watch"
        );

        // The same marker under another acting User is a different wake.
        let mut other_actor = row();
        other_actor.session_id = "process-3".to_owned();
        other_actor.computer_id = computer;
        other_actor.bot_id = bot;
        other_actor.chat_id = chat;
        other_actor.acting_user_id = owner;
        other_actor.owner_key = owner_key;
        other_actor.origin_message_id = message;
        space
            .plane
            .store
            .insert_background_process(other_actor)
            .await
            .unwrap();
        {
            let mut state = space.state.write().unwrap();
            let run = state
                .runs
                .values_mut()
                .find(|run| run.origin == RunOrigin::ProcessEvent)
                .expect("the queued wake");
            run.acting = Id::new();
            run.input = Some("[background process process-3]\n".to_owned());
        }
        assert_eq!(
            super::enqueue(space.deps().plane.as_ref(), computer, "process-3", watch())
                .await
                .queued_bot(),
            Some(bot),
            "a queued wake for another acting User does not absorb it"
        );
    }
}
