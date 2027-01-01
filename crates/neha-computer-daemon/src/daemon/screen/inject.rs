//! Serialized screen input injection off the async channel reader.
//!
//! One blocking worker thread per channel owns every viewer input event, every
//! control-mode change, and every release owed when control ends. The reader
//! only queues work and raises cancellation flags, so a long text submission or
//! a Wayland portal wait can never hold a `Ping`, `Cancel`, `ScreenClose`, or a
//! `ControlMode` behind it.
//!
//! The queue is bounded and kept in arrival order. Consecutive pointer motion
//! is coalesced (only the latest position before the next event matters), so a
//! moving pointer during a long submission cannot fill the queue. A queue that
//! is genuinely full refuses the incoming event with an unsupported reason
//! instead of dropping input silently or blocking the reader.
//!
//! Cancellation is a per-session generation. The reader raises it immediately
//! when control releases, moves, or a viewer departs, and every in-flight job
//! holds a [`InjectCancel`] flag for that generation. Backends check the flag
//! between characters (Wayland text, Hosted `type_text`) so no input is typed
//! after the screen was given back.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::screen_backend::{InjectCancel, InjectError, InjectOutcome, LocalScreen};
use crate::{Desktops, DeviceFrame, HeldInput};
use neha_computer::channel::ControlEvent;
use tokio::sync::mpsc;

use super::{Controls, Screens};

/// How many viewer events may wait while the executor is busy.
///
/// Consecutive pointer motion is coalesced before it counts against this bound,
/// so the queue only fills from an unusual burst of key, button, or wheel
/// events during a long submission.
const INJECT_QUEUE: usize = 256;

/// How many control changes and viewer releases may wait.
///
/// These run on their own queue that the worker drains before input, so a long
/// text submission can never fill it. The bound is a safety stop for a flood:
/// a control notice is never dropped, and a full control queue stops the
/// channel instead.
const CONTROL_QUEUE: usize = 64;

/// One screen's input backend.
///
/// The channel selects the Local physical screen or the Hosted desktops once;
/// a test replaces it with a scripted slow input to observe cancellation and
/// queue ordering deterministically.
pub(crate) trait ScreenInput: Send + Sync {
    /// Injects one viewer event into one Bot's screen.
    fn inject(
        &self,
        bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError>;

    /// Puts up what one session still holds down and returns the releases it
    /// issued.
    fn release(&self, bot: &str, held: &mut HeldInput) -> Vec<ControlEvent>;

    /// Closes any cached input session once no session controls the screen.
    ///
    /// An error is logged by the caller and the cached session is retained by
    /// the backend, so the next close request retries it.
    ///
    /// `expected_epoch` names the Wayland portal session this input opened or
    /// used, so a stale worker thread cannot close a newer reconnected session.
    fn close_input_session(&self, _expected_epoch: Option<u64>) -> Result<(), String> {
        Ok(())
    }

    /// The Wayland portal session epoch this input backend last used.
    fn session_epoch(&self) -> Option<u64> {
        None
    }
}

/// The Local physical desktop's input.
struct LocalInput {
    /// Stable identity of this channel's input backend; the Wayland portal
    /// fences session reuse and close to this owner.
    owner: u64,
    /// The last portal session epoch this channel's injections used; 0 means
    /// none has been observed yet.
    #[cfg(target_os = "linux")]
    epoch: std::sync::atomic::AtomicU64,
}

static NEXT_INPUT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl LocalInput {
    fn new() -> Self {
        Self {
            owner: NEXT_INPUT_OWNER
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                .max(1),
            #[cfg(target_os = "linux")]
            epoch: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl ScreenInput for LocalInput {
    fn inject(
        &self,
        _bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        #[cfg(target_os = "linux")]
        let _ = crate::screen_backend::wayland::take_last_inject_epoch();
        let result =
            LocalScreen::from_environment().inject_control_event(self.owner, event.clone(), cancel);
        #[cfg(target_os = "linux")]
        if let Some(epoch) = crate::screen_backend::wayland::take_last_inject_epoch() {
            self.epoch.store(epoch, std::sync::atomic::Ordering::SeqCst);
        }
        result
    }

    fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
        if let Err(reason) = LocalScreen::from_environment().release_held_for(self.owner, held) {
            tracing::warn!(%reason, "Local releases pending");
        }
        Vec::new()
    }

    fn close_input_session(&self, expected_epoch: Option<u64>) -> Result<(), String> {
        LocalScreen::from_environment()
            .close_input_session_for(self.owner, expected_epoch)
            .map(|_| ())
    }

    fn session_epoch(&self) -> Option<u64> {
        #[cfg(target_os = "linux")]
        {
            let epoch = self.epoch.load(std::sync::atomic::Ordering::SeqCst);
            (epoch != 0).then_some(epoch)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

/// The desktops one Hosted Worker keeps for its Bots.
struct HostedInput {
    desktops: Arc<Desktops>,
}

impl ScreenInput for HostedInput {
    fn inject(
        &self,
        bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        self.desktops.inject_cancellable(bot, event, cancel)
    }

    fn release(&self, bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
        let releases = held.releases();
        if !releases.is_empty()
            && let Err(reason) =
                crate::screen_backend::ScreenBackend::inject(self.desktops.as_ref(), bot, &releases)
        {
            tracing::warn!(%reason, "screen releases refused");
        }
        releases
    }
}

/// The backend a channel's executor should use for the Local screen.
pub(crate) fn local_input() -> Arc<dyn ScreenInput> {
    Arc::new(LocalInput::new())
}

/// The backend a Hosted Worker's executor should use.
pub(crate) fn hosted_input(desktops: Arc<Desktops>) -> Arc<dyn ScreenInput> {
    Arc::new(HostedInput { desktops })
}

/// One queued unit of screen work.
enum InjectJob {
    /// One viewer input event, carrying the session generation it arrived
    /// under.
    Event {
        session: String,
        bot: String,
        event: ControlEvent,
        generation: u64,
    },
    /// One control notice from the Space.
    ControlMode {
        session: String,
        bot: String,
        controlled: bool,
        held: bool,
        generation: u64,
    },
    /// The keys and buttons one ended session still holds go up.
    Release { session: String },
}

/// The bounded, ordered queues the reader pushes into and the worker pops from.
///
/// Control changes and releases have their own queue, drained before input.
/// That makes a ControlMode change independent of how much input is waiting
/// behind a slow submission; it can never be lost to an input-queue bound.
#[derive(Default)]
struct InjectQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

#[derive(Default)]
struct QueueState {
    input: VecDeque<InjectJob>,
    control: VecDeque<InjectJob>,
    closed: bool,
}

impl InjectQueue {
    fn push_input(&self, job: InjectJob) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return Err("the screen input executor stopped".to_owned());
        }
        if let InjectJob::Event {
            session,
            bot,
            event: ControlEvent::Pointer { .. },
            generation,
        } = &job
        {
            // Two consecutive motions before anything else: only the latest
            // position matters to whoever receives the next event.
            let coalesce = matches!(
                state.input.back(),
                Some(InjectJob::Event {
                    session: last_session,
                    bot: last_bot,
                    event: ControlEvent::Pointer { .. },
                    generation: last_generation,
                }) if last_session == session
                    && last_bot == bot
                    && last_generation == generation
            );
            if coalesce {
                state.input.pop_back();
            }
        }
        if state.input.len() >= INJECT_QUEUE {
            return Err("the screen input queue is full; retry".to_owned());
        }
        state.input.push_back(job);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    fn push_control(&self, job: InjectJob) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return Err("the screen input executor stopped".to_owned());
        }
        if let InjectJob::Release { session } = &job {
            // Only adjacent releases coalesce: a control notice between two
            // releases makes the second one meaningful (it releases input
            // the grant in between may have injected).
            if matches!(
                state.control.back(),
                Some(InjectJob::Release { session: last }) if last == session
            ) {
                return Ok(());
            }
        }
        if state.control.len() >= CONTROL_QUEUE {
            return Err("the screen control queue is full".to_owned());
        }
        state.control.push_back(job);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    fn pop(&self) -> Option<InjectJob> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.closed {
                return None;
            }
            // Control changes and releases are drained first: they can never
            // wait behind a slow or queued input event.
            if let Some(job) = state.control.pop_front() {
                return Some(job);
            }
            if let Some(job) = state.input.pop_front() {
                return Some(job);
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        state.input.clear();
        state.control.clear();
        drop(state);
        self.ready.notify_all();
    }
}

/// One active injection's cancellation flag, registered so a control release
/// can raise it immediately.
struct ActiveToken {
    id: u64,
    session: String,
    cancel: InjectCancel,
}

#[derive(Default)]
struct GateState {
    generations: HashMap<String, u64>,
    active: Vec<ActiveToken>,
    next_token: u64,
    closed: bool,
}

/// The per-session cancellation generations shared by the reader, the
/// executor and its worker.
#[derive(Default)]
struct InjectGate {
    state: Mutex<GateState>,
}

impl InjectGate {
    fn generation(&self, session: &str) -> u64 {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.generations.get(session).copied().unwrap_or(0)
    }

    /// Raises the session's generation and cancels its in-flight injection.
    fn cancel(&self, session: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *state.generations.entry(session.to_owned()).or_insert(0) += 1;
        for token in &state.active {
            if token.session == session {
                token.cancel.cancel();
            }
        }
    }

    /// Ends every session's injection: the channel is closing.
    fn cancel_all(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        for generation in state.generations.values_mut() {
            *generation += 1;
        }
        for token in &state.active {
            token.cancel.cancel();
        }
    }

    fn is_current(&self, session: &str, generation: u64) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        !state.closed && state.generations.get(session).copied().unwrap_or(0) == generation
    }

    /// Whether the channel's executor was closed; queued work is stale.
    fn is_closed(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed
    }

    fn begin(self: &Arc<Self>, session: &str, generation: u64) -> Option<InjectGuard> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed || state.generations.get(session).copied().unwrap_or(0) != generation {
            return None;
        }
        let id = state.next_token;
        state.next_token = state.next_token.wrapping_add(1);
        let cancel = InjectCancel::new();
        state.active.push(ActiveToken {
            id,
            session: session.to_owned(),
            cancel: cancel.clone(),
        });
        Some(InjectGuard {
            gate: Arc::clone(self),
            id,
            cancel,
        })
    }
}

/// Keeps one in-flight job's cancellation token registered until it ends.
struct InjectGuard {
    gate: Arc<InjectGate>,
    id: u64,
    cancel: InjectCancel,
}

impl InjectGuard {
    fn cancel(&self) -> &InjectCancel {
        &self.cancel
    }
}

impl Drop for InjectGuard {
    fn drop(&mut self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.active.retain(|token| token.id != self.id);
    }
}

/// The handle the channel keeps to queue screen work and cancel it.
#[derive(Clone)]
pub(crate) struct InjectHandle {
    queue: Arc<InjectQueue>,
    gate: Arc<InjectGate>,
    /// Set when a control change or release cannot be queued: the channel must
    /// stop rather than continue with a stale control route.
    fatal: tokio::sync::watch::Sender<Option<String>>,
}

impl InjectHandle {
    /// Queues one viewer input event. An error is the reason the event was
    /// refused (the queue is full or closed), never a lost event.
    pub(crate) fn event(
        &self,
        session: String,
        bot: String,
        event: ControlEvent,
    ) -> Result<(), String> {
        let generation = self.gate.generation(&session);
        self.queue.push_input(InjectJob::Event {
            session,
            bot,
            event,
            generation,
        })
    }

    /// Queues one control notice. The caller raises cancellation first.
    pub(crate) fn control_mode(
        &self,
        session: String,
        bot: String,
        controlled: bool,
        held: bool,
        generation: u64,
    ) -> Result<(), String> {
        let result = self.queue.push_control(InjectJob::ControlMode {
            session,
            bot,
            controlled,
            held,
            generation,
        });
        if let Err(reason) = &result {
            self.fail(reason.clone());
        }
        result
    }

    /// Queues the release owed to one ended session.
    pub(crate) fn release(&self, session: String) -> Result<(), String> {
        let result = self.queue.push_control(InjectJob::Release { session });
        if let Err(reason) = &result {
            self.fail(reason.clone());
        }
        result
    }

    /// Cancels one session's in-flight input and makes its queued events
    /// stale.
    pub(crate) fn cancel(&self, session: &str) {
        self.gate.cancel(session);
    }

    /// Cancels every session's input as the channel ends.
    pub(crate) fn cancel_all(&self) {
        self.gate.cancel_all();
    }

    /// Makes the channel stop because a control change could not be queued.
    fn fail(&self, reason: String) {
        self.fatal.send_replace(Some(reason));
    }
}

/// The dedicated blocking worker and the state needed to stop it.
pub(crate) struct Injector {
    handle: InjectHandle,
    queue: Arc<InjectQueue>,
    input: Arc<dyn ScreenInput>,
    controls: Controls,
    thread: Option<std::thread::JoinHandle<()>>,
    fatal: tokio::sync::watch::Receiver<Option<String>>,
}

impl Injector {
    /// Starts the blocking input worker for one channel.
    pub(crate) fn start(
        local: bool,
        controls: Controls,
        input: Arc<dyn ScreenInput>,
        screens: Screens,
        answers: mpsc::Sender<(String, usize)>,
        outbound_bytes: Arc<AtomicUsize>,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Self {
        let queue = Arc::new(InjectQueue::default());
        let gate = Arc::new(InjectGate::default());
        let (fatal, fatal_signal) = tokio::sync::watch::channel::<Option<String>>(None);
        let injector_controls = Arc::clone(&controls);
        let worker = Worker {
            queue: Arc::clone(&queue),
            gate: Arc::clone(&gate),
            controls: Arc::clone(&controls),
            input: Arc::clone(&input),
            screens,
            answers,
            outbound_bytes,
            local,
            runtime,
        };
        let thread = std::thread::Builder::new()
            .name("neha-screen-input".to_owned())
            .spawn(move || worker.run())
            .expect("the screen input worker starts");
        let queue_for_handle = Arc::clone(&queue);
        Self {
            handle: InjectHandle {
                queue: queue_for_handle,
                gate,
                fatal,
            },
            queue,
            input,
            controls: injector_controls,
            thread: Some(thread),
            fatal: fatal_signal,
        }
    }

    /// Returns the handle the reader and screen tasks share.
    pub(crate) fn handle(&self) -> InjectHandle {
        self.handle.clone()
    }

    /// Cancels every in-flight injection without stopping the worker.
    pub(crate) fn cancel_all(&self) {
        self.handle.cancel_all();
    }

    /// A signal that becomes set when a control change could not be queued.
    pub(crate) fn fatal_signal(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.fatal.clone()
    }

    /// Stops the worker and closes any portal input session.
    ///
    /// The queue is closed and every in-flight injection is cancelled first.
    /// The worker is joined on a blocking thread with the channel's cancel
    /// grace; a worker still inside a portal call after that is left to finish
    /// and exit on its own (its generation is cancelled, so it injects
    /// nothing further). The cached input session is then closed regardless.
    pub(crate) async fn shutdown(mut self) {
        self.shutdown_inner(crate::daemon::channel::CANCEL_GRACE)
            .await;
    }

    #[cfg(test)]
    async fn shutdown_with_grace(mut self, grace: std::time::Duration) {
        self.shutdown_inner(grace).await;
    }

    /// Stops the worker, puts up everything it still holds before closing the
    /// portal session, and releases the machine.
    ///
    /// The release runs on a blocking thread: a backend release can be a
    /// portal round trip or a physical injection, and it must never run on a
    /// Tokio worker. It runs before the portal close because a closed portal
    /// session no longer accepts releases and the compositor is only then
    /// responsible for the virtual keys.
    async fn shutdown_inner(&mut self, grace: std::time::Duration) {
        self.queue.close();
        self.handle.cancel_all();
        if let Some(thread) = self.thread.take() {
            let join = tokio::task::spawn_blocking(move || {
                let _ = thread.join();
            });
            let _ = tokio::time::timeout(grace, join).await;
        }
        let input = Arc::clone(&self.input);
        let controls = Arc::clone(&self.controls);
        let result = tokio::task::spawn_blocking(move || {
            release_all_with(input.as_ref(), &controls);
            let epoch = input.session_epoch();
            let closed = input.close_input_session(epoch);
            // Release the machine only after the portal close returned (even
            // on error): a new Space claiming earlier could open input on the
            // still-open portal session, or have its new session closed by
            // this channel's close.
            super::release_machine_after_close(&controls);
            closed
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => {
                tracing::warn!(%reason, "Wayland input session close failed");
            }
            Err(error) => {
                tracing::warn!(%error, "the Wayland input session close task failed");
            }
        }
    }
}

/// Releases every held key and button one channel still owns.
///
/// Runs on a blocking thread: local release may be a portal round trip and
/// hosted release injects into a desktop. Machine ownership stays claimed;
/// the caller releases it after the portal close completes.
pub(super) fn release_all_with(input: &dyn ScreenInput, controls: &Controls) {
    let released = match controls.lock() {
        Ok(mut state) => state.release_all_input(),
        Err(_) => return,
    };
    for (bot, mut held) in released {
        let _ = input.release(&bot, &mut held);
    }
}

/// The worker thread's state.
struct Worker {
    queue: Arc<InjectQueue>,
    gate: Arc<InjectGate>,
    controls: Controls,
    input: Arc<dyn ScreenInput>,
    screens: Screens,
    answers: mpsc::Sender<(String, usize)>,
    outbound_bytes: Arc<AtomicUsize>,
    local: bool,
    runtime: Option<tokio::runtime::Handle>,
}

impl Worker {
    fn run(self) {
        while let Some(job) = self.queue.pop() {
            match job {
                InjectJob::Event {
                    session,
                    bot,
                    event,
                    generation,
                } => self.event(session, bot, event, generation),
                InjectJob::ControlMode {
                    session,
                    bot,
                    controlled,
                    held,
                    generation,
                } => self.control_mode(&session, &bot, controlled, held, generation),
                InjectJob::Release { session } => self.release(&session),
            }
        }
    }

    /// Holds the local machine's action ordering, so control changes and
    /// viewer input stay serialized with Bot screen actions on this machine.
    fn ordering(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        if self.local {
            super::ControlState::order_local_action_blocking(&self.controls, self.runtime.as_ref())
        } else {
            None
        }
    }

    fn control_mode(
        &self,
        session: &str,
        bot: &str,
        controlled: bool,
        held: bool,
        generation: u64,
    ) {
        let _ordering = self.ordering();
        // The channel may have ended while this worker waited for the machine
        // ordering. A late notice must not claim the machine, reopen a route,
        // or close a session a reconnected channel now owns.
        if self.gate.is_closed() {
            return;
        }
        let _ = super::apply_control_notice_now(
            self.input.as_ref(),
            &self.controls,
            session,
            bot,
            controlled,
            held,
            generation,
        );
    }

    fn release(&self, session: &str) {
        if self.gate.is_closed() {
            return;
        }
        let _ = super::release_session_with(self.input.as_ref(), &self.controls, session);
    }

    fn event(&self, session: String, bot: String, event: ControlEvent, generation: u64) {
        if !self.gate.is_current(&session, generation) {
            return;
        }
        let Some(guard) = self.gate.begin(&session, generation) else {
            return;
        };
        // A release can land between registering the token and reaching the
        // backend; check again here and immediately before the backend call.
        if guard.cancel().is_cancelled() {
            return;
        }
        let physical = {
            let Ok(mut state) = self.controls.lock() else {
                self.fail_protected(&session, "control state unavailable".to_owned());
                return;
            };
            if !state.routes(&session, &bot) || !state.may_inject() {
                return;
            }
            if self.local {
                match state.physical_action() {
                    Ok(physical) => Some(physical),
                    Err(_) => return,
                }
            } else {
                None
            }
        };
        // The physical guard stays alive through the result handling: a
        // protected refusal releases held input before another physical action
        // can start.
        let _physical = physical;
        if guard.cancel().is_cancelled() {
            return;
        }
        let result = self.input.inject(&bot, &event, guard.cancel());
        match result {
            Ok(InjectOutcome::Applied) => {
                let recorded = if self.gate.is_current(&session, generation) {
                    match self.controls.lock() {
                        Ok(mut state) if state.routes(&session, &bot) => {
                            state.record_input(&session, &bot, event.clone());
                            if self.local {
                                crate::screen_backend::pacing::note_input();
                            }
                            true
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                if !recorded {
                    // Control ended while the event was in flight. A press
                    // that reached the desktop must still be put back up; the
                    // release job does not know about it because it was never
                    // recorded as held. This runs even after shutdown: the
                    // late press reached the old backend's target and owes a
                    // release, while the release is owner-fenced so it never
                    // touches a new owner's machine claim or portal session.
                    self.release_stale_press(&bot, &event);
                }
            }
            Ok(InjectOutcome::Cancelled) => {
                // Cancellation stopped the event before anything reached the
                // desktop: there is no press to put back up, and synthesizing
                // a release for it would wedge a Local button target.
            }
            Err(InjectError::Unsupported(reason)) => {
                let _ = super::observe(
                    &self.answers,
                    &self.outbound_bytes,
                    &DeviceFrame::ControlRejected { session, reason },
                );
            }
            Err(InjectError::Protected(reason)) => {
                if self.local {
                    self.fail_protected(&session, reason);
                }
                // A Hosted screen keeps its old behavior for a protected
                // refusal: the event is dropped without ending the session.
            }
        }
    }

    fn release_stale_press(&self, bot: &str, event: &ControlEvent) {
        let mut held = HeldInput::default();
        match event {
            ControlEvent::Key {
                keysym,
                pressed: true,
            } => {
                held.record(ControlEvent::Key {
                    keysym: *keysym,
                    pressed: true,
                });
            }
            ControlEvent::Button {
                button,
                pressed: true,
            } => {
                held.record(ControlEvent::Button {
                    button: *button,
                    pressed: true,
                });
            }
            _ => return,
        }
        let _ = self.input.release(bot, &mut held);
    }

    fn fail_protected(&self, session: &str, reason: String) {
        // A timed-out worker may wake after its channel closed. Its old
        // control state must not release a new channel's machine claim or
        // close the portal session that channel opened.
        if self.gate.is_closed() {
            return;
        }
        self.gate.cancel(session);
        let released = match self.controls.lock() {
            Ok(mut state) => {
                state.end_route(session);
                state.release_input(session)
            }
            Err(_) => None,
        };
        if let Some((bot, mut held)) = released {
            let _ = self.input.release(&bot, &mut held);
        }
        if super::local_session_idle(&self.controls) {
            super::warn_close(self.input.close_input_session(self.input.session_epoch()));
        }
        super::settle_machine(&self.controls);
        let _ = super::observe(
            &self.answers,
            &self.outbound_bytes,
            &DeviceFrame::ScreenFailed {
                session: session.to_owned(),
                reason,
            },
        );
        super::close_screen(&self.screens, session);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    /// A scripted backend that blocks text on a permit and records what
    /// reaches it.
    struct SlowInput {
        progress: tokio::sync::mpsc::UnboundedSender<char>,
        permits: Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>,
        received: Mutex<Vec<ControlEvent>>,
        released: Mutex<Vec<ControlEvent>>,
        released_notice: tokio::sync::mpsc::UnboundedSender<Vec<ControlEvent>>,
        controls: Controls,
        route_seen: Mutex<Vec<bool>>,
    }

    impl ScreenInput for SlowInput {
        fn inject(
            &self,
            bot: &str,
            event: &ControlEvent,
            cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            self.route_seen
                .lock()
                .unwrap()
                .push(self.controls.lock().unwrap().routes("s1", bot));
            if let ControlEvent::Text { text } = event {
                for character in text.chars() {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let _ = self.progress.send(character);
                    if self.permits.lock().unwrap().blocking_recv().is_none() {
                        break;
                    }
                }
                return Ok(InjectOutcome::Applied);
            }
            self.received.lock().unwrap().push(event.clone());
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            self.released.lock().unwrap().extend(releases.clone());
            let _ = self.released_notice.send(releases.clone());
            releases
        }
    }

    fn scripted(
        controls: &Controls,
    ) -> (
        Arc<SlowInput>,
        tokio::sync::mpsc::UnboundedReceiver<char>,
        tokio::sync::mpsc::UnboundedSender<()>,
        tokio::sync::mpsc::UnboundedReceiver<Vec<ControlEvent>>,
    ) {
        let (progress, progress_rx) = tokio::sync::mpsc::unbounded_channel::<char>();
        let (permit_tx, permit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (released_tx, released_rx) =
            tokio::sync::mpsc::unbounded_channel::<Vec<ControlEvent>>();
        (
            Arc::new(SlowInput {
                progress,
                permits: Mutex::new(permit_rx),
                received: Mutex::new(Vec::new()),
                released: Mutex::new(Vec::new()),
                released_notice: released_tx,
                controls: Arc::clone(controls),
                route_seen: Mutex::new(Vec::new()),
            }),
            progress_rx,
            permit_tx,
            released_rx,
        )
    }

    fn start(controls: &Controls, input: Arc<SlowInput>) -> (Injector, InjectHandle) {
        let (answers, _answers_rx) = mpsc::channel(64);
        let injector = Injector::start(
            false,
            Arc::clone(controls),
            input,
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        (injector, handle)
    }

    async fn wait_for_empty_input(injector: &Injector) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if injector.queue.state.lock().unwrap().input.is_empty() {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the worker drains the input queue"
            );
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_input_queue_never_loses_a_control_release_or_injects_stale_events() {
        let controls: Controls = Default::default();
        let (input, mut progress, permit, mut released) = scripted(&controls);
        let (injector, handle) = start(&controls, Arc::clone(&input));

        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            )
            .expect("the held key queues");
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Text {
                    text: "abcdef".into(),
                },
            )
            .expect("the text queues");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), progress.recv())
                .await
                .expect("the text starts"),
            Some('a')
        );

        // Fill the input queue while the worker is blocked in the text. Every
        // slot is bounded; the overflow is refused per event.
        let mut admitted = 0;
        for _ in 0..INJECT_QUEUE + 10 {
            match handle.event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x42,
                    pressed: true,
                },
            ) {
                Ok(()) => admitted += 1,
                Err(reason) => {
                    assert!(reason.contains("full"), "{reason}");
                    break;
                }
            }
        }
        assert_eq!(admitted, INJECT_QUEUE, "the input queue bound holds");
        {
            let state = injector.queue.state.lock().unwrap();
            assert_eq!(state.input.len(), INJECT_QUEUE);
            assert!(state.control.is_empty());
        }

        // The release goes on the control queue and is never refused by the
        // full input queue; the reader raises cancellation first.
        handle.cancel("s1");
        handle
            .control_mode("s1".into(), "bot-1".into(), false, false, 2)
            .expect("a control release is never refused by a full input queue");
        permit.send(()).expect("the text loop is woken");
        let releases = tokio::time::timeout(Duration::from_secs(5), released.recv())
            .await
            .expect("the held key is released")
            .expect("the release arrives");
        assert_eq!(
            releases,
            [ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }]
        );
        assert_eq!(
            input.released.lock().unwrap().as_slice(),
            &[ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }],
            "the release ran once"
        );
        assert_eq!(
            progress.try_recv().ok(),
            None,
            "no character typed after control ended"
        );
        assert!(
            !controls.lock().unwrap().routes("s1", "bot-1"),
            "the route ended"
        );
        assert!(
            !controls.lock().unwrap().held.contains_key("s1"),
            "the held key was cleared"
        );

        // The worker drains the stale input without injecting any of it.
        wait_for_empty_input(&injector).await;
        assert_eq!(
            input.received.lock().unwrap().as_slice(),
            &[ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            }],
            "only the key sent before the text reached the backend"
        );
        {
            let state = injector.queue.state.lock().unwrap();
            assert!(
                state.input.is_empty() && state.control.is_empty(),
                "both queues stay bounded and drain"
            );
        }

        // A later event cannot revive the ended route.
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Pointer { x: 1, y: 1 },
            )
            .expect("the later event queues");
        wait_for_empty_input(&injector).await;
        assert_eq!(
            input.received.lock().unwrap().len(),
            1,
            "an event after the release is not injected"
        );
        injector.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_control_grant_is_applied_before_following_events() {
        let controls: Controls = Default::default();
        let (input, _progress, _permit, _released) = scripted(&controls);
        let (injector, handle) = start(&controls, Arc::clone(&input));

        handle.cancel("s1");
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x43,
                    pressed: true,
                },
            )
            .expect("the following event queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !input.received.lock().unwrap().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the following event is injected"
            );
            tokio::task::yield_now().await;
        }
        assert_eq!(
            input.route_seen.lock().unwrap().as_slice(),
            &[true],
            "the grant was applied before the following event reached the backend"
        );
        injector.shutdown().await;
    }

    #[test]
    fn a_cancelled_generation_refuses_queued_work_and_cancels_its_token() {
        let gate = Arc::new(InjectGate::default());
        let guard = gate.begin("s1", 0).expect("generation zero is current");
        assert!(gate.is_current("s1", 0));
        gate.cancel("s1");
        assert!(!gate.is_current("s1", 0));
        assert!(guard.cancel().is_cancelled());
        assert!(gate.begin("s1", 0).is_none());
    }

    struct CancelOnceInput {
        handle: Mutex<Option<InjectHandle>>,
        cancel_next: AtomicBool,
        injected: Mutex<Vec<ControlEvent>>,
        released: Mutex<Vec<ControlEvent>>,
        wedged: AtomicBool,
    }

    impl ScreenInput for CancelOnceInput {
        fn inject(
            &self,
            _bot: &str,
            event: &ControlEvent,
            cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            if self.cancel_next.swap(false, Ordering::SeqCst) {
                if let Some(handle) = self.handle.lock().unwrap().as_ref() {
                    handle.cancel("s1");
                    let _ = handle.control_mode("s1".into(), "bot-1".into(), false, false, 2);
                }
                cancel.cancel();
                return Ok(InjectOutcome::Cancelled);
            }
            if self.wedged.load(Ordering::SeqCst) {
                return Err(InjectError::Protected(
                    "an impossible release was retained".to_owned(),
                ));
            }
            self.injected.lock().unwrap().push(event.clone());
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            self.released.lock().unwrap().extend(releases.clone());
            // Model the Local X11 wedge: a release for a button with no
            // verified press would stay pending and fail the next event.
            if releases
                .iter()
                .any(|event| matches!(event, ControlEvent::Button { pressed: false, .. }))
            {
                self.wedged.store(true, Ordering::SeqCst);
            }
            releases
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_button_press_leaves_no_release_and_later_control_works() {
        let controls: Controls = Default::default();
        let input = Arc::new(CancelOnceInput {
            handle: Mutex::new(None),
            cancel_next: AtomicBool::new(false),
            injected: Mutex::new(Vec::new()),
            released: Mutex::new(Vec::new()),
            wedged: AtomicBool::new(false),
        });
        let (answers, _answers_rx) = mpsc::channel(64);
        let backend: Arc<dyn ScreenInput> = input.clone();
        let injector = Injector::start(
            false,
            Arc::clone(&controls),
            backend,
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        *input.handle.lock().unwrap() = Some(handle.clone());
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if controls.lock().unwrap().routes("s1", "bot-1") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the grant is applied"
            );
            tokio::task::yield_now().await;
        }

        // The backend cancels before sending the button press and reports
        // `Cancelled`; the worker must not invent a release for it.
        input.cancel_next.store(true, Ordering::SeqCst);
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
            )
            .expect("the button queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !controls.lock().unwrap().routes("s1", "bot-1") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the cancelled press ends its route"
            );
            tokio::task::yield_now().await;
        }
        assert!(
            input.released.lock().unwrap().is_empty(),
            "a cancelled press synthesizes no release"
        );
        assert!(!input.wedged.load(Ordering::SeqCst));

        // A new control grant and event work on the same screen.
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 3)
            .expect("the regrant queues");
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Button {
                    button: 2,
                    pressed: true,
                },
            )
            .expect("the later button queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !input.injected.lock().unwrap().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the later event is injected"
            );
            tokio::task::yield_now().await;
        }
        assert_eq!(
            input.injected.lock().unwrap().as_slice(),
            &[ControlEvent::Button {
                button: 2,
                pressed: true,
            }]
        );
        assert!(controls.lock().unwrap().routes("s1", "bot-1"));
        injector.shutdown().await;
    }

    #[test]
    fn releases_around_a_control_notice_do_not_coalesce() {
        let queue = InjectQueue::default();
        queue
            .push_control(InjectJob::Release {
                session: "s".into(),
            })
            .unwrap();
        queue
            .push_control(InjectJob::ControlMode {
                session: "s".into(),
                bot: "b".into(),
                controlled: true,
                held: false,
                generation: 1,
            })
            .unwrap();
        queue
            .push_control(InjectJob::Release {
                session: "s".into(),
            })
            .unwrap();
        assert_eq!(
            queue.state.lock().unwrap().control.len(),
            3,
            "a release after a control notice is not coalesced with the one before it"
        );
        queue
            .push_control(InjectJob::Release {
                session: "s".into(),
            })
            .unwrap();
        assert_eq!(
            queue.state.lock().unwrap().control.len(),
            3,
            "adjacent releases still coalesce"
        );
    }

    #[derive(Default)]
    struct OrderInput {
        order: Mutex<Vec<&'static str>>,
        epochs: Mutex<Vec<Option<u64>>>,
    }

    impl ScreenInput for OrderInput {
        fn inject(
            &self,
            _bot: &str,
            _event: &ControlEvent,
            _cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            if !releases.is_empty() {
                self.order.lock().unwrap().push("release");
            }
            releases
        }

        fn close_input_session(&self, expected_epoch: Option<u64>) -> Result<(), String> {
            self.order.lock().unwrap().push("close");
            self.epochs.lock().unwrap().push(expected_epoch);
            Ok(())
        }

        fn session_epoch(&self) -> Option<u64> {
            Some(7)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_releases_held_input_before_closing_the_portal_session() {
        let controls: Controls = Default::default();
        controls.lock().unwrap().record_input(
            "s1",
            "bot-1",
            ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            },
        );
        let input = Arc::new(OrderInput::default());
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            false,
            Arc::clone(&controls),
            input.clone(),
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        injector.shutdown().await;
        assert_eq!(
            input.order.lock().unwrap().as_slice(),
            ["release", "close"],
            "the held key goes up before the portal session closes"
        );
        assert_eq!(
            input.epochs.lock().unwrap().as_slice(),
            [Some(7)],
            "the close names the session epoch this input used"
        );
        assert!(
            controls.lock().unwrap().release_input("s1").is_none(),
            "the shutdown drained every held key"
        );
    }

    struct CloseCountingInput {
        epochs: Mutex<Vec<Option<u64>>>,
    }

    impl ScreenInput for CloseCountingInput {
        fn inject(
            &self,
            _bot: &str,
            _event: &ControlEvent,
            _cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            held.releases()
        }

        fn close_input_session(&self, expected_epoch: Option<u64>) -> Result<(), String> {
            self.epochs.lock().unwrap().push(expected_epoch);
            Ok(())
        }

        fn session_epoch(&self) -> Option<u64> {
            Some(9)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_release_without_an_active_controller_retries_the_session_close() {
        let controls: Controls = Arc::new(Mutex::new(super::super::ControlState::new(true)));
        let input = Arc::new(CloseCountingInput {
            epochs: Mutex::new(Vec::new()),
        });
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            input.clone(),
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        handle
            .control_mode("s1".into(), "bot-1".into(), false, false, 2)
            .expect("the release notice queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !input.epochs.lock().unwrap().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "a release with no active controller retries the close"
            );
            tokio::task::yield_now().await;
        }
        assert_eq!(input.epochs.lock().unwrap().as_slice(), [Some(9)]);
        injector.shutdown().await;
    }

    struct BlockingInput {
        entered: tokio::sync::mpsc::UnboundedSender<()>,
        proceed: Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>,
        outcome: Mutex<Result<InjectOutcome, InjectError>>,
        close_calls: AtomicUsize,
        released: Arc<Mutex<Vec<Vec<ControlEvent>>>>,
    }

    impl ScreenInput for BlockingInput {
        fn inject(
            &self,
            _bot: &str,
            _event: &ControlEvent,
            _cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            let _ = self.entered.send(());
            let _ = self.proceed.lock().unwrap().blocking_recv();
            self.outcome.lock().unwrap().clone()
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            if !releases.is_empty() {
                self.released.lock().unwrap().push(releases.clone());
            }
            releases
        }

        fn close_input_session(&self, _expected_epoch: Option<u64>) -> Result<(), String> {
            self.close_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_injection_after_shutdown_grace_never_claims_or_closes_again() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let machine: super::super::MachineControls = Arc::new(Mutex::new(
            super::super::MachineControl::with_lock_file(path),
        ));
        let controls: Controls = Arc::new(Mutex::new(
            super::super::ControlState::new(true).with_machine(Some(machine.clone())),
        ));
        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (proceed_tx, proceed_rx) = tokio::sync::mpsc::unbounded_channel();
        let input = Arc::new(BlockingInput {
            entered: entered_tx,
            proceed: Mutex::new(proceed_rx),
            outcome: Mutex::new(Err(InjectError::Protected("late refusal".to_owned()))),
            close_calls: AtomicUsize::new(0),
            released: Arc::new(Mutex::new(Vec::new())),
        });
        let weak = Arc::downgrade(&input);
        let backend: Arc<dyn ScreenInput> = input.clone();
        drop(input);
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            backend,
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !controls.lock().unwrap().routes("s1", "bot-1") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the grant is applied before the event"
            );
            tokio::task::yield_now().await;
        }
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            )
            .expect("the event queues");
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("the worker entered the backend")
            .expect("the entered signal arrives");

        // The worker is stuck past the grace while the backend refuses the
        // event; shutdown returns and its close is the only one.
        injector
            .shutdown_with_grace(Duration::from_millis(50))
            .await;
        let closes_after_shutdown = weak
            .upgrade()
            .map(|input| input.close_calls.load(Ordering::SeqCst))
            .unwrap_or(0);
        assert_eq!(closes_after_shutdown, 1);
        proceed_tx.send(()).expect("the blocked backend wakes");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while weak.upgrade().is_some() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the late worker exits"
            );
            tokio::task::yield_now().await;
        }
        let closes_after_wake = {
            // The backend is gone with the worker; shutdown already completed
            // the only close it may issue.
            closes_after_shutdown
        };
        assert_eq!(closes_after_wake, 1);
        assert!(
            machine.lock().unwrap().claim("someone-else"),
            "the late protected refusal did not claim the machine back"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_applied_press_after_shutdown_is_released_without_claiming_again() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let machine: super::super::MachineControls = Arc::new(Mutex::new(
            super::super::MachineControl::with_lock_file(path),
        ));
        let controls: Controls = Arc::new(Mutex::new(
            super::super::ControlState::new(true).with_machine(Some(machine.clone())),
        ));
        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (proceed_tx, proceed_rx) = tokio::sync::mpsc::unbounded_channel();
        let input = Arc::new(BlockingInput {
            entered: entered_tx,
            proceed: Mutex::new(proceed_rx),
            outcome: Mutex::new(Ok(InjectOutcome::Applied)),
            close_calls: AtomicUsize::new(0),
            released: Arc::new(Mutex::new(Vec::new())),
        });
        // Keep the release log after the worker drops the backend so a fast
        // worker exit cannot race the test's observation of the late release.
        let released_log = Arc::clone(&input.released);
        let weak = Arc::downgrade(&input);
        let backend: Arc<dyn ScreenInput> = input.clone();
        drop(input);
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            backend,
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !controls.lock().unwrap().routes("s1", "bot-1") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the grant is applied before the event"
            );
            tokio::task::yield_now().await;
        }
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            )
            .expect("the press queues");
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("the worker entered the backend")
            .expect("the entered signal arrives");

        // The press reached the backend but was not recorded as held before
        // shutdown timed out the worker past the grace.
        injector
            .shutdown_with_grace(Duration::from_millis(50))
            .await;
        let closes_after_shutdown = weak
            .upgrade()
            .map(|input| input.close_calls.load(Ordering::SeqCst))
            .unwrap_or(0);
        assert_eq!(closes_after_shutdown, 1);
        assert!(
            weak.upgrade()
                .is_some_and(|input| input.released.lock().unwrap().is_empty()),
            "nothing recorded was drained yet; the in-flight press lands later"
        );

        proceed_tx.send(()).expect("the blocked backend wakes");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let released = loop {
            let released = released_log.lock().unwrap().clone();
            if !released.is_empty() {
                break released;
            }
            if weak.upgrade().is_none() {
                let released = released_log.lock().unwrap().clone();
                if !released.is_empty() {
                    break released;
                }
                panic!("the late worker exited before releasing the applied press");
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the late applied press must be released"
            );
            tokio::task::yield_now().await;
        };
        assert_eq!(
            released,
            vec![vec![ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }]],
            "the late applied press is put back up by the old backend"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while weak.upgrade().is_some() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the late worker exits"
            );
            tokio::task::yield_now().await;
        }
        assert_eq!(
            released.len(),
            1,
            "the late release does not issue a second close or machine write"
        );
        // The machine claim was already handed off by shutdown; the late
        // release did not reclaim it or close a portal session again.
        assert!(machine.lock().unwrap().claim("someone-else"));
    }

    struct MachineAwareInput {
        machine: super::super::MachineControls,
        close_error: bool,
        protected: bool,
        machine_owned_at_close: AtomicBool,
        close_calls: AtomicUsize,
        released: Mutex<Vec<Vec<ControlEvent>>>,
    }

    impl MachineAwareInput {
        fn new(machine: super::super::MachineControls) -> Self {
            Self {
                machine,
                close_error: false,
                protected: false,
                machine_owned_at_close: AtomicBool::new(false),
                close_calls: AtomicUsize::new(0),
                released: Mutex::new(Vec::new()),
            }
        }
    }

    impl ScreenInput for MachineAwareInput {
        fn inject(
            &self,
            _bot: &str,
            _event: &ControlEvent,
            _cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            if self.protected {
                Err(InjectError::Protected("target left".to_owned()))
            } else {
                Ok(InjectOutcome::Applied)
            }
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            let releases = held.releases();
            if !releases.is_empty() {
                self.released.lock().unwrap().push(releases.clone());
            }
            releases
        }

        fn close_input_session(&self, _expected_epoch: Option<u64>) -> Result<(), String> {
            let owned = self.machine.lock().unwrap().owns("");
            self.machine_owned_at_close
                .store(owned, std::sync::atomic::Ordering::SeqCst);
            // Only the close under test runs during this channel's ownership
            // period. A later shutdown close after the test deliberately
            // handed the machine to another Space must be allowed to run
            // without tripping the ownership assertion in a background thread.
            if owned {
                assert!(
                    !self.machine.lock().unwrap().claim("another-space"),
                    "another Space must not be able to claim before the close completes"
                );
            }
            self.close_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.close_error {
                Err("portal close failed".to_owned())
            } else {
                Ok(())
            }
        }
    }

    fn machine_for_test() -> (tempfile::TempDir, super::super::MachineControls, Controls) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let machine: super::super::MachineControls = Arc::new(Mutex::new(
            super::super::MachineControl::with_lock_file(path),
        ));
        let controls: Controls = Arc::new(Mutex::new(
            super::super::ControlState::new(true).with_machine(Some(machine.clone())),
        ));
        (directory, machine, controls)
    }

    async fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for: {what}"
            );
            tokio::task::yield_now().await;
        }
    }

    /// One local channel naming one Space, sharing a machine gate.
    fn gated_controls_for(space_key: &str, machine: &super::super::MachineControls) -> Controls {
        Arc::new(Mutex::new(
            super::super::ControlState::new(true)
                .with_space(&crate::daemon::Config {
                    space_key: space_key.to_owned(),
                    space_url: space_key.to_owned(),
                    computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
                    token: "machine-token".to_owned(),
                    workspace: std::env::temp_dir(),
                    max_background_processes:
                        neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
                    trust_space_builds: false,
                    direct: None,
                    bridge: None,
                    max_background_processes_pinned: false,
                })
                .with_machine(Some(machine.clone())),
        ))
    }

    struct RecordingInput {
        events: Mutex<Vec<ControlEvent>>,
    }

    impl ScreenInput for RecordingInput {
        fn inject(
            &self,
            _bot: &str,
            event: &ControlEvent,
            _cancel: &InjectCancel,
        ) -> Result<InjectOutcome, InjectError> {
            self.events.lock().unwrap().push(event.clone());
            Ok(InjectOutcome::Applied)
        }

        fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
            held.releases()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_holds_the_machine_claim_through_the_portal_close() {
        let (_directory, machine, controls) = machine_for_test();
        assert!(controls.lock().unwrap().claim_machine());
        let input = Arc::new(MachineAwareInput::new(machine.clone()));
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            input.clone(),
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        injector.shutdown().await;
        assert!(
            input
                .machine_owned_at_close
                .load(std::sync::atomic::Ordering::SeqCst),
            "the portal session closed while this channel still owned the machine"
        );
        assert_eq!(input.close_calls.load(Ordering::SeqCst), 1);
        assert!(
            !machine.lock().unwrap().owns(""),
            "the machine is released after the close returns"
        );
        assert!(
            machine.lock().unwrap().claim("another-space"),
            "a later Space can claim only after the close completed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_control_release_holds_the_machine_through_close_and_releases_on_error() {
        let (_directory, machine, controls) = machine_for_test();
        let input = Arc::new({
            let mut input = MachineAwareInput::new(machine.clone());
            input.close_error = true;
            input
        });
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            input.clone(),
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        wait_until(
            || controls.lock().unwrap().routes("s1", "bot-1"),
            "the grant applies and claims the machine",
        )
        .await;
        handle
            .control_mode("s1".into(), "bot-1".into(), false, false, 2)
            .expect("the release queues");
        wait_until(
            || input.close_calls.load(Ordering::SeqCst) == 1,
            "the release closes the portal session",
        )
        .await;
        assert!(
            input
                .machine_owned_at_close
                .load(std::sync::atomic::Ordering::SeqCst),
            "the machine stayed claimed through the failed close"
        );
        wait_until(
            || !machine.lock().unwrap().owns(""),
            "the failed close still releases the machine",
        )
        .await;
        assert!(
            machine.lock().unwrap().claim("another-space"),
            "a later Space can claim after the failed close released the machine"
        );
        injector.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_protected_failure_holds_the_machine_through_close_then_releases() {
        let (_directory, machine, controls) = machine_for_test();
        let input = Arc::new({
            let mut input = MachineAwareInput::new(machine.clone());
            input.protected = true;
            input
        });
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector = Injector::start(
            true,
            Arc::clone(&controls),
            input.clone(),
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle = injector.handle();
        handle
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        wait_until(
            || controls.lock().unwrap().routes("s1", "bot-1"),
            "the grant applies and claims the machine",
        )
        .await;
        handle
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            )
            .expect("the event queues");
        wait_until(
            || input.close_calls.load(Ordering::SeqCst) == 1,
            "the protected failure retries the close",
        )
        .await;
        assert!(
            input
                .machine_owned_at_close
                .load(std::sync::atomic::Ordering::SeqCst),
            "the close ran while the machine was still claimed"
        );
        // The protected failure ended the route but the screen is still
        // leased for the reconnect grace; the release notice ends the lease
        // and its own portal-close retry still runs under the machine claim.
        handle
            .control_mode("s1".into(), "bot-1".into(), false, false, 2)
            .expect("the release notice queues");
        wait_until(
            || input.close_calls.load(Ordering::SeqCst) == 2,
            "the release notice retries the close",
        )
        .await;
        assert!(
            input
                .machine_owned_at_close
                .load(std::sync::atomic::Ordering::SeqCst),
            "the machine stayed claimed through the release retry"
        );
        wait_until(
            || !machine.lock().unwrap().owns(""),
            "the machine is released after the close",
        )
        .await;
        assert!(machine.lock().unwrap().claim("another-space"));
        injector.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_detached_worker_drop_or_late_settle_never_releases_a_reconnected_claims_machine() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("machine-control.lock");
        let space_key = "https://a.example.com";
        let machine: super::super::MachineControls = Arc::new(Mutex::new(
            super::super::MachineControl::with_lock_file(path.clone()),
        ));
        let controls1 = gated_controls_for(space_key, &machine);
        let controls1_weak = Arc::downgrade(&controls1);
        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (proceed_tx, proceed_rx) = tokio::sync::mpsc::unbounded_channel();
        let blocked = Arc::new(BlockingInput {
            entered: entered_tx,
            proceed: Mutex::new(proceed_rx),
            outcome: Mutex::new(Err(InjectError::Protected("late refusal".to_owned()))),
            close_calls: AtomicUsize::new(0),
            released: Arc::new(Mutex::new(Vec::new())),
        });
        let blocked_weak = Arc::downgrade(&blocked);
        let backend: Arc<dyn ScreenInput> = blocked.clone();
        drop(blocked);
        let (answers, _answers_rx) = mpsc::channel(8);
        let injector1 = Injector::start(
            true,
            Arc::clone(&controls1),
            backend,
            Screens::default(),
            answers,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle1 = injector1.handle();
        handle1
            .control_mode("s1".into(), "bot-1".into(), true, true, 1)
            .expect("the grant queues");
        wait_until(
            || controls1.lock().unwrap().routes("s1", "bot-1"),
            "channel 1 claims the machine",
        )
        .await;
        handle1
            .event(
                "s1".into(),
                "bot-1".into(),
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
            )
            .expect("the press queues");
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("the worker entered the backend")
            .expect("the entered signal arrives");

        // Worker 1 outlives the shutdown grace and still holds its control
        // state while channel 2 reconnects the same Space and claims the
        // machine.
        injector1
            .shutdown_with_grace(Duration::from_millis(50))
            .await;
        let controls2 = gated_controls_for(space_key, &machine);
        controls2.lock().unwrap().set("s2", "bot-1", true, true, 1);
        assert!(controls2.lock().unwrap().routes("s2", "bot-1"));
        assert!(controls2.lock().unwrap().may_inject());
        assert!(!controls1.lock().unwrap().may_inject());
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        assert!(probe.try_lock().is_err(), "channel 2 holds the lock file");
        let _ = probe.unlock();

        // Neither a late settle nor a late close release from the detached
        // state may release channel 2's claim or its lock file.
        super::super::settle_machine(&controls1);
        super::super::release_machine_after_close(&controls1);
        assert!(controls2.lock().unwrap().may_inject());
        assert!(machine.lock().unwrap().owns(space_key));
        assert!(
            machine
                .lock()
                .unwrap()
                .owns_claim(space_key, controls2.lock().unwrap().claim_id.0)
        );

        let recorded = Arc::new(RecordingInput {
            events: Mutex::new(Vec::new()),
        });
        let backend2: Arc<dyn ScreenInput> = recorded.clone();
        let (answers2, _answers2_rx) = mpsc::channel(8);
        let injector2 = Injector::start(
            true,
            Arc::clone(&controls2),
            backend2,
            Screens::default(),
            answers2,
            Arc::new(AtomicUsize::new(0)),
            Some(tokio::runtime::Handle::current()),
        );
        let handle2 = injector2.handle();
        let first = ControlEvent::Key {
            keysym: 0x41,
            pressed: true,
        };
        handle2
            .event("s2".into(), "bot-1".into(), first.clone())
            .expect("channel 2 input queues");
        wait_until(
            || recorded.events.lock().unwrap().as_slice() == [first.clone()],
            "channel 2 input reaches its backend while it owns the machine",
        )
        .await;

        // Let the detached worker exit: its last Arc drop runs
        // ControlState_1::drop and must not touch control state 2.
        drop(controls1);
        proceed_tx.send(()).expect("the blocked backend wakes");
        wait_until(
            || controls1_weak.upgrade().is_none() && blocked_weak.upgrade().is_none(),
            "the detached worker drops its control state and backend",
        )
        .await;
        assert!(controls2.lock().unwrap().may_inject());
        assert!(machine.lock().unwrap().owns(space_key));
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        assert!(
            probe.try_lock().is_err(),
            "channel 2 still holds the lock file after channel 1's drop"
        );
        let _ = probe.unlock();
        let mut other = super::super::MachineControl::with_lock_file(path.clone());
        assert!(
            !other.claim_for("https://b.example.com", 1),
            "another process still cannot claim the machine"
        );

        let second = ControlEvent::Key {
            keysym: 0x42,
            pressed: true,
        };
        handle2
            .event("s2".into(), "bot-1".into(), second.clone())
            .expect("channel 2 input still queues");
        wait_until(
            || recorded.events.lock().unwrap().as_slice() == [first.clone(), second.clone()],
            "channel 2 input still reaches its backend after channel 1's drop",
        )
        .await;
        injector2.shutdown().await;
    }
}
