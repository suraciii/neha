//! Pure state machines for one native Talker session.
//!
//! Keeps lifecycle, response/injection correlation, user turn bookkeeping, and
//! assistant output tracking as explicit enums and cohesive structs so illegal
//! flag combinations are unrepresentable.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use super::billing::OUTPUT_BYTES_PER_MS;

/// How many ended injected or cancelled response ids are kept for late-event
/// and stale-call guards.
const MAX_RESPONSE_ARCHIVE: usize = 16;

/// The lifecycle phase of one native Talker session.
///
/// Replaces overlapping `switching`, `closing`, and `accept_input` booleans:
/// microphone input is accepted if and only if the session is [`Self::Active`],
/// and a session can transition into at most one ending state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionLifecycle {
    Active,
    Switching,
    Closing,
}

impl SessionLifecycle {
    pub(super) fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    pub(super) fn is_ending(self) -> bool {
        !self.is_active()
    }

    pub(super) fn accepts_input(self) -> bool {
        self.is_active()
    }

    /// Transitions `Active -> Switching`, returning `true` only on the first
    /// transition so teardown runs once.
    pub(super) fn begin_switch(&mut self) -> bool {
        if matches!(self, Self::Active) {
            *self = Self::Switching;
            true
        } else {
            false
        }
    }

    /// Transitions `Active -> Closing`, returning `true` only on the first
    /// transition so teardown runs once.
    pub(super) fn begin_close(&mut self) -> bool {
        if matches!(self, Self::Active) {
            *self = Self::Closing;
            true
        } else {
            false
        }
    }
}

/// Whether an active Provider response answers the listener or announces
/// injected untrusted Record context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResponseKind {
    /// A user-turn or tool-answer response; tools are allowed.
    User,
    /// A spoken context announcement from untrusted Record data; tools are
    /// always rejected.
    Injected,
}

/// Work queued behind the currently active Provider response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueuedFollowup {
    None,
    /// A tool output requested a follow-up answer behind the active response.
    ToolResponse,
    /// A spoken context injection was deferred behind the active response and
    /// will be promoted to [`ResponsePhase::AwaitingInjectedStart`] on
    /// `ResponseFinished`.
    InjectedAnnouncement,
}

/// The Provider response and spoken-injection state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResponsePhase {
    /// No response is active and no spoken injection is waiting to start.
    Idle,
    /// A spoken context injection was sent while idle (or promoted on
    /// `response.done`) and its `ResponseStarted` has not arrived yet.
    AwaitingInjectedStart,
    /// One Provider response is currently active.
    Active {
        id: String,
        kind: ResponseKind,
        queued: QueuedFollowup,
    },
}

/// Result of registering a response start in [`ResponseTracker::begin_response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BeginResponseOutcome {
    /// `true` when a new response id became active and billing must open a
    /// response bucket.
    pub(super) is_new_response: bool,
    /// `true` when the active response belongs to an injected announcement.
    pub(super) is_injected: bool,
}

/// Result of completing the active response in [`ResponseTracker::finish_response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FinishResponseOutcome {
    /// Whether the finished response was an injected context announcement.
    pub(super) was_injected: bool,
    /// Whether a queued spoken injection was promoted on `response.done` (so a
    /// non-completed end must not cancel the newly flushed injection).
    pub(super) promoted_injection: bool,
    /// Whether another response or async tool is still in flight, so the
    /// coordinator stays in `thinking`/`waiting` instead of settling `done`.
    pub(super) continue_followup: bool,
}

/// Authorization decision for an incoming Provider tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolCallAuth {
    /// The tool call belongs to the active non-injected response.
    Allowed,
    /// The tool call came from an injected context announcement.
    RejectedInjected,
    /// The tool call's response id is missing or does not match the active
    /// tracked response.
    RejectedStale { archived_injected: bool },
}

/// Tracks the active Provider response, queued follow-ups/injections, and
/// bounded archives of ended injected and cancelled response ids.
pub(super) struct ResponseTracker {
    phase: ResponsePhase,
    /// Response ids marked as injected while still active/overlapping.
    injected_ids: BTreeSet<String>,
    /// Bounded archive of ended injected response ids for stale-call
    /// diagnostics and late-replay guards.
    injected_archive: VecDeque<String>,
    /// Bounded archive of cancelled response ids so late `OutputStarted`
    /// frames arriving after barge-in cannot resurrect a cancelled response.
    cancelled_ids: VecDeque<String>,
}

impl Default for ResponseTracker {
    fn default() -> Self {
        Self {
            phase: ResponsePhase::Idle,
            injected_ids: BTreeSet::new(),
            injected_archive: VecDeque::new(),
            cancelled_ids: VecDeque::new(),
        }
    }
}

impl ResponseTracker {
    /// Whether the Provider currently has an active response.
    pub(super) fn is_active(&self) -> bool {
        matches!(self.phase, ResponsePhase::Active { .. })
    }

    /// The id of the currently active response, if any.
    pub(super) fn current_id(&self) -> Option<&str> {
        match &self.phase {
            ResponsePhase::Active { id, .. } => Some(id.as_str()),
            ResponsePhase::Idle | ResponsePhase::AwaitingInjectedStart => None,
        }
    }

    /// Whether a spoken injection is waiting for its `ResponseStarted`.
    pub(super) fn is_injection_requested(&self) -> bool {
        matches!(self.phase, ResponsePhase::AwaitingInjectedStart)
    }

    /// Whether the active or pending response belongs to an injected context
    /// announcement rather than the listener's turn.
    pub(super) fn is_injected_active(&self) -> bool {
        match &self.phase {
            ResponsePhase::AwaitingInjectedStart => true,
            ResponsePhase::Active { id, kind, .. } => {
                matches!(kind, ResponseKind::Injected) || self.injected_ids.contains(id)
            }
            ResponsePhase::Idle => false,
        }
    }

    /// Whether `response_id` was cancelled by an earlier barge-in or interrupt.
    pub(super) fn is_cancelled(&self, response_id: &str) -> bool {
        !response_id.is_empty() && self.cancelled_ids.iter().any(|id| id == response_id)
    }

    /// Whether `response_id` is in the bounded ended-injected archive.
    pub(super) fn is_archived_injected(&self, response_id: &str) -> bool {
        self.injected_archive.iter().any(|id| id == response_id)
    }

    /// Registers one response id from `ResponseStarted` or `OutputStarted`.
    ///
    /// `ResponseStarted` carries the adapter's authoritative `tools_disabled`
    /// flag from `response.created`, so a user response already in flight when
    /// an injection is sent never steals the injection's mark (the injection
    /// moves behind it as [`QueuedFollowup::InjectedAnnouncement`]).
    pub(super) fn begin_response(
        &mut self,
        response_id: &str,
        tools_disabled: bool,
    ) -> BeginResponseOutcome {
        if response_id.is_empty() && self.is_active() {
            return BeginResponseOutcome {
                is_new_response: false,
                is_injected: self.is_injected_active(),
            };
        }
        if self.current_id() == Some(response_id) {
            if tools_disabled {
                self.injected_ids.insert(response_id.to_owned());
                if let ResponsePhase::Active { kind, .. } = &mut self.phase {
                    *kind = ResponseKind::Injected;
                }
            }
            return BeginResponseOutcome {
                is_new_response: false,
                is_injected: self.is_injected_active(),
            };
        }

        let was_awaiting_injected = matches!(self.phase, ResponsePhase::AwaitingInjectedStart);
        let prev_queued = match &self.phase {
            ResponsePhase::Active { queued, .. } => *queued,
            ResponsePhase::Idle | ResponsePhase::AwaitingInjectedStart => QueuedFollowup::None,
        };
        let archived_injected = self.is_archived_injected(response_id);

        if tools_disabled || archived_injected {
            self.injected_ids.insert(response_id.to_owned());
            let queued = if archived_injected && was_awaiting_injected {
                QueuedFollowup::InjectedAnnouncement
            } else {
                prev_queued
            };
            self.phase = ResponsePhase::Active {
                id: response_id.to_owned(),
                kind: ResponseKind::Injected,
                queued,
            };
        } else if was_awaiting_injected {
            // A user response arrived before our spoken injection reached the
            // wire, so the adapter deferred the injection behind this response.
            self.phase = ResponsePhase::Active {
                id: response_id.to_owned(),
                kind: ResponseKind::User,
                queued: QueuedFollowup::InjectedAnnouncement,
            };
        } else {
            self.phase = ResponsePhase::Active {
                id: response_id.to_owned(),
                kind: ResponseKind::User,
                queued: prev_queued,
            };
        }

        BeginResponseOutcome {
            is_new_response: true,
            is_injected: self.is_injected_active(),
        }
    }

    /// Transitions out of the active response when `ResponseFinished` matches
    /// the tracked id; returns `None` on mismatch.
    pub(super) fn finish_response(
        &mut self,
        response_id: &str,
        completed: bool,
        pending_async_tools: usize,
    ) -> Option<FinishResponseOutcome> {
        if self.current_id() != Some(response_id) {
            return None;
        }
        let ResponsePhase::Active { id, kind, queued } =
            std::mem::replace(&mut self.phase, ResponsePhase::Idle)
        else {
            unreachable!("checked current_id above");
        };
        let was_injected = self.injected_ids.remove(&id) || matches!(kind, ResponseKind::Injected);
        if was_injected {
            self.remember_injected(&id);
        }
        let promoted_injection = matches!(queued, QueuedFollowup::InjectedAnnouncement);
        if promoted_injection {
            // The injection was queued behind this response; the adapter
            // flushes its `response.create` on `response.done` regardless of
            // status, so preserve its mark until that response starts or is
            // explicitly cancelled.
            self.phase = ResponsePhase::AwaitingInjectedStart;
        }
        let has_followup = !matches!(queued, QueuedFollowup::None);
        let continue_followup = completed && (has_followup || pending_async_tools > 0);
        Some(FinishResponseOutcome {
            was_injected,
            promoted_injection,
            continue_followup,
        })
    }

    /// Records that a spoken context injection was accepted by the adapter.
    pub(super) fn note_spoken_injection_sent(&mut self) {
        match &mut self.phase {
            ResponsePhase::Active { queued, .. } => {
                *queued = QueuedFollowup::InjectedAnnouncement;
            }
            ResponsePhase::Idle | ResponsePhase::AwaitingInjectedStart => {
                self.phase = ResponsePhase::AwaitingInjectedStart;
            }
        }
    }

    /// Records that a tool output requested a follow-up response while a
    /// response is active. Never downgrades a queued spoken injection.
    pub(super) fn queue_tool_followup(&mut self) {
        if let ResponsePhase::Active { queued, .. } = &mut self.phase
            && matches!(queued, QueuedFollowup::None)
        {
            *queued = QueuedFollowup::ToolResponse;
        }
    }

    /// Authorizes one incoming Provider tool call against the response state.
    pub(super) fn check_tool_call_auth(&self, response_id: Option<&str>) -> ToolCallAuth {
        let from_active_injected_id = response_id.is_some_and(|id| self.injected_ids.contains(id));
        if self.is_injected_active() || from_active_injected_id {
            return ToolCallAuth::RejectedInjected;
        }
        if self.current_id().is_none() || response_id.is_none() || response_id != self.current_id()
        {
            let archived_injected = response_id.is_some_and(|id| self.is_archived_injected(id));
            return ToolCallAuth::RejectedStale { archived_injected };
        }
        ToolCallAuth::Allowed
    }

    /// Cancels any active or queued response, archiving its ids so late frames
    /// cannot resurrect it. Returns `true` when the adapter must be sent
    /// `session.cancel()`.
    pub(super) fn cancel(&mut self) -> bool {
        let prev = std::mem::replace(&mut self.phase, ResponsePhase::Idle);
        let should_send_cancel = !matches!(prev, ResponsePhase::Idle);
        for response_id in std::mem::take(&mut self.injected_ids) {
            self.remember_injected(&response_id);
        }
        if let ResponsePhase::Active { id, kind, .. } = prev {
            self.remember_cancelled(&id);
            if matches!(kind, ResponseKind::Injected) {
                self.remember_injected(&id);
            }
        }
        should_send_cancel
    }

    fn remember_injected(&mut self, response_id: &str) {
        if self.injected_archive.iter().any(|id| id == response_id) {
            return;
        }
        if self.injected_archive.len() >= MAX_RESPONSE_ARCHIVE {
            self.injected_archive.pop_front();
        }
        self.injected_archive.push_back(response_id.to_owned());
    }

    fn remember_cancelled(&mut self, response_id: &str) {
        if response_id.is_empty() || self.cancelled_ids.iter().any(|id| id == response_id) {
            return;
        }
        if self.cancelled_ids.len() >= MAX_RESPONSE_ARCHIVE {
            self.cancelled_ids.pop_front();
        }
        self.cancelled_ids.push_back(response_id.to_owned());
    }
}

/// The recording disposition of one user turn.
///
/// Replaces the interacting `delegated`, `answered_question`, `blocked`, and
/// `closed` booleans: a turn that answered a Question or was blocked by a wait
/// is immediately `Closed`, and a `Delegated` turn remains open for its tool
/// follow-up while rejecting a second delegation or small-talk flush.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnDisposition {
    /// Open small-talk turn; may still record small talk, delegate, or close.
    Open,
    /// Open turn that already delegated via `delegate_to_bot`; keeps user-turn
    /// ownership for screen tools, refuses a second delegation, and records no
    /// small talk.
    Delegated,
    /// Closed: flushed, empty, answered a sole Question, or blocked by a wait.
    Closed,
}

/// The Provider response progress observed for one user turn.
///
/// Eliminates the impossible `saw_response == false && response_finished == true`
/// combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnResponse {
    Idle,
    Started,
    Finished,
}

/// One user turn: an utterance and the Talker responses to it.
pub(super) struct Turn {
    /// When the turn opened, for deterministic command ids.
    pub(super) started_ms: u64,
    /// The input item the transcript belongs to.
    pub(super) input_item_id: Option<String>,
    /// The finalized user transcript, once known.
    pub(super) user_text: Option<String>,
    /// The assistant output items produced while this turn was recordable.
    pub(super) items: Vec<String>,
    disposition: TurnDisposition,
    response: TurnResponse,
    /// Whether this turn already used its one `inspect_screen` call.
    pub(super) inspected: bool,
    /// Whether a tool output asked the Provider for the final answer, so the
    /// intermediate response's end must not close the turn yet.
    pub(super) awaiting_tool_answer: bool,
}

/// Where one final transcript belongs.
pub(super) enum InputTarget {
    Current,
    Pending(usize),
    Ignore,
}

impl Turn {
    pub(super) fn new(now_ms: u64) -> Self {
        Self {
            started_ms: now_ms,
            input_item_id: None,
            user_text: None,
            items: Vec::new(),
            disposition: TurnDisposition::Open,
            response: TurnResponse::Idle,
            inspected: false,
            awaiting_tool_answer: false,
        }
    }

    /// Whether output items produced now belong to this turn's small talk
    /// (and whether the turn may still delegate once).
    pub(super) fn is_open(&self) -> bool {
        matches!(self.disposition, TurnDisposition::Open)
    }

    /// Whether the turn has already been closed.
    pub(super) fn is_closed(&self) -> bool {
        matches!(self.disposition, TurnDisposition::Closed)
    }

    /// Whether the turn has enough resolution to flush (or discard without
    /// waiting for a late transcript).
    pub(super) fn is_ready_to_settle(&self) -> bool {
        !self.is_open() || self.user_text.is_some()
    }

    /// Whether the turn has observed any response or output items and should
    /// wait in `pending_turns` if its final transcript has not arrived yet.
    pub(super) fn has_response_activity(&self) -> bool {
        !matches!(self.response, TurnResponse::Idle) || !self.items.is_empty()
    }

    pub(super) fn saw_response(&self) -> bool {
        !matches!(self.response, TurnResponse::Idle)
    }

    pub(super) fn response_finished(&self) -> bool {
        matches!(self.response, TurnResponse::Finished)
    }

    pub(super) fn note_response_started(&mut self) {
        if matches!(self.response, TurnResponse::Idle) {
            self.response = TurnResponse::Started;
        }
    }

    pub(super) fn note_response_finished(&mut self) {
        self.response = TurnResponse::Finished;
    }

    pub(super) fn mark_delegated(&mut self) {
        if matches!(self.disposition, TurnDisposition::Open) {
            self.disposition = TurnDisposition::Delegated;
        }
    }

    pub(super) fn close(&mut self) {
        self.disposition = TurnDisposition::Closed;
    }
}

/// One assistant message output item.
pub(super) struct OutputTrack {
    pub(super) seq: u32,
    pub(super) response_id: Option<String>,
    pub(super) transcript: String,
    pub(super) audio_bytes_sent: u64,
    pub(super) speaking_sent: bool,
    pub(super) audio_ended: bool,
    pub(super) completed: bool,
    pub(super) truncated: bool,
}

/// Bookkeeping for assistant output items, sequence assignment, and client
/// playback watermarks.
pub(super) struct OutputTracker {
    outputs: BTreeMap<u32, OutputTrack>,
    item_seqs: HashMap<String, u32>,
    next_seq: u32,
    current_output: Option<String>,
    playback: HashMap<u32, u64>,
}

impl Default for OutputTracker {
    fn default() -> Self {
        Self {
            outputs: BTreeMap::new(),
            item_seqs: HashMap::new(),
            next_seq: 1,
            current_output: None,
            playback: HashMap::new(),
        }
    }
}

/// Outcome of recording one audio chunk on an output item.
pub(super) struct OutputAudioUpdate {
    pub(super) seq: u32,
    pub(super) announce_speaking: bool,
    pub(super) response_id: Option<String>,
}

/// Outcome of truncating an output item.
pub(super) struct TruncatePlan {
    pub(super) audio_bytes_sent: u64,
    pub(super) truncate_at_ms: u64,
    pub(super) audio_end_seq: Option<u32>,
}

impl OutputTracker {
    pub(super) fn current_output(&self) -> Option<&str> {
        self.current_output.as_deref()
    }

    pub(super) fn set_current_output(&mut self, item_id: Option<String>) {
        self.current_output = item_id;
    }

    pub(super) fn clear_current_if(&mut self, item_id: &str) {
        if self.current_output.as_deref() == Some(item_id) {
            self.current_output = None;
        }
    }

    pub(super) fn seq_of(&self, item_id: &str) -> Option<u32> {
        self.item_seqs.get(item_id).copied()
    }

    pub(super) fn item_id_for_seq(&self, seq: u32) -> Option<String> {
        self.item_seqs
            .iter()
            .find_map(|(item_id, item_seq)| (*item_seq == seq).then(|| item_id.clone()))
    }

    pub(super) fn played_ms(&self, seq: u32) -> u64 {
        self.playback.get(&seq).copied().unwrap_or(0)
    }

    /// Ensures one output item has a sequence number and returns it.
    pub(super) fn ensure_output(&mut self, item_id: &str, response_id: Option<&str>) -> u32 {
        if let Some(seq) = self.item_seqs.get(item_id).copied() {
            if let Some(response_id) = response_id.filter(|id| !id.is_empty())
                && let Some(track) = self.outputs.get_mut(&seq)
                && track.response_id.is_none()
            {
                track.response_id = Some(response_id.to_owned());
            }
            return seq;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.item_seqs.insert(item_id.to_owned(), seq);
        self.outputs.insert(
            seq,
            OutputTrack {
                seq,
                response_id: response_id
                    .filter(|id| !id.is_empty())
                    .map(ToOwned::to_owned),
                transcript: String::new(),
                audio_bytes_sent: 0,
                speaking_sent: false,
                audio_ended: false,
                completed: false,
                truncated: false,
            },
        );
        seq
    }

    /// Records sent output audio bytes for an announced output item.
    pub(super) fn record_audio(&mut self, item_id: &str, bytes: u64) -> Option<OutputAudioUpdate> {
        let seq = self.item_seqs.get(item_id).copied()?;
        let track = self.outputs.get_mut(&seq)?;
        let announce_speaking = !track.speaking_sent;
        track.speaking_sent = true;
        track.audio_bytes_sent = track.audio_bytes_sent.saturating_add(bytes);
        Some(OutputAudioUpdate {
            seq,
            announce_speaking,
            response_id: track.response_id.clone(),
        })
    }

    pub(super) fn append_transcript(&mut self, item_id: &str, delta: &str) {
        if let Some(seq) = self.item_seqs.get(item_id).copied()
            && let Some(track) = self.outputs.get_mut(&seq)
        {
            track.transcript.push_str(delta);
        }
    }

    pub(super) fn set_transcript(&mut self, item_id: &str, transcript: String) {
        if let Some(seq) = self.item_seqs.get(item_id).copied()
            && let Some(track) = self.outputs.get_mut(&seq)
        {
            track.transcript = transcript;
        }
    }

    /// Marks an output item finished and returns any `AudioEnd` seq to emit.
    pub(super) fn finish_output(&mut self, item_id: &str, completed: bool) -> Option<Option<u32>> {
        let seq = self.item_seqs.get(item_id).copied()?;
        let (ended, keep_current) = if let Some(track) = self.outputs.get_mut(&seq) {
            track.completed = completed && !track.truncated;
            let ended = if track.speaking_sent && !track.audio_ended {
                track.audio_ended = true;
                Some(track.seq)
            } else {
                None
            };
            let max_ms = track.audio_bytes_sent / OUTPUT_BYTES_PER_MS;
            let played = self.playback.get(&seq).copied().unwrap_or(0);
            let keep_current = track.audio_bytes_sent > 0 && played < max_ms;
            (ended, keep_current)
        } else {
            (None, false)
        };
        if !keep_current {
            self.clear_current_if(item_id);
        }
        Some(ended)
    }

    /// Records a client playback watermark and returns `true` if the current
    /// output just finished playing and cleared.
    pub(super) fn record_playback(&mut self, seq: u32, played_ms: u64) -> bool {
        let Some((max_ms, audio_ended)) = self.outputs.get(&seq).map(|track| {
            (
                track.audio_bytes_sent / OUTPUT_BYTES_PER_MS,
                track.audio_ended,
            )
        }) else {
            return false;
        };
        let clamped = played_ms.min(max_ms);
        self.playback.insert(seq, clamped);
        let is_current = self
            .current_output
            .as_deref()
            .and_then(|item_id| self.item_seqs.get(item_id).copied())
            == Some(seq);
        if audio_ended && clamped >= max_ms && is_current {
            self.current_output = None;
            return true;
        }
        false
    }

    /// Clamps and stores one playback watermark ahead of a `barge_in_at`.
    pub(super) fn record_barge_watermark(&mut self, seq: u32, played_ms: u64) {
        if let Some(max_ms) = self
            .outputs
            .get(&seq)
            .map(|track| track.audio_bytes_sent / OUTPUT_BYTES_PER_MS)
        {
            self.playback.insert(seq, played_ms.min(max_ms));
        }
    }

    /// Whether `item_id` has already sent all its audio and the client played
    /// through the end.
    pub(super) fn is_fully_played(&self, item_id: &str) -> bool {
        self.item_seqs.get(item_id).copied().is_some_and(|seq| {
            self.outputs.get(&seq).is_some_and(|track| {
                let max_ms = track.audio_bytes_sent / OUTPUT_BYTES_PER_MS;
                track.audio_ended && self.played_ms(seq) >= max_ms
            })
        })
    }

    /// Prepares truncation for `item_id` at `played_ms`, returning `None` if
    /// the item is unknown, already truncated, or (when `skip_if_fully_played`
    /// is set) already finished and played through.
    pub(super) fn prepare_truncate(
        &mut self,
        item_id: &str,
        played_ms: u64,
        skip_if_fully_played: bool,
    ) -> Option<TruncatePlan> {
        let seq = self.item_seqs.get(item_id).copied()?;
        let track = self.outputs.get_mut(&seq)?;
        let max_ms = track.audio_bytes_sent / OUTPUT_BYTES_PER_MS;
        if track.truncated || (skip_if_fully_played && track.audio_ended && played_ms >= max_ms) {
            return None;
        }
        track.truncated = true;
        track.completed = false;
        let audio_end_seq = if track.speaking_sent && !track.audio_ended {
            track.audio_ended = true;
            Some(track.seq)
        } else {
            None
        };
        Some(TruncatePlan {
            audio_bytes_sent: track.audio_bytes_sent,
            truncate_at_ms: played_ms.min(max_ms),
            audio_end_seq,
        })
    }

    /// Joins transcripts of completed, untruncated output items in order.
    pub(super) fn completed_transcript(&self, items: &[String]) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        for item_id in items {
            if let Some(seq) = self.item_seqs.get(item_id)
                && let Some(track) = self.outputs.get(seq)
                && track.completed
                && !track.truncated
            {
                let text = track.transcript.trim();
                if !text.is_empty() {
                    parts.push(text.to_owned());
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// Drops output bookkeeping for settled turns while keeping the current
    /// streaming output and items referenced by open/pending turns.
    pub(super) fn prune(&mut self, current_turn: Option<&Turn>, pending_turns: &VecDeque<Turn>) {
        let mut keep_seqs: BTreeSet<u32> = BTreeSet::new();
        if let Some(seq) = self
            .current_output
            .as_deref()
            .and_then(|item_id| self.item_seqs.get(item_id).copied())
        {
            keep_seqs.insert(seq);
        }
        if let Some(turn) = current_turn.filter(|turn| !turn.is_closed()) {
            for item_id in &turn.items {
                if let Some(seq) = self.item_seqs.get(item_id).copied() {
                    keep_seqs.insert(seq);
                }
            }
        }
        for turn in pending_turns {
            for item_id in &turn.items {
                if let Some(seq) = self.item_seqs.get(item_id).copied() {
                    keep_seqs.insert(seq);
                }
            }
        }
        self.outputs.retain(|seq, _| keep_seqs.contains(seq));
        self.item_seqs.retain(|_, seq| keep_seqs.contains(seq));
        self.playback.retain(|seq, _| keep_seqs.contains(seq));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_transitions_are_one_shot_and_gate_input() {
        let mut lifecycle = SessionLifecycle::Active;
        assert!(lifecycle.is_active());
        assert!(lifecycle.accepts_input());
        assert!(!lifecycle.is_ending());

        assert!(lifecycle.begin_switch());
        assert_eq!(lifecycle, SessionLifecycle::Switching);
        assert!(!lifecycle.accepts_input());
        assert!(lifecycle.is_ending());
        // Cannot re-enter switch or cross over into closing once switching.
        assert!(!lifecycle.begin_switch());
        assert!(!lifecycle.begin_close());

        let mut closing = SessionLifecycle::Active;
        assert!(closing.begin_close());
        assert_eq!(closing, SessionLifecycle::Closing);
        assert!(!closing.accepts_input());
        assert!(!closing.begin_close());
        assert!(!closing.begin_switch());
    }

    #[test]
    fn response_tracker_defers_injection_when_user_response_races_ahead() {
        let mut tracker = ResponseTracker::default();
        tracker.note_spoken_injection_sent();
        assert!(tracker.is_injection_requested());
        assert!(tracker.is_injected_active());
        assert!(!tracker.is_active());

        // A user response arrives before the spoken injection reaches the wire.
        let started = tracker.begin_response("resp_user", false);
        assert!(started.is_new_response);
        assert!(!started.is_injected);
        assert!(tracker.is_active());
        assert!(!tracker.is_injected_active());
        assert_eq!(
            tracker.check_tool_call_auth(Some("resp_user")),
            ToolCallAuth::Allowed
        );

        // When the user response finishes, the deferred injection promotes to
        // AwaitingInjectedStart and keeps the session in follow-up mode.
        let finished = tracker
            .finish_response("resp_user", true, 0)
            .expect("tracked response finishes");
        assert!(!finished.was_injected);
        assert!(finished.promoted_injection);
        assert!(finished.continue_followup);
        assert!(tracker.is_injection_requested());
        assert!(tracker.is_injected_active());

        // The promoted injection now starts and rejects every tool call.
        let inj = tracker.begin_response("resp_inj", true);
        assert!(inj.is_new_response);
        assert!(inj.is_injected);
        assert_eq!(
            tracker.check_tool_call_auth(Some("resp_inj")),
            ToolCallAuth::RejectedInjected
        );

        let inj_done = tracker
            .finish_response("resp_inj", true, 0)
            .expect("injected response finishes");
        assert!(inj_done.was_injected);
        assert!(!inj_done.promoted_injection);
        assert!(!inj_done.continue_followup);
        assert!(!tracker.is_active());
        assert!(!tracker.is_injected_active());
        assert_eq!(
            tracker.check_tool_call_auth(Some("resp_inj")),
            ToolCallAuth::RejectedStale {
                archived_injected: true
            }
        );
    }

    #[test]
    fn response_tracker_cancel_covers_pending_injection_and_blocks_resurrection() {
        let mut tracker = ResponseTracker::default();
        // Idle cancel needs no wire cancel.
        assert!(!tracker.cancel());

        // Pending injection before ResponseStarted must still send wire cancel.
        tracker.note_spoken_injection_sent();
        assert!(tracker.cancel());
        assert!(!tracker.is_injection_requested());
        assert!(!tracker.is_active());

        // Active injected response: cancel records it as cancelled and archived.
        let _ = tracker.begin_response("resp_inj", true);
        assert!(tracker.cancel());
        assert!(tracker.is_cancelled("resp_inj"));
        assert!(tracker.is_archived_injected("resp_inj"));
        assert_eq!(
            tracker.check_tool_call_auth(Some("resp_inj")),
            ToolCallAuth::RejectedStale {
                archived_injected: true
            }
        );
        // Untracked ResponseFinished is ignored.
        assert!(tracker.finish_response("resp_inj", false, 0).is_none());
    }

    #[test]
    fn response_tracker_never_downgrades_queued_injection_on_tool_followup() {
        let mut tracker = ResponseTracker::default();
        let _ = tracker.begin_response("resp_1", false);
        tracker.note_spoken_injection_sent();
        tracker.queue_tool_followup();

        // Even if the response fails/cancels, the queued injection still
        // promotes to AwaitingInjectedStart.
        let finished = tracker
            .finish_response("resp_1", false, 0)
            .expect("tracked response finishes");
        assert!(finished.promoted_injection);
        assert!(!finished.continue_followup);
        assert!(tracker.is_injection_requested());
    }

    #[test]
    fn response_tracker_preserves_tool_followup_without_marking_injected() {
        let mut tracker = ResponseTracker::default();
        let _ = tracker.begin_response("resp_1", false);
        tracker.queue_tool_followup();

        let finished = tracker
            .finish_response("resp_1", true, 0)
            .expect("tracked response finishes");
        assert!(!finished.was_injected);
        assert!(!finished.promoted_injection);
        assert!(finished.continue_followup);
        assert!(!tracker.is_injection_requested());
        assert!(!tracker.is_active());
    }

    #[test]
    fn turn_disposition_and_response_progress_enforce_invariants() {
        let mut turn = Turn::new(100);
        assert!(turn.is_open());
        assert!(!turn.is_closed());
        assert!(!turn.is_ready_to_settle());
        assert!(!turn.saw_response());
        assert!(!turn.response_finished());

        turn.note_response_started();
        assert!(turn.saw_response());
        assert!(!turn.response_finished());

        turn.mark_delegated();
        assert!(!turn.is_open());
        assert!(!turn.is_closed());
        assert!(turn.is_ready_to_settle());

        turn.note_response_finished();
        assert!(turn.saw_response());
        assert!(turn.response_finished());
        // Starting another response (e.g. tool follow-up) keeps saw_response
        // and finished progress without reverting to Idle.
        turn.note_response_started();
        assert!(turn.saw_response());
        assert!(turn.response_finished());

        turn.close();
        assert!(turn.is_closed());
        assert!(!turn.is_open());
        // Delegating a closed turn is a no-op.
        turn.mark_delegated();
        assert!(turn.is_closed());
    }
}
