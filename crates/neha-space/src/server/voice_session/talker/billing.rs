//! Billing, quota reservation, and usage accounting for one native Talker.
//!
//! Encapsulates per-response audio byte buckets, unarmed/armed screenshot
//! image-token allowances, `awaiting_usage` tracking, periodic reservation
//! renewals, and exit settlement fallback so the coordinator never mutates
//! scattered billing counters directly.

use std::collections::VecDeque;
use std::time::Duration;

use neha::billing::{CallEstimate, ReservationGuard, UsageMeter};
use neha::clock::{Clock, ClockExt as _};
use neha::id::Id;
use neha::model::RealtimeDialogKind;
use neha::usage::{ModelPricing, RealtimeUsage};
use neha_model_client::speech::realtime_dialog::{RealtimeDialogEvent, RealtimeDialogSession};

use crate::server::voice_session::{RunUsageMeter, Target};

/// Bytes of 24 kHz 16-bit mono PCM per millisecond.
pub(super) const OUTPUT_BYTES_PER_MS: u64 = 48;
/// Bytes of 16 kHz 16-bit mono PCM per millisecond.
pub(super) const INPUT_BYTES_PER_MS: u64 = 32;
/// The audio estimate one initial reservation covers: 60 s of input.
pub(super) const INITIAL_AUDIO_MS: u64 = 60_000;
/// The output tokens one reservation covers.
pub(super) const INITIAL_OUTPUT_TOKENS: u32 = 4096;
/// The conservative per-screenshot image token bound used for quota
/// preflight; OpenAI's 1568 px high-detail image is well under this.
pub(super) const INSPECT_IMAGE_TOKEN_UPPER_BOUND: u64 = 4_096;
/// Estimated output audio tokens per second for OpenAI realtime audio.
const OPENAI_OUTPUT_TOKENS_PER_SECOND: u64 = 20;
/// Estimated output audio tokens per second for Qwen-Omni audio.
const QWEN_OUTPUT_TOKENS_PER_SECOND: u64 = 25;
/// How long exit waits for Provider `Usage` before recording fallback billing.
const EXIT_USAGE_SETTLE_TIMEOUT: Duration = Duration::from_millis(500);

/// Audio bytes attributable to one in-flight Provider response until its
/// `Usage` or `ResponseFinished` arrives.
struct ResponseAudioBytes {
    response_id: String,
    input_bytes: u64,
    output_bytes: u64,
}

/// Pure, synchronous audio and image-token usage accounting for one session.
#[derive(Default)]
pub(super) struct UsageAccounting {
    /// Input audio bytes received, for quota renewal estimates and exit fallback.
    input_audio_bytes: u64,
    /// Output audio bytes sent across every unsettled response and item.
    output_audio_bytes: u64,
    /// Per-response audio byte buckets awaiting settlement by `Usage` or
    /// discard on `ResponseFinished` without `Usage`.
    pending_response_bytes: VecDeque<ResponseAudioBytes>,
    /// Conservative image tokens reserved for in-flight inspections whose
    /// screenshots have not been attached to the Provider yet.
    unarmed_image_quota_tokens: u64,
    /// Conservative image tokens for screenshots already attached to the
    /// Provider and awaiting their `Usage` settlement.
    armed_image_quota_tokens: u64,
    /// How many upcoming `Usage` events still belong to the response chain
    /// that consumes the attached screenshot.
    image_quota_usage_pending: u8,
    /// Whether a started response has not yet delivered its `Usage` or
    /// `ResponseFinished` event.
    awaiting_usage: bool,
}

impl UsageAccounting {
    pub(super) fn awaiting_usage(&self) -> bool {
        self.awaiting_usage
    }

    pub(super) fn record_input_audio(&mut self, bytes: u64) {
        self.input_audio_bytes = self.input_audio_bytes.saturating_add(bytes);
    }

    /// Opens a response audio bucket claiming only input bytes not already
    /// assigned to earlier unsettled responses, and marks usage awaited.
    pub(super) fn track_response(&mut self, response_id: &str) {
        self.awaiting_usage = true;
        if self
            .pending_response_bytes
            .iter()
            .any(|entry| entry.response_id == response_id)
        {
            return;
        }
        let claimed_input: u64 = self
            .pending_response_bytes
            .iter()
            .map(|entry| entry.input_bytes)
            .fold(0u64, u64::saturating_add);
        let unclaimed_input = self.input_audio_bytes.saturating_sub(claimed_input);
        self.pending_response_bytes.push_back(ResponseAudioBytes {
            response_id: response_id.to_owned(),
            input_bytes: unclaimed_input,
            output_bytes: 0,
        });
    }

    /// Credits output audio bytes to the cumulative counter and the response
    /// bucket that owns the item.
    pub(super) fn record_output_audio(
        &mut self,
        item_response_id: Option<&str>,
        current_response_id: Option<&str>,
        audio_bytes: u64,
    ) {
        self.output_audio_bytes = self.output_audio_bytes.saturating_add(audio_bytes);
        if let Some(id) = item_response_id
            && let Some(entry) = self
                .pending_response_bytes
                .iter_mut()
                .find(|entry| entry.response_id == id)
        {
            entry.output_bytes = entry.output_bytes.saturating_add(audio_bytes);
            return;
        }
        if let Some(id) = current_response_id
            && let Some(entry) = self
                .pending_response_bytes
                .iter_mut()
                .find(|entry| entry.response_id == id)
        {
            entry.output_bytes = entry.output_bytes.saturating_add(audio_bytes);
            return;
        }
        if let Some(entry) = self.pending_response_bytes.back_mut() {
            entry.output_bytes = entry.output_bytes.saturating_add(audio_bytes);
        }
    }

    /// Settles the oldest response audio bucket and one step of armed image
    /// allowance when a Provider `Usage` event arrives.
    pub(super) fn on_usage_received(&mut self) {
        if let Some(settled) = self.pending_response_bytes.pop_front() {
            self.input_audio_bytes = self
                .input_audio_bytes
                .saturating_sub(settled.input_bytes.min(self.input_audio_bytes));
            self.output_audio_bytes = self
                .output_audio_bytes
                .saturating_sub(settled.output_bytes.min(self.output_audio_bytes));
        }
        self.settle_image_allowance_step();
        self.awaiting_usage = false;
    }

    /// Removes an ended response bucket whose `Usage` never arrived, keeping
    /// its bytes in the cumulative totals for renewal and exit fallback.
    pub(super) fn discard_unsettled_response(&mut self, response_id: &str) {
        if let Some(index) = self
            .pending_response_bytes
            .iter()
            .position(|entry| entry.response_id == response_id)
        {
            self.pending_response_bytes.remove(index);
        }
    }

    /// Clears `awaiting_usage` when the active response finishes during live
    /// operation; if no `Usage` arrived for that response, advances the armed
    /// image allowance counter by one step.
    pub(super) fn on_active_response_finished(&mut self) {
        let usage_missing = self.awaiting_usage;
        self.awaiting_usage = false;
        if usage_missing {
            self.settle_image_allowance_step();
        }
    }

    /// Clears `awaiting_usage` when a `ResponseFinished` arrives during exit
    /// settlement (leaving armed image tokens intact for fallback billing).
    pub(super) fn on_exit_response_finished(&mut self, response_id: &str) {
        self.discard_unsettled_response(response_id);
        self.awaiting_usage = false;
    }

    /// Total conservative image tokens currently reserved (attached + in-flight).
    pub(super) fn reserved_image_quota_tokens(&self) -> u64 {
        self.armed_image_quota_tokens
            .saturating_add(self.unarmed_image_quota_tokens)
    }

    /// Adds one screenshot's conservative allowance to unarmed tokens before
    /// quota preflight, returning the previous value for rollback on refusal.
    fn begin_unarmed_image_precheck(&mut self) -> u64 {
        let previous = self.unarmed_image_quota_tokens;
        self.unarmed_image_quota_tokens = previous.saturating_add(INSPECT_IMAGE_TOKEN_UPPER_BOUND);
        previous
    }

    fn rollback_unarmed_image_precheck(&mut self, previous: u64) {
        self.unarmed_image_quota_tokens = previous;
    }

    /// Releases a precheck allowance whose screenshot was never attached
    /// without disturbing any previously armed screenshot awaiting usage.
    pub(super) fn release_unarmed_image_allowance(&mut self) {
        self.unarmed_image_quota_tokens = self
            .unarmed_image_quota_tokens
            .saturating_sub(INSPECT_IMAGE_TOKEN_UPPER_BOUND);
    }

    /// Arms one screenshot's quota allowance for the response chain that will
    /// consume the attached image, moving it from unarmed to armed tokens.
    pub(super) fn arm_image_allowance(&mut self, respond: bool, response_active: bool) {
        let moved = self
            .unarmed_image_quota_tokens
            .min(INSPECT_IMAGE_TOKEN_UPPER_BOUND);
        self.unarmed_image_quota_tokens = self.unarmed_image_quota_tokens.saturating_sub(moved);
        self.armed_image_quota_tokens = self.armed_image_quota_tokens.saturating_add(moved);
        let chain = if respond && response_active && self.awaiting_usage {
            2
        } else {
            1
        };
        self.image_quota_usage_pending = self.image_quota_usage_pending.max(chain);
    }

    fn settle_image_allowance_step(&mut self) {
        if self.armed_image_quota_tokens == 0 {
            return;
        }
        self.image_quota_usage_pending = self.image_quota_usage_pending.saturating_sub(1);
        if self.image_quota_usage_pending == 0 {
            self.armed_image_quota_tokens = 0;
        }
    }

    /// Computes the renewal estimate covering cumulative unsettled audio and
    /// reserved screenshot tokens.
    pub(super) fn renewal_estimate(
        &self,
        pricing: Option<&ModelPricing>,
        tokens_per_second: u64,
    ) -> CallEstimate {
        renewal_estimate_with_image(
            pricing,
            self.input_audio_bytes / INPUT_BYTES_PER_MS,
            self.output_audio_bytes,
            tokens_per_second,
            self.reserved_image_quota_tokens(),
        )
    }

    /// Whether exit settlement needs to drain usage or record a fallback.
    pub(super) fn needs_exit_settle(&self) -> bool {
        self.awaiting_usage
            || self.input_audio_bytes > 0
            || self.output_audio_bytes > 0
            || self.armed_image_quota_tokens > 0
    }

    /// Builds one conservative fallback `RealtimeUsage` for any remaining
    /// unsettled audio or armed screenshots, and resets all counters.
    pub(super) fn take_exit_fallback(&mut self, tokens_per_second: u64) -> Option<RealtimeUsage> {
        let image_tokens = self.armed_image_quota_tokens;
        if self.input_audio_bytes == 0 && self.output_audio_bytes == 0 && image_tokens == 0 {
            return None;
        }
        let input_audio_tokens = self.input_audio_bytes.div_ceil(INPUT_BYTES_PER_MS * 100);
        let output_audio_tokens =
            estimated_output_audio_tokens(self.output_audio_bytes, tokens_per_second);
        let fallback = RealtimeUsage {
            input_tokens: input_audio_tokens.saturating_add(image_tokens),
            output_tokens: output_audio_tokens,
            input_audio_tokens,
            image_input_tokens: image_tokens,
            output_audio_tokens,
            ..RealtimeUsage::default()
        };
        self.input_audio_bytes = 0;
        self.output_audio_bytes = 0;
        self.pending_response_bytes.clear();
        self.unarmed_image_quota_tokens = 0;
        self.armed_image_quota_tokens = 0;
        self.image_quota_usage_pending = 0;
        Some(fallback)
    }
}

/// Owns the native session's usage meter, quota reservation guard, and
/// [`UsageAccounting`].
pub(super) struct BillingLedger {
    meter: RunUsageMeter,
    reservation: Option<ReservationGuard>,
    accounting: UsageAccounting,
}

impl BillingLedger {
    pub(super) fn new(meter: RunUsageMeter, reservation: Option<ReservationGuard>) -> Self {
        Self {
            meter,
            reservation,
            accounting: UsageAccounting::default(),
        }
    }

    pub(super) fn record_input_audio(&mut self, bytes: u64) {
        self.accounting.record_input_audio(bytes);
    }

    pub(super) fn track_response(&mut self, response_id: &str) {
        self.accounting.track_response(response_id);
    }

    pub(super) fn record_output_audio(
        &mut self,
        item_response_id: Option<&str>,
        current_response_id: Option<&str>,
        audio_bytes: u64,
    ) {
        self.accounting
            .record_output_audio(item_response_id, current_response_id, audio_bytes);
    }

    pub(super) fn discard_unsettled_response(&mut self, response_id: &str) {
        self.accounting.discard_unsettled_response(response_id);
    }

    pub(super) fn on_active_response_finished(&mut self) {
        self.accounting.on_active_response_finished();
    }

    pub(super) fn release_unarmed_image_allowance(&mut self) {
        self.accounting.release_unarmed_image_allowance();
    }

    pub(super) fn arm_image_allowance(&mut self, respond: bool, response_active: bool) {
        self.accounting
            .arm_image_allowance(respond, response_active);
    }

    /// Records one Provider `Usage` event, settles its audio/image counters,
    /// and renews the quota reservation. Returns `false` if renewal fails.
    pub(super) async fn record_usage_and_renew(
        &mut self,
        chat: Id,
        target: &Target,
        usage: RealtimeUsage,
    ) -> bool {
        self.meter.record_realtime_attempt(0, usage, None).await;
        // Only the bytes this response covered are settled; audio from a
        // cancelled or overlapping response stays counted so it is still
        // renewed and billed on exit.
        self.accounting.on_usage_received();
        self.renew_reservation(chat, target).await
    }

    /// Renews the in-flight quota reservation for the audio exchanged so far.
    pub(super) async fn renew_reservation(&mut self, chat: Id, target: &Target) -> bool {
        let estimate = self.accounting.renewal_estimate(
            target.pricing.as_ref(),
            output_tokens_per_second(target.realtime_kind),
        );
        let result = match self.reservation.as_mut() {
            Some(guard) => self.meter.renew_attempt(guard, estimate).await,
            None => self
                .meter
                .begin_attempt(estimate)
                .await
                .map(|guard| self.reservation = guard),
        };
        match result {
            Ok(()) => true,
            Err(detail) => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.renew_failed",
                    chat_id = %chat,
                    model = %target.model_name,
                    detail = %detail,
                    "the native voice reservation could not be renewed; falling back to cascade"
                );
                false
            }
        }
    }

    /// Re-checks and renews the quota reservation with one screenshot's
    /// conservative image-token allowance before a capture starts.
    pub(super) async fn precheck_inspect_quota(&mut self, chat: Id, target: &Target) -> bool {
        let previous = self.accounting.begin_unarmed_image_precheck();
        let estimate = self.accounting.renewal_estimate(
            target.pricing.as_ref(),
            output_tokens_per_second(target.realtime_kind),
        );
        let result = match self.reservation.as_mut() {
            Some(guard) => self.meter.renew_attempt(guard, estimate).await,
            None => self
                .meter
                .begin_attempt(estimate)
                .await
                .map(|guard| self.reservation = guard),
        };
        match result {
            Ok(()) => true,
            Err(detail) => {
                self.accounting.rollback_unarmed_image_precheck(previous);
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.inspect_quota_refused",
                    chat_id = %chat,
                    detail = %detail,
                    "the screen inspection was refused by the quota precheck"
                );
                false
            }
        }
    }

    /// Settles any unbilled audio or in-flight response before closing the
    /// native session.
    ///
    /// An idle exit returns immediately without waiting. When a response is
    /// awaiting usage on a still-open session, waits briefly for the Provider's
    /// `Usage` (or `ResponseFinished`); if no Provider usage arrives and audio
    /// was exchanged, records one conservative audio-token fallback so closing
    /// or switching mid-turn never bypasses metering.
    pub(super) async fn settle_on_exit(
        &mut self,
        session: &mut dyn RealtimeDialogSession,
        target: &Target,
        clock: &dyn Clock,
    ) {
        if !self.accounting.needs_exit_settle() {
            return;
        }
        if self.accounting.awaiting_usage() && !session.is_closed() {
            let deadline = clock.monotonic_now() + EXIT_USAGE_SETTLE_TIMEOUT;
            while let Ok(event) = clock.timeout_at(deadline, session.events().recv()).await {
                match event {
                    Some(RealtimeDialogEvent::Usage(usage)) => {
                        self.meter.record_realtime_attempt(0, usage, None).await;
                        self.accounting.on_usage_received();
                        break;
                    }
                    Some(RealtimeDialogEvent::ResponseFinished { response_id, .. }) => {
                        self.accounting.on_exit_response_finished(&response_id);
                        break;
                    }
                    Some(RealtimeDialogEvent::Error(_) | RealtimeDialogEvent::Closed) | None => {
                        break;
                    }
                    Some(_) => {}
                }
            }
        } else {
            while let Ok(event) = session.events().try_recv() {
                match event {
                    RealtimeDialogEvent::Usage(usage) => {
                        self.meter.record_realtime_attempt(0, usage, None).await;
                        self.accounting.on_usage_received();
                        break;
                    }
                    RealtimeDialogEvent::ResponseFinished { response_id, .. } => {
                        self.accounting.on_exit_response_finished(&response_id);
                        break;
                    }
                    RealtimeDialogEvent::Error(_) | RealtimeDialogEvent::Closed => break,
                    _ => {}
                }
            }
        }
        let tokens_per_second = output_tokens_per_second(target.realtime_kind);
        if let Some(fallback) = self.accounting.take_exit_fallback(tokens_per_second) {
            self.meter.record_realtime_attempt(0, fallback, None).await;
        }
    }
}

/// Whether one pricing record carries complete realtime rates.
pub(super) fn has_realtime_pricing(pricing: Option<&ModelPricing>) -> bool {
    pricing.is_some_and(|pricing| pricing.realtime.is_some())
}

/// The reservation estimate for a renewal after `input_audio_ms` of input and
/// `output_audio_bytes` of 24 kHz output audio.
///
/// Input audio converts at roughly ten tokens per second (`ms / 100`) and
/// output audio at the dialect's rate; both go into the realtime estimator's
/// fields (`audio_milliseconds` and `max_output_tokens`), with the base output
/// budget kept on top of the produced output tokens.
pub(super) fn renewal_estimate(
    input_audio_ms: u64,
    output_audio_bytes: u64,
    tokens_per_second: u64,
) -> CallEstimate {
    let output_tokens = estimated_output_audio_tokens(output_audio_bytes, tokens_per_second);
    let max_output_tokens = u32::try_from(output_tokens)
        .unwrap_or(u32::MAX)
        .saturating_add(INITIAL_OUTPUT_TOKENS);
    CallEstimate {
        audio_milliseconds: input_audio_ms,
        max_output_tokens,
        ..CallEstimate::default()
    }
}

/// The output audio token rate used for estimates of one realtime dialect.
pub(super) fn output_tokens_per_second(kind: Option<RealtimeDialogKind>) -> u64 {
    match kind {
        Some(RealtimeDialogKind::DashScopeQwenOmni) => QWEN_OUTPUT_TOKENS_PER_SECOND,
        Some(RealtimeDialogKind::OpenAiRealtime) | None => OPENAI_OUTPUT_TOKENS_PER_SECOND,
    }
}

/// The estimated tokens of one sent output-audio byte count, rounded up so a
/// reservation stays conservative.
pub(super) fn estimated_output_audio_tokens(
    output_audio_bytes: u64,
    tokens_per_second: u64,
) -> u64 {
    output_audio_bytes
        .saturating_mul(tokens_per_second)
        .div_ceil(OUTPUT_BYTES_PER_MS.saturating_mul(1000))
}

/// Adds the conservative screenshot image-token allowance to a reservation
/// estimate using the prices already known to the meter.
///
/// `CallEstimate` has no image-token field, so the image cost is expressed in
/// equivalent text input tokens, or equivalent input-audio milliseconds when
/// the text rate is zero. Either way the reserved micro-USD is at least the
/// image rate's cost.
fn add_image_quota_to_estimate(
    pricing: Option<&ModelPricing>,
    estimate: &mut CallEstimate,
    image_tokens: u64,
) {
    if image_tokens == 0 {
        return;
    }
    let Some(realtime) = pricing.and_then(|pricing| pricing.realtime.as_deref()) else {
        return;
    };
    let image_rate = realtime.image_input_per_million.unwrap_or(0);
    if image_rate == 0 {
        return;
    }
    if realtime.text_input_per_million > 0 {
        let equivalent = image_tokens
            .saturating_mul(image_rate)
            .div_ceil(realtime.text_input_per_million);
        estimate.estimated_input_tokens =
            estimate.estimated_input_tokens.saturating_add(equivalent);
    } else if realtime.audio_input_per_million > 0 {
        let equivalent_ms = image_tokens
            .saturating_mul(image_rate)
            .saturating_mul(100)
            .div_ceil(realtime.audio_input_per_million);
        estimate.audio_milliseconds = estimate.audio_milliseconds.saturating_add(equivalent_ms);
    } else if realtime.audio_output_per_million > 0 {
        let equivalent = image_tokens
            .saturating_mul(image_rate)
            .div_ceil(realtime.audio_output_per_million);
        estimate.max_output_tokens = estimate
            .max_output_tokens
            .saturating_add(u32::try_from(equivalent).unwrap_or(u32::MAX));
    }
}

/// One renewal estimate that also covers a pending screenshot allowance.
pub(super) fn renewal_estimate_with_image(
    pricing: Option<&ModelPricing>,
    input_audio_ms: u64,
    output_audio_bytes: u64,
    tokens_per_second: u64,
    image_tokens: u64,
) -> CallEstimate {
    let mut estimate = renewal_estimate(input_audio_ms, output_audio_bytes, tokens_per_second);
    add_image_quota_to_estimate(pricing, &mut estimate, image_tokens);
    estimate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_accounting_buckets_overlapping_responses_and_settles_fifo() {
        let mut acct = UsageAccounting::default();
        assert!(!acct.needs_exit_settle());

        // First response claims 3200 bytes (100 ms) of input and produces 4800
        // bytes (100 ms) of output.
        acct.record_input_audio(3_200);
        acct.track_response("r1");
        acct.record_output_audio(Some("r1"), Some("r1"), 4_800);

        // Additional input arrives for a second overlapping response; r2 claims
        // only the newly arrived 6400 bytes, not r1's bytes.
        acct.record_input_audio(6_400);
        acct.track_response("r2");
        acct.record_output_audio(Some("r2"), Some("r2"), 9_600);

        // First Usage settles r1 only, leaving r2's bytes intact.
        acct.on_usage_received();
        assert!(!acct.awaiting_usage());
        let fallback = acct
            .take_exit_fallback(OPENAI_OUTPUT_TOKENS_PER_SECOND)
            .expect("r2 bytes remain unsettled");
        assert_eq!(fallback.input_audio_tokens, 2);
        assert_eq!(fallback.output_audio_tokens, 4);
        assert_eq!(fallback.image_input_tokens, 0);
        assert!(!acct.needs_exit_settle());
        assert!(
            acct.take_exit_fallback(OPENAI_OUTPUT_TOKENS_PER_SECOND)
                .is_none()
        );
    }

    #[test]
    fn usage_accounting_preserves_bytes_when_response_finishes_without_usage() {
        let mut acct = UsageAccounting::default();
        acct.record_input_audio(3_200);
        acct.track_response("r1");
        acct.record_output_audio(Some("r1"), Some("r1"), 4_800);

        // Response finishes without emitting Usage: bucket is discarded so
        // later Usage pops the right response, while cumulative bytes remain
        // billed by the exit fallback.
        acct.discard_unsettled_response("r1");
        acct.on_active_response_finished();
        assert!(!acct.awaiting_usage());
        assert!(acct.needs_exit_settle());

        let fallback = acct
            .take_exit_fallback(OPENAI_OUTPUT_TOKENS_PER_SECOND)
            .expect("unsettled audio must fall back on exit");
        assert_eq!(fallback.input_audio_tokens, 1);
        assert_eq!(fallback.output_audio_tokens, 2);
    }

    #[test]
    fn usage_accounting_tracks_unarmed_and_armed_image_quota_across_two_usage_chain() {
        let mut acct = UsageAccounting::default();
        acct.track_response("r_tool");

        // Precheck reserves unarmed tokens; rollback restores cleanly.
        let prev = acct.begin_unarmed_image_precheck();
        assert_eq!(
            acct.reserved_image_quota_tokens(),
            INSPECT_IMAGE_TOKEN_UPPER_BOUND
        );
        acct.rollback_unarmed_image_precheck(prev);
        assert_eq!(acct.reserved_image_quota_tokens(), 0);

        // Successful precheck + arm while response is active and awaiting usage
        // requires TWO Usage events (the tool-call response + the answer
        // response) before clearing the armed image allowance.
        let _ = acct.begin_unarmed_image_precheck();
        acct.arm_image_allowance(true, true);
        assert_eq!(
            acct.reserved_image_quota_tokens(),
            INSPECT_IMAGE_TOKEN_UPPER_BOUND
        );

        // First Usage (tool-call response) leaves armed tokens intact.
        acct.on_usage_received();
        assert_eq!(
            acct.reserved_image_quota_tokens(),
            INSPECT_IMAGE_TOKEN_UPPER_BOUND
        );

        // Second Usage (answer response) settles the armed image allowance.
        acct.track_response("r_answer");
        acct.on_usage_received();
        assert_eq!(acct.reserved_image_quota_tokens(), 0);
        assert!(!acct.needs_exit_settle());
    }

    #[test]
    fn usage_accounting_bills_armed_image_on_exit_but_not_unarmed() {
        let mut acct = UsageAccounting::default();
        let _ = acct.begin_unarmed_image_precheck();
        // Unarmed screenshot aborted/exited before attachment is never billed.
        assert!(!acct.needs_exit_settle());
        assert!(
            acct.take_exit_fallback(OPENAI_OUTPUT_TOKENS_PER_SECOND)
                .is_none()
        );

        // Attached screenshot (armed) is billed on exit fallback even if
        // ResponseFinished arrived without Usage.
        acct.arm_image_allowance(false, false);
        acct.on_exit_response_finished("r1");
        let fallback = acct
            .take_exit_fallback(OPENAI_OUTPUT_TOKENS_PER_SECOND)
            .expect("armed screenshot must be billed on exit");
        assert_eq!(fallback.image_input_tokens, INSPECT_IMAGE_TOKEN_UPPER_BOUND);
        assert_eq!(fallback.input_tokens, INSPECT_IMAGE_TOKEN_UPPER_BOUND);
    }
}
