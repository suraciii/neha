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

use crate::channel::ControlEvent;
use crate::screen_backend::{InjectCancel, InjectError, LocalScreen};
use crate::{Desktops, DeviceFrame, HeldInput};
use tokio::sync::mpsc;

use super::{Controls, Screens};

/// How many viewer events may wait while the executor is busy.
///
/// Consecutive pointer motion is coalesced before it counts against this bound,
/// so the queue only fills from an unusual burst of key, button, or wheel
/// events during a long submission.
const INJECT_QUEUE: usize = 256;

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
    ) -> Result<(), InjectError>;

    /// Puts up what one session still holds down and returns the releases it
    /// issued.
    fn release(&self, bot: &str, held: &mut HeldInput) -> Vec<ControlEvent>;

    /// Closes any cached input session once no session controls the screen.
    fn close_input_session(&self) {}
}

/// The Local physical desktop's input.
struct LocalInput;

impl ScreenInput for LocalInput {
    fn inject(
        &self,
        _bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<(), InjectError> {
        LocalScreen::from_environment().inject_control_event(event.clone(), cancel)
    }

    fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
        if let Err(reason) = LocalScreen::from_environment().release_held(held) {
            tracing::warn!(%reason, "Local releases pending");
        }
        Vec::new()
    }

    fn close_input_session(&self) {
        if let Err(reason) = LocalScreen::from_environment().close_input_session() {
            tracing::warn!(%reason, "Wayland input session close failed");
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
    ) -> Result<(), InjectError> {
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
    Arc::new(LocalInput)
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

/// The bounded, ordered queue the reader pushes into and the worker pops from.
#[derive(Default)]
struct InjectQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<InjectJob>,
    closed: bool,
}

impl InjectQueue {
    fn push(&self, job: InjectJob) -> Result<(), String> {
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
                state.jobs.back(),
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
                state.jobs.pop_back();
            }
        }
        let release = matches!(job, InjectJob::Release { .. });
        if !release && state.jobs.len() >= INJECT_QUEUE {
            return Err("the screen input queue is full; retry".to_owned());
        }
        state.jobs.push_back(job);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    fn pop(&self) -> Option<InjectJob> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(job) = state.jobs.pop_front() {
                return Some(job);
            }
            if state.closed {
                return None;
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
        self.queue.push(InjectJob::Event {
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
        self.queue.push(InjectJob::ControlMode {
            session,
            bot,
            controlled,
            held,
            generation,
        })
    }

    /// Queues the release owed to one ended session.
    pub(crate) fn release(&self, session: String) -> Result<(), String> {
        self.queue.push(InjectJob::Release { session })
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
}

/// The dedicated blocking worker and the state needed to stop it.
pub(crate) struct Injector {
    handle: InjectHandle,
    queue: Arc<InjectQueue>,
    input: Arc<dyn ScreenInput>,
    thread: Option<std::thread::JoinHandle<()>>,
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
            },
            queue,
            input,
            thread: Some(thread),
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

    /// Stops the worker and closes any portal input session.
    ///
    /// The queue is closed and every in-flight injection is cancelled first.
    /// The worker is joined on a blocking thread with the channel's cancel
    /// grace; a worker still inside a portal call after that is left to finish
    /// and exit on its own (its generation is cancelled, so it injects
    /// nothing further). The cached input session is then closed regardless.
    pub(crate) async fn shutdown(mut self) {
        self.queue.close();
        self.handle.cancel_all();
        if let Some(thread) = self.thread.take() {
            let join = tokio::task::spawn_blocking(move || {
                let _ = thread.join();
            });
            let _ = tokio::time::timeout(crate::daemon::channel::CANCEL_GRACE, join).await;
        }
        let input = Arc::clone(&self.input);
        let _ = tokio::task::spawn_blocking(move || input.close_input_session()).await;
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
        let _ = super::release_session_with(self.input.as_ref(), &self.controls, session);
    }

    fn event(&self, session: String, bot: String, event: ControlEvent, generation: u64) {
        if !self.gate.is_current(&session, generation) {
            return;
        }
        let Some(guard) = self.gate.begin(&session, generation) else {
            return;
        };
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
        let result = self.input.inject(&bot, &event, guard.cancel());
        match result {
            Ok(()) => {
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
                    // recorded as held.
                    self.release_stale_press(&bot, &event);
                }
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
        let idle = match self.controls.lock() {
            Ok(state) => {
                state.refresh_machine();
                state.sessions_empty()
            }
            Err(_) => false,
        };
        if idle {
            self.input.close_input_session();
        }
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
