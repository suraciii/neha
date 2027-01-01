//! Managed process sessions: Vault delivery, background starts, the
//! withheld tail, and process result scrubbing.

use super::*;
use neha_bot::run::wall_clock_final_margin;

/// How many running background processes one member who does not own a shared
/// Computer may keep on it, across all Conversations and Bots.
pub(crate) const MAX_SHARED_USER_BACKGROUND_PER_COMPUTER: usize = 8;

/// How long a drain's zero-wait read may wait for its Computer before the
/// drain gives up so the Space can reach its safe point.
const DRAIN_PROCESS_READ_GRACE: Duration = Duration::from_secs(2);

/// Why a blocking `process_read` was released before its wait elapsed.
enum ReadPreempt {
    Drain,
    Steer,
}

/// The refusal when a member who does not own a shared Computer reaches
/// [`MAX_SHARED_USER_BACKGROUND_PER_COMPUTER`].
fn shared_user_background_refusal(stoppable_here: usize) -> String {
    let limit = MAX_SHARED_USER_BACKGROUND_PER_COMPUTER;
    if stoppable_here > 0 {
        format!(
            "You already have {limit}/{limit} running background processes on this shared Computer ({stoppable_here} in this conversation). Starts are not queued. Do not sleep or poll; stop one here with process_stop, or call schedule_wake to retry later."
        )
    } else {
        format!(
            "You already have {limit}/{limit} running background processes on this shared Computer (none in this conversation, so process_stop here cannot free one). Starts are not queued. Do not sleep, poll, or bypass with '&'/'nohup'/'setsid'; call schedule_wake to retry later, or stop one of your processes in Activity -> Background processes."
        )
    }
}

#[cfg(feature = "test-support")]
static PROCESS_DISPATCH_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause before the next process frame leaves.
#[cfg(feature = "test-support")]
pub(crate) fn pause_process_dispatch_for_test(run: Id) -> neha_record::pause::PauseGuard<Id> {
    PROCESS_DISPATCH_PAUSES.arm(run)
}

/// Waits before one process frame leaves, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_process_dispatch(run: Id) {
    PROCESS_DISPATCH_PAUSES.hit(&run).await;
}

/// No pause outside a test build.
#[cfg(not(feature = "test-support"))]
async fn pause_process_dispatch(_run: Id) {}

/// The Conversation identity one background process belongs to.
///
/// The tuple is written to the durable row once and then revalidated on every
/// read, write, stop, and wake: a member who left, a Board that was archived,
/// or a Thread that moved closes the process instead of letting a stale Run
/// reach it.
pub(super) struct BackgroundStart {
    /// The Space-derived ownership key; never model input.
    pub(super) owner_key: String,
    /// The Conversation the process belongs to.
    pub(super) chat: Id,
    /// The Group Thread it belongs to, when its Conversation is a Group.
    pub(super) thread: Option<Id>,
    /// The Message whose Run started it, the anchor a wake is routed through.
    pub(super) origin_message: Id,
    /// The Run that started it, for causal wake-trust tracing.
    pub(super) origin_run: Id,
    /// The User whose access authorized the start.
    pub(super) acting: Id,
    /// Whether it runs on a Hosted Computer that bills by wake time.
    pub(super) hosted: bool,
}

/// Clears any blocking wait on a `ProcessCall::Read` so it returns whatever
/// output is already buffered immediately.
fn zero_process_read_wait(call: &mut neha_computer::ProcessCall) {
    if let neha_computer::ProcessCall::Read {
        wait_ms,
        wait_for_exit,
        ..
    } = call
    {
        *wait_ms = 0;
        *wait_for_exit = false;
    }
}

pub(super) fn clamp_background_process_read_wait(wait_ms: &mut u64) {
    *wait_ms = (*wait_ms).min(neha_loop::tools::MAX_BACKGROUND_PROCESS_WAIT_MS);
}

/// Returns the milliseconds left before a Run's final wrap-up window opens.
fn remaining_to_wrap_up_ms(
    deadline: neha::time::Timestamp,
    started_at: neha::time::Timestamp,
    now: neha::time::Timestamp,
) -> Option<u64> {
    let total_micros = deadline
        .as_microseconds()
        .checked_sub(started_at.as_microseconds())?;
    let total_micros = u64::try_from(total_micros).ok()?;
    let margin = wall_clock_final_margin(std::time::Duration::from_micros(total_micros));
    let margin_micros = i64::try_from(margin.as_micros()).ok()?;
    let wrap_up_at = deadline.as_microseconds().saturating_sub(margin_micros);
    let remaining_micros = wrap_up_at.saturating_sub(now.as_microseconds());
    Some(u64::try_from(remaining_micros).map_or(0, |micros| micros / 1_000))
}

/// Caps a Run-bound foreground `process_read` wait so it returns before the
/// Run's final wrap-up window opens.
pub(super) fn clamp_run_process_read_wait(
    state: neha_record::state::StateRef<'_>,
    run_id: Id,
    now: neha::time::Timestamp,
    wait_ms: &mut u64,
) {
    let Ok(state) = state.read() else {
        return;
    };
    let Some(run) = state.runs.get(&run_id) else {
        return;
    };
    let (Some(deadline), Some(started_at)) = (run.budget_deadline, run.started_at) else {
        return;
    };
    if let Some(remaining) = remaining_to_wrap_up_ms(deadline, started_at, now) {
        *wait_ms = (*wait_ms).min(remaining);
    }
}

/// Returns the session one managed process call addresses, when it names one.
fn process_call_session(call: &neha_computer::ProcessCall) -> Option<&str> {
    match call {
        neha_computer::ProcessCall::Read { session, .. }
        | neha_computer::ProcessCall::Write { session, .. }
        | neha_computer::ProcessCall::Stop { session } => Some(session),
        neha_computer::ProcessCall::Start { .. } | neha_computer::ProcessCall::List => None,
    }
}

/// Returns the one-shot watch one call arms or spends, if it names it.
fn process_call_watch(call: &neha_computer::ProcessCall) -> Option<u32> {
    match call {
        neha_computer::ProcessCall::Start {
            watch_idle_secs, ..
        }
        | neha_computer::ProcessCall::Read {
            watch_idle_secs, ..
        }
        | neha_computer::ProcessCall::Write {
            watch_idle_secs, ..
        } => *watch_idle_secs,
        neha_computer::ProcessCall::Stop { .. } | neha_computer::ProcessCall::List => None,
    }
}

/// Turns one manager answer into the tool result the loop records.
fn managed_reply(result: Result<neha_computer::ProcessReply, String>) -> ActionResult {
    match result {
        Ok(reply) => match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session's answer: {error}"))
            }
        },
        Err(message) => ActionResult::failed(message),
    }
}

/// Builds the coding-agent context one started session keeps in memory.
fn session_agent_context(
    command: &str,
    scrubber: &neha_bot::run::redaction::Scrubbed,
) -> Option<neha_bot::process_sessions::SessionAgentContext> {
    let kind = neha::coding_conversation::detect_coding_agent_command(command)?;
    let agent_session_id =
        neha::coding_conversation::extract_session_id_from_command(kind, command)
            .map(|session_id| scrubber.text(&session_id))
            .filter(|session_id| neha::coding_conversation::is_safe_session_id(session_id));
    Some(neha_bot::process_sessions::SessionAgentContext {
        kind,
        command_summary: neha_bot::process_events::clean_text(
            &scrubber.text(command),
            neha_bot::process_events::MAX_SUMMARY_CHARS,
        ),
        agent_session_id,
    })
}

/// The readable degradation note for a failed conversation read, when any.
fn conversation_unavailable_note(result: &neha_computer::ActionResult) -> Option<&'static str> {
    if result.status == neha_computer::ActionStatus::Succeeded {
        return None;
    }
    let message = result
        .error
        .as_deref()
        .unwrap_or(result.output.text.as_str())
        .trim();
    if message.contains("does not run a recognized coding agent") {
        return Some(neha::coding_conversation::CONVERSATION_NOT_AGENT_NOTE);
    }
    // A Computer from an earlier build on the same channel version refuses the
    // read view with this message; answer with the older-software note.
    if message.contains("a conversation read is a snapshot and does not wait; use a peek") {
        return Some(neha::coding_conversation::CONVERSATION_OLD_COMPUTER_NOTE);
    }
    None
}

/// Merges one note into a process reply's existing note.
fn merge_process_note(existing: Option<String>, note: impl Into<String>) -> Option<String> {
    let note = note.into();
    Some(match existing {
        Some(existing) if !existing.trim().is_empty() => format!("{existing}\n{note}"),
        _ => note,
    })
}

/// Builds the readable conversation-view answer a Computer cannot provide.
fn unavailable_conversation_result(call: &neha_computer::ProcessCall, note: &str) -> ActionResult {
    let session = match call {
        neha_computer::ProcessCall::Read { session, .. } => session.as_str(),
        _ => "",
    };
    let reply = neha::coding_conversation::unavailable_conversation_reply(session, note);
    match serde_json::to_string(&reply) {
        Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
        Err(error) => {
            ActionResult::failed(format!("cannot describe the session's answer: {error}"))
        }
    }
}

/// Returns whether a failed `process_read`/`process_stop` answer reports that
/// no such session exists on the Computer.
///
/// When no session existed, no process ran and no stdout/stderr could be read,
/// so there is no unredacted Vault output to withhold. Returning a clear
/// unknown-session error prevents misleading the Bot with a Vault-withheld
/// placeholder. Any other failure (or any succeeded read/stop of a post-restart
/// orphaned session whose launch secrets were lost) still fails closed to
/// [`withheld_vault_result`].
pub(super) fn is_unknown_process_session_failure(result: &ActionResult) -> bool {
    if result.status == neha_computer::ActionStatus::Succeeded || result.output.shell.is_some() {
        return false;
    }
    let message = result
        .error
        .as_deref()
        .unwrap_or(result.output.text.as_str())
        .trim();
    message == "this Computer has no such session"
        || message.starts_with("this Computer has no session ")
}

/// Returns why one background process may not arm another silence watch.
///
/// An automatic wake is a provider call the User pays for, so one process may
/// arm only a bounded number of them between human Messages. Zero is an
/// explicit disarm and needs no budget; a process that already exited cannot
/// arm one either, because there is nothing left to observe.
pub(crate) fn watch_budget_refusal(
    row: &neha_record_sql::store::background::BackgroundProcessRow,
    watch: Option<u32>,
) -> Option<String> {
    watch.filter(|secs| *secs > 0)?;
    if row.status != neha_record_sql::store::background::BackgroundProcessStatus::Running {
        return Some(
            "this background process has already ended, so it cannot arm a silence watch; read its remaining output instead"
                .to_owned(),
        );
    }
    if row.consecutive_auto_wakes >= neha_bot::run::process_wake::MAX_PROCESS_AUTO_WAKES {
        return Some(format!(
            "this background process has used all {} automatic wakeups; wait for the User to write again before arming another watch (a read or write without watch_idle_secs, or watch_idle_secs 0, is still allowed)",
            neha_bot::run::process_wake::MAX_PROCESS_AUTO_WAKES
        ));
    }
    None
}

/// Turns one manager listing into the tool result the loop records.
fn managed_list(reply: neha_computer::ProcessListReply) -> ActionResult {
    match serde_json::to_string(&reply) {
        Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
        Err(error) => ActionResult::failed(format!("cannot describe the session listing: {error}")),
    }
}

/// Whether one Run owns a Schedule-Automation tracking Thread Root in a Group
/// or Board when it starts a background process before emitting any visible
/// Message.
fn is_automation_tracking_origin(run: &neha_record::state::RunView) -> bool {
    run.origin == neha::record::RunOrigin::Automation
        || (run.origin == neha::record::RunOrigin::SubagentDelivery
            && run.origin_automation.is_some())
}

/// The background-start eligibility rules, independent of one runtime handle.
///
/// Kept free so a unit test can state each context's Run, Bot, and Computer
/// without binding a channel: the rules are about the record, not a connection.
pub(crate) fn background_start_refusal(
    state: &neha_record::state::State,
    run_id: Id,
    bot_id: Id,
    acting: Id,
    target: Id,
) -> Option<String> {
    let run = state.runs.get(&run_id)?;
    if run.subagent.is_some() {
        return Some(
            "a Subagent cannot start a background process: its sessions end with the Subagent's Run, so a surviving process belongs to no Run. Start it from the main conversation instead"
                .to_owned(),
        );
    }
    match run.origin {
        neha::record::RunOrigin::User | neha::record::RunOrigin::BoardTask => {}
        neha::record::RunOrigin::SubagentDelivery => {
            if !run.origin_attended
                && state.local_trust_tier(run) != neha_record::state::LocalTrustTier::OwnerSchedule
            {
                return Some(
                    "only an attended Run or the owner's own clean Schedule Automation in a solo Chat, Group, or Board may start a background process"
                        .to_owned(),
                );
            }
        }
        neha::record::RunOrigin::ProcessEvent => {
            if state.local_trust_tier(run) == neha_record::state::LocalTrustTier::UnattendedExternal
            {
                return Some(
                    "an unattended or externally tainted process wakeup cannot start a background process"
                        .to_owned(),
                );
            }
        }
        neha::record::RunOrigin::Automation => {
            if state.local_trust_tier(run) != neha_record::state::LocalTrustTier::OwnerSchedule {
                return Some(
                    "only the owner's own clean Schedule Automation in a solo Chat, Group, or Board may start a background process"
                        .to_owned(),
                );
            }
        }
        neha::record::RunOrigin::Subagent => {
            return Some(
                "this Run was started by a Subagent, so it cannot own a background process that outlives it"
                    .to_owned(),
            );
        }
    }
    let bot = state.bots.get(&bot_id)?;
    let computer = state.computers.get(&target)?;
    let kind = computer.kind.clone();
    if kind == "ssh" {
        return Some(
            "an SSH Computer cannot keep a background process; run it on a Local or Hosted Computer this Space hosts"
                .to_owned(),
        );
    }
    if target != bot.computer {
        // A Granted Computer hosts a lasting process only when the owner owns
        // both the Bot and the Local Computer and the Conversation is still
        // the owner's alone: a Grant has no standing in a shared container,
        // and a run-scoped first-use answer cannot outlive its Run (checked
        // below alongside Home Local Computers).
        if kind != "local" || !state.has_computer_grant(target, bot_id) {
            return Some(
                "a background process can start only on the Bot's own Home Computer, or on a Local Computer granted to it"
                    .to_owned(),
            );
        }
        if acting != bot.owner || computer.owner != acting {
            return Some(
                "a background process on a granted Computer can start only for the Computer's owner"
                    .to_owned(),
            );
        }
        if !neha_record::state::is_solo_owner_container(state, run.chat, acting) {
            return Some(
                "a background process on a granted Computer can start only in the owner's private conversation"
                    .to_owned(),
            );
        }
    }
    if kind == "local"
        && state.local_run_allowed(run_id)
        && !state.first_use_allowed(bot_id, acting, target)
    {
        return Some(
            "this Group allowed this Bot on the Computer for the current Run only; a background process outlives the Run, so allow the Bot on this Computer for good first"
                .to_owned(),
        );
    }
    None
}

/// Inputs that scrub and finalize one managed process answer.
struct FinishProcess<'a> {
    computer: Id,
    call: &'a neha_computer::ProcessCall,
    result: ActionResult,
    selection: &'a VaultSelection,
    launch: Option<Arc<LaunchSecrets>>,
    connection: Option<&'a str>,
    background_start: Option<&'a BackgroundStart>,
    owner_key: Option<&'a str>,
    anchored_tracking_thread: Option<Id>,
}

/// Inputs that write the durable row and sealed launch rules of one background
/// start.
pub(super) struct RecordBackgroundStart<'a> {
    pub(super) computer: Id,
    pub(super) start: &'a BackgroundStart,
    pub(super) call: &'a neha_computer::ProcessCall,
    pub(super) reply: &'a neha_computer::ProcessReply,
    pub(super) command: &'a str,
    pub(super) scrubber: &'a Scrubbed,
    pub(super) launch: Option<Arc<LaunchSecrets>>,
    pub(super) active: bool,
}

/// Inputs that apply one session's withheld tail to a successful answer.
pub(super) struct WindowProcessResult<'a> {
    pub(super) computer: Id,
    pub(super) call: &'a neha_computer::ProcessCall,
    pub(super) result: ActionResult,
    pub(super) scrubber: &'a Scrubbed,
    pub(super) launch: Option<Arc<LaunchSecrets>>,
    pub(super) connection: Option<&'a str>,
    pub(super) owner_key: Option<&'a str>,
}

impl RedactingRuntime<'_> {
    /// Serves one managed process call, with the Vault and the withheld tail.
    ///
    /// A start is a shell command under the same fence, so it receives the
    /// Vault entries a shell would, records their use, and is approved as a
    /// shell. Every answer is scrubbed through the session's withheld tail: a
    /// byte reaches the Model only once the output that could complete a
    /// secret with it has arrived too.
    pub(crate) async fn run_process(
        &self,
        target: Option<Id>,
        mut call: neha_computer::ProcessCall,
    ) -> ActionResult {
        let target = target.unwrap_or(self.computer);
        if self.is_closed() {
            return ActionResult::failed("the Space is closed");
        }
        // The Computer may have begun to drain since the loop authorized this
        // call, and the owner may have revoked the grant while a card waited.
        if let Some(reason) = self.draining_denial(target) {
            return ActionResult::failed(reason);
        }
        if let Some(reason) = self.grant_denial(target) {
            return ActionResult::failed(reason);
        }
        let starting = matches!(call, neha_computer::ProcessCall::Start { .. });
        // Whether this call starts a background process. The eligibility
        // branch below allows a main Run on the Bot's Home Computer or, with
        // the owner's permanent consent, on a granted Local Computer, and
        // answers with the exact reason when it may not.
        let starting_background = matches!(
            &call,
            neha_computer::ProcessCall::Start {
                background: true,
                ..
            }
        );
        let mut background: Option<neha_record_sql::store::background::BackgroundProcessRow> = None;
        let mut background_start: Option<BackgroundStart> = None;
        if starting_background {
            if let Some(reason) = self.background_start_refusal(target) {
                return ActionResult::failed(reason);
            }
            if self.run_is_owner_schedule()
                && neha_record::state::taint::run_external_tainted_reader(
                    &self.store.reader(),
                    self.state,
                    self.run,
                )
                .await
            {
                return ActionResult::failed(
                    "an externally tainted Automation Run cannot start a background process",
                );
            }
            let Some((owner_key, start)) = self.derived_background_start(target) else {
                return ActionResult::failed(
                    "this Run has no Conversation to own a background process",
                );
            };
            let computer_owner = self
                .state
                .read()
                .ok()
                .and_then(|state| state.computers.get(&target).map(|view| view.owner));
            if computer_owner.is_some_and(|owner| self.acting != owner)
                && let Some(reason) = self
                    .shared_user_background_refusal(target, &owner_key)
                    .await
            {
                return ActionResult::failed(reason);
            }
            background_start = Some(BackgroundStart { owner_key, ..start });
        }
        // A recorded background session is addressable only through the exact
        // ownership tuple. Every operation revalidates it, so a member who
        // left, a Board that was archived, or a revoked Grant closes the
        // session rather than letting a stale Model call through.
        if let Some(session) = process_call_session(&call)
            && let Ok(Some(row)) = self
                .store
                .background_process(target, session.to_owned())
                .await
        {
            if let Some(reason) = self.background_process_refusal(&row) {
                return ActionResult::failed(reason);
            }
            // If a background process has already ended, disarm any silence
            // watch and blocking wait on `process_read` so the call returns
            // remaining buffered output and exit status immediately in one turn.
            if row.status != neha_record_sql::store::background::BackgroundProcessStatus::Running {
                if let neha_computer::ProcessCall::Read {
                    watch_idle_secs, ..
                } = &mut call
                {
                    *watch_idle_secs = None;
                }
                zero_process_read_wait(&mut call);
            } else if let neha_computer::ProcessCall::Read {
                wait_ms,
                wait_for_exit,
                ..
            } = &mut call
            {
                if *wait_for_exit {
                    return ActionResult::failed(
                        "background processes cannot use wait_for_exit; reply briefly and end your turn to wake on notify_on_exit or watch_idle_secs",
                    );
                }
                clamp_background_process_read_wait(wait_ms);
            }
            if let Some(reason) = watch_budget_refusal(&row, process_call_watch(&call)) {
                // The Computer-side watch is spent after it fires, so refusing
                // here leaves nothing armed; a previous arm that has not fired
                // is disarmed by the next read or write the Model makes
                // without a watch.
                return ActionResult::failed(reason);
            }
            // If an externally tainted Run writes input or a signal into an
            // existing background process, durably mark that process as
            // externally tainted before dispatching the write so a subsequent
            // wake cannot launder taint across the process boundary.
            let writes_session = matches!(
                &call,
                neha_computer::ProcessCall::Write { input, signal, .. }
                    if input.as_deref().is_some_and(|text| !text.is_empty()) || signal.is_some()
            );
            if writes_session && !row.externally_tainted {
                let writer_tainted = neha_record::state::taint::run_external_tainted_reader(
                    &self.store.reader(),
                    self.state,
                    self.run,
                )
                .await;
                if writer_tainted
                    && let Err(error) = self
                        .store
                        .mark_background_process_externally_tainted(target, row.session_id.clone())
                        .await
                {
                    return ActionResult::failed(format!(
                        "could not record background process taint before writing: {error}"
                    ));
                }
            }
            // Stretch the upper wait bound progressively across repeated
            // automatic wakes without human input so multi-hour background
            // tasks stay monitored within the fixed wake budget.
            if let neha_computer::ProcessCall::Read {
                watch_idle_secs: Some(secs),
                watch_max_secs,
                ..
            }
            | neha_computer::ProcessCall::Write {
                watch_idle_secs: Some(secs),
                watch_max_secs,
                ..
            } = &mut call
                && *secs > 0
            {
                let base_max = watch_max_secs
                    .or(row.watch_max_secs)
                    .unwrap_or(neha::computer::DEFAULT_WATCH_MAX_SECS);
                *watch_max_secs = Some(neha_bot::run::process_wake::adaptive_watch_max_secs(
                    base_max,
                    row.consecutive_auto_wakes,
                ));
            }
            background = Some(row);
        }
        // A Run-bound foreground read may wait for output, but never past the
        // Run's final wrap-up window: the Model must wake in time to deliver a
        // structured handoff before the hard wall-clock limit.
        if background.is_none()
            && let neha_computer::ProcessCall::Read { wait_ms, .. } = &mut call
            && *wait_ms > 0
        {
            let now = self
                .log
                .as_ref()
                .map(|log| log.expiry().clock().now())
                .or_else(|| self.plane.map(|plane| plane.expiry.clock().now()));
            if let Some(now) = now {
                clamp_run_process_read_wait(self.state, self.run, now, wait_ms);
            }
        }
        let runtime = match self.runtime_for(target).await {
            Ok(runtime) => runtime,
            Err(error) => return ActionResult::failed(error),
        };
        // A lazy channel binds here, and the bind may wait for a Worker. The
        // checks above ran before that wait; the one below runs after it and
        // immediately before the frame, so a stop, a revocation, a drain, or
        // the Run's end that landed in between still stops it.
        if let Err(error) = runtime.bind().await {
            return ActionResult::failed(error);
        }
        let list_owner = matches!(call, neha_computer::ProcessCall::List)
            .then(|| self.derived_owner_key())
            .flatten();
        let mut dispatch_owner = background
            .as_ref()
            .map(|row| row.owner_key.clone())
            .or_else(|| {
                background_start
                    .as_ref()
                    .map(|start| start.owner_key.clone())
            })
            .or(list_owner);
        // One selection decides the environment, the audit, and the scrubber of
        // this call: the Vault may have changed since the call before it.
        let selection = match if starting {
            self.vault_selection().await
        } else {
            self.vault_scrubber_selection().await
        } {
            Ok(selection) => selection,
            Err(error) => return ActionResult::failed(error),
        };
        // A background process must not receive the short-lived Bot token:
        // the token is bound to the Run that started it and is revoked at
        // `RunFinished`, so injecting it would only leave a credential that
        // answers 401 later. Vault variables and secret files still apply.
        let environment = if starting_background {
            selection
                .environment
                .iter()
                .filter(|(key, _)| key != "NEHA_BOT_TOKEN")
                .cloned()
                .collect::<Vec<_>>()
        } else {
            selection.environment.clone()
        };
        if starting {
            runtime.set_env(plain_secret_pairs(&environment));
            runtime.set_secret_files(plain_secret_pairs(&selection.secret_files));
            if let Err(error) = self.audit_vault_use(&selection.entries, target).await {
                return ActionResult::failed(format!(
                    "the Vault's use could not be recorded: {error}"
                ));
            }
        } else {
            // A session already holds what it was given; a later read must not
            // hand it another Run's credentials.
            runtime.set_env(Vec::new());
            runtime.set_secret_files(Vec::new());
        }
        // The startup redaction rules are resolved before the process exists:
        // a session the Space cannot scrub is never started. A failure here
        // still answers with the neutral withholding result, so the Model
        // learns nothing about the values involved.
        let launch = if starting {
            let Some(values) = self.startup_redaction_values(target, &selection).await else {
                return withheld_vault_result(ActionResult::failed(String::new()));
            };
            // A start's display label is Model free text like a summary: it
            // passes the same Vault erasure rule before the process manager,
            // session registry, or durable row sees it. A label that matches a
            // secret is dropped; the command still starts.
            let scrubber = self.scrubbed(&values);
            if let neha_computer::ProcessCall::Start { label, .. } = &mut call {
                let cleaned = label.as_deref().and_then(|label| {
                    sanitize_summary(label, &scrubber, neha_loop::tools::MAX_PROCESS_LABEL_CHARS)
                });
                *label = cleaned;
            }
            Some(std::sync::Arc::new(LaunchSecrets {
                token: self.secret.as_deref().map(SecretString::from),
                values,
            }))
        } else {
            None
        };
        // A read or a stop names the Computer cursors the Space stopped
        // reading at: the Model counts the bytes it was answered, and the
        // withheld tail moves that count. The window translates back.
        let cursors = match &call {
            neha_computer::ProcessCall::Read { session, .. }
            | neha_computer::ProcessCall::Stop { session } => {
                let (stdout, stderr) = self.process_sessions().cursors(target, session);
                neha_computer::local::ProcessCursors { stdout, stderr }
            }
            _ => neha_computer::local::ProcessCursors::default(),
        };
        // Register the Run on the target before its start frame leaves. A
        // failure, a cancellation, or a timeout on that frame may leave a
        // session the Space never learned a session id for; the Run's end can
        // still end it by (bot, run) when the Computer was named this early.
        if starting && !starting_background {
            self.process_sessions().opening(target, self.bot, self.run);
        }
        // The connection the request travels on. A session's answer is
        // registered under it, so one that arrives after a replacement
        // registers nothing under the new connection.
        let connection = self.connection(target);
        // The last word before the frame: the Vault selection, the audit, and
        // the startup rules are all awaited work, and a stop, a revocation, a
        // drain, or the Run's end can land during any of them. The check runs
        // after that work, next to the dispatch, so none of them executes.
        pause_process_dispatch(self.run).await;
        if let Some(reason) = self.process_refusal(target) {
            return ActionResult::failed(reason);
        }
        // A clean Schedule Automation in a Group or Board has no Thread Root
        // until it emits its first visible Message. Anchor one quiet tracking
        // Thread before starting the first background process so the process
        // (and its live CodingConversationView, Steers, and exit wake) sit in
        // a real Thread the User can follow inside the Group.
        let anchored_tracking_thread = if starting_background {
            match self.ensure_automation_tracking_thread(&call).await {
                Ok(anchored) => {
                    if anchored.is_some() {
                        // Re-verify the final barrier after awaiting the anchor
                        // append so a concurrent stop, drain, or revocation
                        // cannot slip past onto a Managed Computer.
                        if let Some(reason) = self.process_refusal(target) {
                            return ActionResult::failed(reason);
                        }
                        let Some((owner_key, start)) = self.derived_background_start(target) else {
                            return ActionResult::failed(
                                "this Run has no Conversation to own a background process",
                            );
                        };
                        dispatch_owner = Some(owner_key.clone());
                        background_start = Some(BackgroundStart { owner_key, ..start });
                    }
                    anchored
                }
                Err(reason) => return ActionResult::failed(reason),
            }
        } else {
            None
        };
        // The frame may then wait for room in the channel's queue. The same
        // check has the last word once the room is there, with nothing
        // awaiting between it and the queue, so a revocation that lands
        // during that wait still stops the frame.
        let mut call_for_dispatch = call.clone();
        let waiting_read = matches!(
            &call_for_dispatch,
            neha_computer::ProcessCall::Read { wait_ms, view, .. }
                if *wait_ms > 0 && view.is_stream()
        );
        let already_preempted =
            waiting_read && (self.has_unconsumed_steer() || self.pod_draining());
        if already_preempted {
            zero_process_read_wait(&mut call_for_dispatch);
        }
        let result = if waiting_read && !already_preempted {
            let mut immediate_call = call_for_dispatch.clone();
            zero_process_read_wait(&mut immediate_call);
            let dispatch = self.dispatch_process(
                &runtime,
                target,
                starting_background,
                background_start.as_ref(),
                call_for_dispatch,
                dispatch_owner.as_deref(),
                cursors,
                &environment,
                &selection,
            );
            let preempted = tokio::select! {
                biased;
                result = dispatch => Ok(result),
                () = self.wait_for_pod_drain() => Err(ReadPreempt::Drain),
                () = self.wait_for_steer() => Err(ReadPreempt::Steer),
            };
            match preempted {
                Ok(result) => result,
                Err(ReadPreempt::Drain) => {
                    // Dropping the blocking read above cancelled only the
                    // wait (never the process). Collect whatever output has
                    // accumulated so far without waiting so the Pod can drain
                    // at once.
                    if let Some(reason) = self.process_refusal(target) {
                        ActionResult::failed(reason)
                    } else {
                        tokio::time::timeout(
                            DRAIN_PROCESS_READ_GRACE,
                            self.dispatch_process(
                                &runtime,
                                target,
                                false,
                                None,
                                immediate_call,
                                dispatch_owner.as_deref(),
                                cursors,
                                &environment,
                                &selection,
                            ),
                        )
                        .await
                        .unwrap_or_else(|_| {
                            ActionResult::failed(
                                "the Computer did not answer the process read before the Space drained",
                            )
                        })
                    }
                }
                Err(ReadPreempt::Steer) => {
                    // Dropping the blocking read above cancelled only the
                    // wait (never the process). Collect whatever output has
                    // accumulated so far without waiting so the Model can
                    // answer the user's steer immediately. A steer keeps its
                    // normal timeout; only a Pod that starts draining while
                    // this collection is in flight bounds it to the drain grace.
                    if let Some(reason) = self.process_refusal(target) {
                        ActionResult::failed(reason)
                    } else {
                        let immediate = self.dispatch_process(
                            &runtime,
                            target,
                            false,
                            None,
                            immediate_call,
                            dispatch_owner.as_deref(),
                            cursors,
                            &environment,
                            &selection,
                        );
                        tokio::select! {
                            biased;
                            result = immediate => result,
                            () = async {
                                self.wait_for_pod_drain().await;
                                tokio::time::sleep(DRAIN_PROCESS_READ_GRACE).await;
                            } => ActionResult::failed(
                                "the Computer did not answer the process read before the Space drained",
                            ),
                        }
                    }
                }
            }
        } else if already_preempted && self.pod_draining() {
            // The Pod began draining after this read was prepared but before
            // it was dispatched; bound its zero-wait read like the select path.
            if let Some(reason) = self.process_refusal(target) {
                ActionResult::failed(reason)
            } else {
                tokio::time::timeout(
                    DRAIN_PROCESS_READ_GRACE,
                    self.dispatch_process(
                        &runtime,
                        target,
                        starting_background,
                        background_start.as_ref(),
                        call_for_dispatch,
                        dispatch_owner.as_deref(),
                        cursors,
                        &environment,
                        &selection,
                    ),
                )
                .await
                .unwrap_or_else(|_| {
                    ActionResult::failed(
                        "the Computer did not answer the process read before the Space drained",
                    )
                })
            }
        } else {
            self.dispatch_process(
                &runtime,
                target,
                starting_background,
                background_start.as_ref(),
                call_for_dispatch,
                dispatch_owner.as_deref(),
                cursors,
                &environment,
                &selection,
            )
            .await
        };
        self.finish_process(FinishProcess {
            computer: target,
            call: &call,
            result,
            selection: &selection,
            launch,
            connection: connection.as_deref(),
            background_start: background_start.as_ref(),
            owner_key: dispatch_owner.as_deref(),
            anchored_tracking_thread,
        })
        .await
    }

    /// Sends one prepared managed process call to its Managed or Remote runtime.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_process(
        &self,
        runtime: &RunRuntime,
        target: Id,
        starting_background: bool,
        background_start: Option<&BackgroundStart>,
        call: neha_computer::ProcessCall,
        dispatch_owner: Option<&str>,
        cursors: neha_computer::local::ProcessCursors,
        environment: &[(String, SecretString)],
        selection: &VaultSelection,
    ) -> ActionResult {
        match runtime {
            // A Computer this Space runs itself keeps its sessions in the
            // Space's own manager. Background sessions need the owner key on
            // every request, which the channel-shaped `Runtime::process`
            // cannot name, so they go to the manager directly.
            RunRuntime::Managed(local) if starting_background => match background_start {
                Some(start) => {
                    self.start_managed_background(
                        local,
                        target,
                        &call,
                        start,
                        environment,
                        selection,
                    )
                    .await
                }
                None => ActionResult::failed("this start lost its ownership metadata"),
            },
            RunRuntime::Managed(_) if dispatch_owner.is_some() => {
                self.call_managed_background(
                    target,
                    call,
                    dispatch_owner.unwrap_or_default(),
                    cursors,
                )
                .await
            }
            RunRuntime::Remote(remote) => {
                remote
                    .process_as(self.run, call, cursors, dispatch_owner, || {
                        self.process_refusal(target)
                    })
                    .await
            }
            RunRuntime::Ssh(_) => ActionResult::failed(
                "an SSH Computer does not run managed process sessions; run them on a Computer this Space hosts",
            ),
            _ => {
                runtime
                    .process(self.bot, self.run, call, cursors, || {
                        self.process_refusal(target)
                    })
                    .await
            }
        }
    }

    /// Whether this Run already has an unconsumed user steer waiting.
    fn has_unconsumed_steer(&self) -> bool {
        self.state
            .read()
            .is_ok_and(|state| !state.unconsumed_steers(self.run).is_empty())
    }

    /// Whether this Space's Pod began draining Runs at their next safe point.
    fn pod_draining(&self) -> bool {
        self.plane.is_some_and(|plane| plane.runs.draining())
    }

    /// Waits until this Space's Pod begins draining Runs.
    async fn wait_for_pod_drain(&self) {
        let Some(plane) = self.plane else {
            std::future::pending::<()>().await;
            return;
        };
        let mut rx = plane.runs.drain_changes();
        if *rx.borrow() {
            return;
        }
        let _ = rx.wait_for(|draining| *draining).await;
    }

    /// Waits until an unconsumed user steer arrives for this Run.
    ///
    /// Subscribes to the Space's broadcast stream before inspecting Hot state
    /// so a steer committed concurrently with the check cannot be missed.
    async fn wait_for_steer(&self) {
        let mut events = self.plane.map(|plane| plane.events.subscribe());
        if self.has_unconsumed_steer() {
            return;
        }
        let Some(ref mut events) = events else {
            std::future::pending::<()>().await;
            return;
        };
        let run_str = self.run.to_string();
        loop {
            match events.recv().await {
                Ok(event) => {
                    if event.kind == EventKind::RunSteered
                        && event.data.get("run").and_then(Value::as_str) == Some(run_str.as_str())
                    {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if self.has_unconsumed_steer() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    std::future::pending::<()>().await;
                    return;
                }
            }
        }
    }

    /// Returns why this Run may not start a background process on a Computer.
    ///
    /// The rules close the ways a lasting process could escape the Run-level
    /// consent a single turn was given: a Subagent ends with its Run, a Granted
    /// Computer is only reachable for a User-originated turn, Automation
    /// holds a synthetic Message id that cannot anchor a Thread, and a Group's
    /// FirstUseLocal card covers only the Run that answered it.
    fn background_start_refusal(&self, target: Id) -> Option<String> {
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        background_start_refusal(&state, self.run, self.bot, self.acting, target)
    }

    /// Derives the ownership key and durable metadata of one background start.
    ///
    /// The key is never model input: it hashes the Conversation, its Thread,
    /// and the acting User. The same tuple also revalidates every later read,
    /// write, stop, and wake.
    fn derived_background_start(&self, target: Id) -> Option<(String, BackgroundStart)> {
        let state = self.state.read().ok()?;
        let run = state.runs.get(&self.run)?;
        let owner_key = neha_bot::process_events::owner_key(run.chat, run.thread_id, run.acting);
        let hosted = state
            .computers
            .get(&target)
            .is_some_and(|view| view.kind == "hosted");
        let origin_message = if is_automation_tracking_origin(run) {
            run.thread_id.unwrap_or(run.message)
        } else {
            run.message
        };
        Some((
            owner_key.clone(),
            BackgroundStart {
                owner_key,
                chat: run.chat,
                thread: run.thread_id,
                origin_message,
                origin_run: self.run,
                acting: run.acting,
                hosted,
            },
        ))
    }

    /// Enforces the shared-Computer fairness cap for a member who does not own
    /// the Computer: each such member may run at most
    /// [`MAX_SHARED_USER_BACKGROUND_PER_COMPUTER`] background processes on one
    /// shared Computer across all Conversations.
    ///
    /// A failed read fails open: the Computer's own machine-wide running limit
    /// remains the hard cap, and a store hiccup must not block a shared member
    /// from working.
    async fn shared_user_background_refusal(&self, target: Id, owner_key: &str) -> Option<String> {
        let rows = match self.store.background_processes_for_computer(target).await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    event = "process.shared_user_capacity_read_failed",
                    computer = %target,
                    error = %error,
                    "could not read shared background process capacity; allowing the start"
                );
                return None;
            }
        };
        let is_running = |row: &neha_record_sql::store::background::BackgroundProcessRow| {
            row.status == neha_record_sql::store::background::BackgroundProcessStatus::Running
        };
        let user_running = rows
            .iter()
            .filter(|row| is_running(row) && row.acting_user_id == self.acting)
            .count();
        if user_running < MAX_SHARED_USER_BACKGROUND_PER_COMPUTER {
            return None;
        }
        let stoppable_here = rows
            .iter()
            .filter(|row| is_running(row) && row.bot_id == self.bot && row.owner_key == owner_key)
            .count();
        Some(shared_user_background_refusal(stoppable_here))
    }

    fn run_is_owner_schedule(&self) -> bool {
        self.state.read().ok().is_some_and(|state| {
            state.runs.get(&self.run).is_some_and(|run| {
                state.local_trust_tier(run) == neha_record::state::LocalTrustTier::OwnerSchedule
            })
        })
    }

    /// Anchors a quiet tracking Thread Root in a Group or Board when a clean
    /// Schedule Automation starts its first background process without an
    /// existing Thread.
    async fn ensure_automation_tracking_thread(
        &self,
        call: &neha_computer::ProcessCall,
    ) -> Result<Option<Id>, String> {
        let neha_computer::ProcessCall::Start { label, .. } = call else {
            return Ok(None);
        };
        let Some(log) = self.log.as_ref() else {
            return Ok(None);
        };
        let anchor_info = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let Some(run) = state.runs.get(&self.run) else {
                return Ok(None);
            };
            if !is_automation_tracking_origin(run)
                || run.thread_id.is_some()
                || !neha_record::state::StateAccess::is_threaded_container(&*state, run.chat)
            {
                return Ok(None);
            }
            let automation = run
                .automation
                .or(run.origin_automation)
                .and_then(|work| state.automation.get(&work))
                .map(|work| neha::record::AutomationRef {
                    id: work.work,
                    name: work.name.clone(),
                });
            let text = label
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| automation.as_ref().map(|work| work.name.clone()))
                .unwrap_or_else(|| "Scheduled run".to_owned());
            Some((run.chat, automation, text))
        };
        let Some((chat, automation, text)) = anchor_info else {
            return Ok(None);
        };
        let anchor_id = Id::new();
        let draft = neha_record::conversation::drafts::MessageDraft::bot_final(
            log.bot,
            log.acting,
            chat,
            anchor_id,
            text,
            log.run,
            Vec::new(),
        )
        .automation(automation)
        .into_draft();
        log.append(vec![draft])
            .await
            .map_err(|error| format!("could not anchor tracking Thread for Automation: {error}"))?;
        Ok(Some(anchor_id))
    }

    /// Derives the current Run's ownership key for a background listing.
    fn derived_owner_key(&self) -> Option<String> {
        let state = self.state.read().ok()?;
        let run = state.runs.get(&self.run)?;
        Some(neha_bot::process_events::owner_key(
            run.chat,
            run.thread_id,
            run.acting,
        ))
    }

    /// Returns why one recorded background session is not reachable here.
    ///
    /// The durable tuple is the authority, and the live access checks follow
    /// it: a member who left, a Board that was archived, or a Conversation the
    /// Bot may no longer act in closes the session even while its Computer
    /// still runs it.
    fn background_process_refusal(
        &self,
        row: &neha_record_sql::store::background::BackgroundProcessRow,
    ) -> Option<String> {
        if row.bot_id != self.bot {
            return Some("this background process belongs to another Bot".to_owned());
        }
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let run = state.runs.get(&self.run)?;
        if run.chat != row.chat_id
            || run.thread_id != row.thread_id
            || run.acting != row.acting_user_id
        {
            return Some(
                "this background process belongs to another Conversation or User, so this Run cannot reach it"
                    .to_owned(),
            );
        }
        if !state.reads_conversation(row.chat_id, row.acting_user_id)
            || !state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
        {
            return Some(
                "the background process's owner can no longer act in this Conversation".to_owned(),
            );
        }
        if state.container_archived(row.chat_id) {
            let label = match state.container_kind(row.chat_id) {
                Some(neha_record::state::ContainerKind::Group) => {
                    "this Group is archived, so its background processes are not reachable"
                }
                _ => "this Board is archived, so its background processes are not reachable",
            };
            return Some(label.to_owned());
        }
        None
    }

    /// Starts one background session in this process's own manager.
    ///
    /// The Space's `Runtime::process` path cannot name an owner key, so this
    /// mirrors it with the manager's background identity. The environment and
    /// file credentials are the ones this call already resolved; a background
    /// process gets no Bot token.
    async fn start_managed_background(
        &self,
        local: &neha_computer::LocalRuntime,
        computer: Id,
        call: &neha_computer::ProcessCall,
        start: &BackgroundStart,
        environment: &[(String, SecretString)],
        selection: &VaultSelection,
    ) -> ActionResult {
        let environment = plain_secret_pairs(environment);
        let secret_files = plain_secret_pairs(&selection.secret_files);
        let neha_computer::ProcessCall::Start {
            command,
            cwd,
            pty,
            wait_ms,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            ..
        } = call
        else {
            return ActionResult::failed("this is not a process start");
        };
        let Some(plane) = self.plane else {
            return ActionResult::failed("the Space has no command plane");
        };
        let manager = plane.local_process_manager(computer);
        let request = neha_computer::local::ProcessStartRequest {
            bot: &self.bot.to_string(),
            run: &self.run.to_string(),
            command,
            cwd: cwd.as_deref(),
            pty: *pty,
            wait: std::time::Duration::from_millis(*wait_ms),
            env: &environment,
            secret_files: &secret_files,
            background: true,
            owner_key: Some(&start.owner_key),
            label: label.as_deref(),
            notify_on_exit: *notify_on_exit,
            watch: watch_idle_secs
                .filter(|secs| *secs > 0)
                .map(|secs| neha_computer::local::WatchRequest::from_secs(secs, *watch_max_secs)),
            // A Hosted Computer bills by the second, so its lifetime limits
            // are enforced inside the manager too: the Space sweep is the
            // belt to this brace, not the only guard.
            max_ttl: start
                .hosted
                .then_some(neha_computer::local::HOSTED_BACKGROUND_MAX_TTL),
            unwatched_idle_ttl: start
                .hosted
                .then_some(neha_computer::local::HOSTED_BACKGROUND_UNWATCHED_IDLE_TTL),
        };
        match manager.start_now(local, request).await {
            Ok(reply) => match serde_json::to_string(&reply) {
                Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
                Err(error) => {
                    ActionResult::failed(format!("cannot describe the session's output: {error}"))
                }
            },
            Err(message) => ActionResult::failed(message),
        }
    }

    /// Serves one background read, write, stop, or list in this process's own
    /// manager.
    async fn call_managed_background(
        &self,
        computer: Id,
        call: neha_computer::ProcessCall,
        owner_key: &str,
        cursors: neha_computer::local::ProcessCursors,
    ) -> ActionResult {
        let Some(plane) = self.plane else {
            return ActionResult::failed("the Space has no command plane");
        };
        let manager = plane.local_process_manager(computer);
        let bot = self.bot.to_string();
        let owner = neha_computer::local::SessionOwner::Background {
            bot: &bot,
            owner_key,
        };
        match call {
            neha_computer::ProcessCall::Read {
                session,
                wait_ms,
                wait_for_exit,
                view,
                watch_idle_secs,
                watch_max_secs,
                ..
            } => managed_reply(
                manager
                    .read(
                        owner,
                        &session,
                        cursors,
                        std::time::Duration::from_millis(wait_ms),
                        wait_for_exit,
                        view,
                        watch_idle_secs.map(|secs| {
                            neha_computer::local::WatchUpdate::from_secs_with_max(
                                secs,
                                watch_max_secs,
                            )
                        }),
                    )
                    .await,
            ),
            neha_computer::ProcessCall::Write {
                session,
                input,
                signal,
                watch_idle_secs,
                watch_max_secs,
            } => managed_reply(
                manager
                    .write(
                        owner,
                        &session,
                        input.as_deref(),
                        signal,
                        watch_idle_secs.map(|secs| {
                            neha_computer::local::WatchUpdate::from_secs_with_max(
                                secs,
                                watch_max_secs,
                            )
                        }),
                    )
                    .await,
            ),
            neha_computer::ProcessCall::Stop { session } => {
                managed_reply(manager.stop(owner, &session, cursors).await)
            }
            neha_computer::ProcessCall::List => managed_list(
                manager
                    .list_for(&bot, &self.run.to_string(), Some(owner_key), false)
                    .await,
            ),
            neha_computer::ProcessCall::Start { .. } => {
                ActionResult::failed("a background start is not a follow-up call")
            }
        }
    }

    /// Returns the connection a process answer for one Computer travels on.
    ///
    /// A Computer with a channel is identified by the connection that carries
    /// the request; a Computer this Space runs itself has none.
    fn connection(&self, target: Id) -> Option<String> {
        let links = self.plane.map(|plane| &plane.links)?;
        links
            .link(target)
            .and_then(|link| link.connection().map(ToOwned::to_owned))
    }

    /// Returns the Space's managed session registry.
    fn process_sessions(&self) -> Arc<neha_bot::process_sessions::ProcessSessions> {
        self.plane
            .map(|plane| plane.process_sessions())
            .or_else(|| self.plane_holder().map(|plane| plane.process_sessions()))
            .unwrap_or_else(|| {
                Arc::new(neha_bot::process_sessions::ProcessSessions::with_clock(
                    Arc::new(crate::clock::SystemClock),
                ))
            })
    }

    /// Marks the Computer interactive because a Run registered a background
    /// process on it.
    ///
    /// A background process is work a person can follow: when the Run that
    /// started it ends, the Computer keeps the interactive idle window rather
    /// than the short one a silent check gets.
    fn mark_background_interactive(&self, computer: Id) {
        if let Some(runtime) = self.plane.and_then(|plane| plane.worker_runtime.as_ref()) {
            runtime.mark_interactive(computer);
        }
    }

    /// Scrubs one process answer through its session's withheld tail.
    ///
    /// A session's answer is scrubbed with the rules it started under plus the
    /// target Computer's current rules. When the startup rules cannot be
    /// named, as after a Space restart, the answer is withheld: a value the
    /// session still holds could otherwise be printed unscrubbed.
    async fn finish_process(&self, request: FinishProcess<'_>) -> ActionResult {
        let FinishProcess {
            computer,
            call,
            result,
            selection,
            launch,
            connection,
            background_start,
            owner_key,
            anchored_tracking_thread,
        } = request;
        let windowed = matches!(
            call,
            neha_computer::ProcessCall::Start { .. }
                | neha_computer::ProcessCall::Read { .. }
                | neha_computer::ProcessCall::Stop { .. }
        );
        let launch = if windowed {
            match call {
                neha_computer::ProcessCall::Start { .. } => launch,
                neha_computer::ProcessCall::Read { session, .. }
                | neha_computer::ProcessCall::Stop { session } => {
                    match self.process_sessions().launch_secrets(computer, session) {
                        Some(launch) => Some(launch),
                        None if is_unknown_process_session_failure(&result) => {
                            return ActionResult::failed(
                                "this Computer has no such session; check process_list for active sessions"
                                    .to_owned(),
                            );
                        }
                        None => return withheld_vault_result(result),
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        let Some(values) = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        let scrubber = match &launch {
            Some(launch) => self.process_scrubber(launch, &values),
            None => self.scrubbed(&values),
        };
        // A session that runs no recognized coding agent answers the
        // conversation view with a readable explanation and a pointer to the
        // raw stream instead of a bare refusal.
        let result = if matches!(
            call,
            neha_computer::ProcessCall::Read {
                view: neha_computer::ProcessReadView::Conversation,
                ..
            }
        ) && let Some(note) = conversation_unavailable_note(&result)
        {
            unavailable_conversation_result(call, note)
        } else {
            result
        };
        // A failed call changes no state: no session was registered, no row
        // was written, no watch was armed.
        let succeeded = result.status == neha_computer::ActionStatus::Succeeded;
        if succeeded && windowed {
            let launched_reply =
                serde_json::from_str::<neha_computer::ProcessReply>(&result.output.text).ok();
            if let (Some(start), Some(reply), Some(launch)) =
                (background_start, launched_reply.as_ref(), launch.clone())
            {
                // Register the background session before the row: an exit that
                // races the start answer is remembered by the registry, and the
                // row records the already-ended state.
                let active = self.process_sessions().opened_background(
                    computer,
                    self.bot,
                    &start.owner_key,
                    &reply.session,
                    Some(launch.clone()),
                );
                // The process now outlives this action: from here the Desktop
                // is doing work a person can follow, so it keeps the
                // interactive idle window once the Run ends.
                self.mark_background_interactive(computer);
                let command = match call {
                    neha_computer::ProcessCall::Start { command, .. } => command.as_str(),
                    _ => "",
                };
                if let Err(reason) = self
                    .record_background_start(RecordBackgroundStart {
                        computer,
                        start,
                        call,
                        reply,
                        command,
                        scrubber: &scrubber,
                        launch: Some(std::sync::Arc::clone(&launch)),
                        active,
                    })
                    .await
                {
                    // The Computer accepted a process the Space cannot record.
                    // Left alone it would run (and bill) as an orphan no read,
                    // stop, cascade, or wake could ever reach, so the start is
                    // undone and its output is never handed to the Model.
                    self.stop_unrecorded_background(computer, start, reply)
                        .await;
                    return ActionResult::failed(reason);
                }
            }
        }
        let result = if succeeded && windowed {
            self.window_process_result(WindowProcessResult {
                computer,
                call,
                result,
                scrubber: &scrubber,
                launch,
                connection,
                owner_key,
            })
            .await
        } else if succeeded
            && matches!(call, neha_computer::ProcessCall::List)
            && owner_key.is_some()
        {
            self.enrich_process_list(computer, result, owner_key.unwrap_or_default())
                .await
        } else {
            result
        };
        let mut result = self.hide_local_workspace(computer, result);
        if succeeded
            && let Some(thread_id) = anchored_tracking_thread
            && let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&result.output.text)
            && let Some(map) = value.as_object_mut()
        {
            map.insert(
                "tracking_thread".to_owned(),
                serde_json::Value::String(thread_id.to_string()),
            );
            map.insert(
                "note".to_owned(),
                serde_json::Value::String(
                    "Anchored in a tracking Thread for this scheduled run; end with NO_REPLY if you have nothing else to add while it runs."
                        .to_owned(),
                ),
            );
            if let Ok(text) = serde_json::to_string(&value) {
                result.output = ToolOutput::full(text);
            }
        }
        redacted_result(result, &scrubber)
    }

    /// Writes the durable row and sealed launch rules of one background start.
    pub(super) async fn record_background_start(
        &self,
        request: RecordBackgroundStart<'_>,
    ) -> Result<(), String> {
        let RecordBackgroundStart {
            computer,
            start,
            call,
            reply,
            command,
            scrubber,
            launch,
            active,
        } = request;
        let neha_computer::ProcessCall::Start {
            cwd,
            pty: _,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            ..
        } = call
        else {
            return Ok(());
        };
        let now = neha::time::Timestamp::now().as_microseconds() / 1_000;
        let watch_idle_secs = watch_idle_secs.filter(|secs| *secs > 0);
        let watch_max_secs = watch_max_secs
            .or_else(|| watch_idle_secs.map(|_| neha_computer::local::DEFAULT_WATCH_MAX_SECS));
        let label = sanitize_summary(
            label.as_deref().unwrap_or_default(),
            scrubber,
            neha_loop::tools::MAX_PROCESS_LABEL_CHARS,
        )
        .unwrap_or_default();
        let agent_kind = neha::coding_conversation::detect_coding_agent_command(command);
        let agent_tool = agent_kind.map(|kind| kind.as_str().to_owned());
        // The id is part of the durable row, so it passes the same scrubber as
        // the command summary before it is stored.
        let agent_session_id = agent_kind
            .and_then(|kind| {
                neha::coding_conversation::extract_session_id_from_command(kind, command)
            })
            .map(|session_id| scrubber.text(&session_id))
            .filter(|session_id| neha::coding_conversation::is_safe_session_id(session_id));
        let externally_tainted = neha_record::state::taint::run_external_tainted_reader(
            &self.store.reader(),
            self.state,
            start.origin_run,
        )
        .await;
        let row = neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: reply.session.clone(),
            bot_id: self.bot,
            chat_id: start.chat,
            thread_id: start.thread,
            origin_message_id: start.origin_message,
            origin_run_id: Some(start.origin_run),
            externally_tainted,
            acting_user_id: start.acting,
            owner_key: start.owner_key.clone(),
            label: neha_bot::process_events::clean_text(
                &label,
                neha_bot::process_events::MAX_LABEL_CHARS,
            ),
            command_summary: neha_bot::process_events::clean_text(
                &scrubber.text(command),
                neha_bot::process_events::MAX_SUMMARY_CHARS,
            ),
            cwd: cwd.clone().unwrap_or_default(),
            pty: reply.pty,
            notify_on_exit: *notify_on_exit,
            // The Computer armed the start's watch before it answered, so the
            // row is born with the generation a fired frame would name.
            watch_id: reply.watch_id,
            watch_idle_secs,
            watch_max_secs,
            consecutive_auto_wakes: 0,
            status: if reply.exited {
                neha_record_sql::store::background::BackgroundProcessStatus::Exited
            } else {
                neha_record_sql::store::background::BackgroundProcessStatus::Running
            },
            exit_code: reply.exit_code,
            created_at: now,
            updated_at: now,
            exited_at: reply.exited.then_some(now),
            expires_at: if start.hosted && !reply.exited {
                Some(
                    now.saturating_add(
                        i64::try_from(neha_computer::local::HOSTED_BACKGROUND_MAX_TTL.as_millis())
                            .unwrap_or(i64::MAX),
                    ),
                )
            } else {
                None
            },
            agent_tool,
            agent_session_id,
            conversation_snapshot: None,
        };
        if let Err(error) = self.store.insert_background_process(row.clone()).await {
            tracing::warn!(
                target: "neha::process",
                event = "process.row_write_failed",
                computer = %computer,
                error = %error,
                "a background process's durable row could not be written"
            );
            return Err(format!(
                "the Computer started the background process but this Space could not record it, so it was stopped: {error}"
            ));
        }
        if let (Some(launch), Some(secrets)) = (launch, self.secrets)
            && let Err(error) = neha_bot::process_events::store_launch_secrets(
                secrets,
                computer,
                &row.session_id,
                &launch,
            )
            .await
        {
            tracing::warn!(
                target: "neha::process",
                event = "process.secret_write_failed",
                computer = %computer,
                error = %error,
                "a background process's launch rules could not be stored; its output will be withheld after a restart"
            );
        }
        if let Some(plane) = self.plane {
            plane
                .links
                .notify_background_changed(computer, Some(start.acting));
            // A short watch can fire while this answer is still in flight: the
            // row now exists, so its wake must not be lost.
            if let Some(holder) = self.plane_holder() {
                neha_bot::process_events::flush_early_watch(holder, computer, &row.session_id)
                    .await;
            }
        }
        let start_collected_exit = reply.exited
            && reply.stdout.at_end
            && reply.stderr.at_end
            && !self
                .process_sessions()
                .peek_user_stopped(computer, &row.session_id);
        if !active && !start_collected_exit {
            // The process ended before its start answer registered it. The
            // exit is already durable, and the wake is owed if the start asked
            // for one (unless the start answer itself already delivered full
            // exit + EOF and no user stop occurred, in which case
            // `window_process_result` consumes the exit wake).
            if let Some(deps) = self
                .plane
                .as_ref()
                .and_then(|plane| plane.process_sessions().event_scope())
                .and_then(|scope| scope.upgrade())
            {
                neha_bot::process_events::wake_unregistered_exit(
                    &deps,
                    computer,
                    row.session_id.clone(),
                    "the process ended before the Space registered it",
                )
                .await;
            }
        }
        Ok(())
    }

    /// Undoes one background start whose durable row could not be written.
    ///
    /// The session was registered in memory before the row, so both the
    /// Computer and this process must forget it: the Computer is told to stop
    /// exactly this session (never a broader scope), any launch rules already
    /// sealed are removed, and the registry drops the entry. A failed stop
    /// leaves the process to the next `ProcessSync`, which treats a session
    /// with no durable row as an orphan and stops it.
    pub(super) async fn stop_unrecorded_background(
        &self,
        computer: Id,
        start: &BackgroundStart,
        reply: &neha_computer::ProcessReply,
    ) {
        if let Some(secrets) = self.secrets {
            neha_bot::process_events::delete_launch_secrets(secrets, computer, &reply.session)
                .await;
        }
        self.process_sessions()
            .forget_background(computer, &reply.session);
        if let Some(manager) = self.process_sessions().manager_if_any(computer) {
            manager.stop_scope(
                &self.bot.to_string(),
                Some(&start.owner_key),
                Some(&reply.session),
            );
            return;
        }
        let Some(plane) = &self.plane else {
            return;
        };
        let Some(channel) = plane.links.channel(computer) else {
            return;
        };
        channel.stop_process_scope(
            &self.bot.to_string(),
            Some(&start.owner_key),
            Some(&reply.session),
        );
    }

    /// Applies the session's withheld tail to one successful answer.
    pub(super) async fn window_process_result(
        &self,
        request: WindowProcessResult<'_>,
    ) -> ActionResult {
        let WindowProcessResult {
            computer,
            call,
            result,
            scrubber,
            launch,
            connection,
            owner_key,
        } = request;
        let Ok(reply) = serde_json::from_str::<neha_computer::ProcessReply>(&result.output.text)
        else {
            // A listing carries no stream output to window.
            return result;
        };
        let sessions = self.process_sessions();
        if matches!(call, neha_computer::ProcessCall::Start { .. }) {
            let Some(launch) = launch else {
                return ActionResult::failed(
                    "this session's startup rules are missing, so its answer was withheld",
                );
            };
            // A background start registered itself in `finish_process`; a
            // Run-bound one still registers here.
            if matches!(
                call,
                neha_computer::ProcessCall::Start {
                    background: false,
                    ..
                }
            ) && !sessions.opened(
                computer,
                self.bot,
                self.run,
                &reply.session,
                launch,
                connection,
            ) {
                // The connection that started the session was replaced before
                // its answer was registered: the Computer ended the session
                // with that connection, and nothing may be tracked under the
                // new one.
                return ActionResult::failed(
                    "the Computer reconnected before the session's start was answered, so the session is gone; start it again",
                );
            }
        }
        if reply.exited {
            if owner_key.is_some() {
                sessions.background_ended(computer, &reply.session);
            } else {
                sessions.ended(computer, self.run, &reply.session, connection);
            }
        }
        let conversation_read = matches!(
            call,
            neha_computer::ProcessCall::Read {
                view: neha_computer::ProcessReadView::Conversation,
                ..
            }
        );
        let mut reply = reply;
        if conversation_read {
            let context = self
                .conversation_context(computer, &reply.session, owner_key)
                .await;
            if let Some(turn) = reply.conversation.take() {
                let mut turn = turn;
                if let Some(context) = context.as_ref() {
                    neha::coding_conversation::sanitize_turn_prompt(
                        context.kind,
                        &mut turn,
                        &context.command_summary,
                    );
                } else {
                    // Without a remembered command, still apply the shared
                    // rule that clears an unexpanded shell expression prompt.
                    neha::coding_conversation::sanitize_turn_prompt(
                        neha::coding_conversation::CodingAgentKind::Dsh,
                        &mut turn,
                        "",
                    );
                }
                let mut turn = neha_bot::run::conversation::scrub_turn(&turn, scrubber);
                if turn.agent_session_id.is_none()
                    && let Some(session_id) = context
                        .as_ref()
                        .and_then(|context| context.agent_session_id.as_deref())
                {
                    let scrubbed = scrubber.text(session_id);
                    if neha::coding_conversation::is_safe_session_id(&scrubbed) {
                        turn.agent_session_id = Some(scrubbed);
                    }
                }
                if reply.exited {
                    neha_bot::run::conversation::clear_transient_live_fields(&mut turn);
                }
                let turn = neha_bot::run::conversation::fit_turn(turn);
                let note =
                    neha::coding_conversation::conversation_degradation_note(&turn, reply.exited);
                reply.conversation = Some(turn);
                if let Some(note) = note {
                    reply.note = merge_process_note(reply.note.take(), note);
                }
            } else {
                let note = reply
                    .note
                    .take()
                    .filter(|note| !note.trim().is_empty())
                    .unwrap_or_else(|| {
                        neha::coding_conversation::CONVERSATION_UNAVAILABLE_NOTE.to_owned()
                    });
                reply.note = Some(note);
            }
        } else {
            // A read validates any explicit cursor the Model passed and continues
            // from the Space's current model cursor when omitted; a start reads
            // from the beginning and a stop carries none.
            let expected = match call {
                neha_computer::ProcessCall::Start { .. } => (Some(0), Some(0)),
                neha_computer::ProcessCall::Read {
                    stdout_cursor,
                    stderr_cursor,
                    view,
                    ..
                } if view.is_stream() => (*stdout_cursor, *stderr_cursor),
                _ => (None, None),
            };
            if !reply.stdout.text.is_empty() || !reply.stderr.text.is_empty() {
                sessions.touch_output(computer, &reply.session);
            }
            reply = match sessions.windowed(computer, expected, reply, scrubber) {
                Ok(reply) => reply,
                Err(message) => return ActionResult::failed(message),
            };
            // A foreground `process_read` (stream drained to EOF or exited PTY
            // screen) or immediate-exit background `process_start` has already
            // delivered the process's final state to the Model, so consume the
            // trailing `notify_on_exit` wake rather than queueing a duplicate turn.
            let foreground_exit_collected = reply.exited
                && match call {
                    neha_computer::ProcessCall::Read { view, .. } if view.is_stream() => {
                        reply.stdout.at_end && reply.stderr.at_end
                    }
                    neha_computer::ProcessCall::Read { view, .. } if !view.is_stream() => {
                        reply.screen.is_some()
                    }
                    neha_computer::ProcessCall::Start {
                        background: true, ..
                    } => reply.stdout.at_end && reply.stderr.at_end,
                    _ => false,
                };
            if owner_key.is_some() && foreground_exit_collected {
                if let Some(holder) = self.plane_holder() {
                    neha_bot::process_events::mark_foreground_exit_collected(
                        holder,
                        computer,
                        &reply.session,
                        owner_key,
                        reply.exit_code,
                    )
                    .await;
                } else {
                    sessions.mark_exit_wake_consumed(computer, &reply.session);
                }
            }
        }
        // The rendered screen is not part of the stream window, so it is
        // scrubbed here, before serialization. Scrubbing the serialized JSON
        // instead would miss a short secret whose `"`, `\`, or newline
        // `serde_json` escapes first.
        if let Some(screen) = reply.screen.as_mut() {
            screen.content = scrubber.text(&screen.content);
        }
        if owner_key.is_some() {
            // A read or write may arm or spend the one-shot silence watch; the
            // durable row carries what the next list shows and what the wake
            // text explains.
            if let Some(secs) = process_call_watch(call)
                && !matches!(call, neha_computer::ProcessCall::Start { .. })
                && (!conversation_read || reply.conversation.is_some())
                && let Some(holder) = self.plane_holder()
            {
                // Pass `None` for `max_secs` so the durable row preserves the
                // process's configured base ceiling; adaptive backoff is
                // computed per re-arm from `(base_max, consecutive_auto_wakes)`
                // and snaps back when a human message resets the wake counter.
                neha_bot::process_events::record_watch_request(
                    holder,
                    computer,
                    &reply.session,
                    reply.watch_id,
                    Some(secs),
                    None,
                )
                .await;
            }
        }
        // A stop that left the process running keeps its record: the session
        // still holds the Computer awake and keeps its read window, so a later
        // stop or read finds it. Only an ended session gives them up.
        if matches!(call, neha_computer::ProcessCall::Stop { .. }) && reply.exited {
            if let Some(holder) = self.plane_holder() {
                neha_bot::process_events::stop_background(
                    holder,
                    computer,
                    &reply.session,
                    owner_key,
                )
                .await;
            }
            sessions.finished(computer, &reply.session);
        }
        if let neha_computer::ProcessCall::Start { command, .. } = call {
            sessions.set_agent_context(
                computer,
                &reply.session,
                session_agent_context(command, scrubber),
            );
            if neha::coding_conversation::command_masks_exit_code(command) {
                reply.note = merge_process_note(
                    reply.note.take(),
                    neha::coding_conversation::EXIT_CODE_MASKED_NOTE,
                );
            }
            if neha::coding_conversation::detect_coding_agent_command(command).is_some()
                && neha::coding_conversation::command_redirects_output(command)
            {
                reply.note = merge_process_note(
                    reply.note.take(),
                    neha::coding_conversation::REDIRECTED_OUTPUT_NOTE,
                );
            }
        }
        match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session's output: {error}"))
            }
        }
    }

    /// Merges the Computer's listing with the Space's durable metadata.
    async fn enrich_process_list(
        &self,
        computer: Id,
        result: ActionResult,
        owner_key: &str,
    ) -> ActionResult {
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
        else {
            return result;
        };
        let rows = neha_bot::process_events::owner_rows(self.store, self.bot, owner_key).await;
        let sessions = self.process_sessions();
        let entries = listed
            .sessions
            .iter()
            .map(|info| {
                let row = info
                    .background
                    .then(|| rows.iter().find(|row| row.session_id == info.session));
                let cursors = info
                    .background
                    .then(|| sessions.model_cursors(computer, &info.session));
                neha_bot::process_events::listing_entry(
                    info,
                    row.flatten(),
                    cursors,
                    sessions.last_output_age_secs(computer, &info.session),
                )
            })
            .collect::<Vec<_>>();
        let conversation_background = listed
            .sessions
            .iter()
            .filter(|info| info.background && !info.exited)
            .count();
        let computer_owner = self
            .state
            .read()
            .ok()
            .and_then(|state| state.computers.get(&computer).map(|view| view.owner));
        let shared_non_owner = computer_owner.is_some_and(|owner| self.acting != owner);
        let capacity = match self.store.background_processes_for_computer(computer).await {
            Ok(rows) => {
                let mut computer_background = 0;
                let mut user_running = 0;
                for row in &rows {
                    if row.status
                        == neha_record_sql::store::background::BackgroundProcessStatus::Running
                    {
                        computer_background += 1;
                        if row.acting_user_id == self.acting {
                            user_running += 1;
                        }
                    }
                }
                let mut computer_capacity = serde_json::json!({"running": computer_background});
                if let Some(limit) = listed.computer_background_limit {
                    computer_capacity["limit"] = serde_json::json!(limit);
                }
                let mut capacity = serde_json::json!({
                    "conversation_background": {
                        "running": conversation_background,
                    },
                    "computer_background": computer_capacity,
                });
                if shared_non_owner {
                    capacity["user_shared_background"] = serde_json::json!({
                        "running": user_running,
                        "limit": MAX_SHARED_USER_BACKGROUND_PER_COMPUTER,
                    });
                }
                Some(capacity)
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::process",
                    event = "process.capacity_read_failed",
                    computer = %computer,
                    error = %error,
                    "could not read background process capacity; omitting capacity from the listing"
                );
                None
            }
        };
        let mut payload = serde_json::json!({"sessions": entries});
        if let Some(capacity) = capacity {
            payload["capacity"] = capacity;
        }
        match serde_json::to_string(&payload) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session listing: {error}"))
            }
        }
    }

    /// Resolves the coding-agent context one conversation read needs.
    async fn conversation_context(
        &self,
        computer: Id,
        session: &str,
        owner_key: Option<&str>,
    ) -> Option<neha_bot::process_sessions::SessionAgentContext> {
        if let Some(context) = self.process_sessions().agent_context(computer, session) {
            return Some(context);
        }
        let row = self
            .store
            .background_process(computer, session.to_owned())
            .await
            .ok()
            .flatten()?;
        if owner_key.is_some_and(|owner_key| row.owner_key != owner_key) {
            return None;
        }
        neha_bot::process_sessions::session_agent_context_from_row(&row)
    }
}
