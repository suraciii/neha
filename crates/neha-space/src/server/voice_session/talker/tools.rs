//! Tool execution, bounded tool-result cache, and Screen-control transitions
//! for one native Talker session.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::InFlightMode;
use neha::surface::{CommandCall, MessageSend, MessageSendResult};
use neha_model_client::speech::realtime_dialog::RealtimeToolOutputPart;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::voice_session::{Locale, VoiceServerFrame, Waiting, speak_eligible};

use super::TalkerCoordinator;
use super::handoff::{TOOL_DELEGATE, TOOL_INSPECT_SCREEN, TOOL_PAUSE_OR_STOP};
use super::state::ToolCallAuth;

/// The longest instruction the Talker may delegate.
const MAX_DELEGATE_INSTRUCTION_CHARS: usize = 4000;
/// How long one cached tool result stays usable for a duplicated call id.
const TOOL_CACHE_TTL: Duration = Duration::from_secs(300);
/// The most images the bounded tool-result cache keeps.
const MAX_CACHED_IMAGES: usize = 8;
/// The most image bytes the bounded tool-result cache keeps (about 2.4 MiB).
const MAX_CACHED_IMAGE_BYTES: usize = 2_400 * 1024;
/// The most text tool results the bounded cache keeps.
const MAX_CACHED_TOOL_RESULTS: usize = 64;
/// The stable error code when a listener holds the screen.
pub(super) const SCREEN_CONTROLLED: &str = "screen_controlled";
/// The static refusal returned for a tool call from an injected response.
const INJECTED_TOOL_REJECTION: &str =
    r#"{"status":"rejected","reason":"tools_disabled_for_context_announcement"}"#;
/// The static refusal returned for a pause/stop call with no active user turn.
const ORPHAN_TOOL_REJECTION: &str = r#"{"status":"rejected","reason":"no_active_user_turn"}"#;
/// The static refusal returned for a tool call whose response already ended.
const STALE_TOOL_REJECTION: &str = r#"{"status":"rejected","reason":"stale_response"}"#;
/// The concise context injected when a listener takes the screen.
pub(super) const SCREEN_CONTROL_CONTEXT: &str = "The user is controlling the Bot's screen now. Do not call \
inspect_screen or delegate_to_bot while they hold it; answer small talk and questions normally. \
They will say when they are done or resume the Bot; the paused Run continues afterwards.";
/// The concise context injected when the screen returns to the Bot.
pub(super) const SCREEN_RELEASE_CONTEXT: &str = "The user returned the screen to the Bot. The paused Run \
continues on its own; do not ask for control again unless it is needed. You may call \
inspect_screen and delegate_to_bot again when appropriate.";

/// The parsed `delegate_to_bot` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateArgs {
    instruction: String,
}

/// Why one `delegate_to_bot` call did or did not write a Message.
enum DelegateDecision {
    /// The tool output to return; the command may have been written.
    Ok(String),
    /// A screen wait or Screen control blocks delegation; the output plus the
    /// stable error code and the listener-facing sentence.
    Blocked {
        output: String,
        code: &'static str,
        message: &'static str,
    },
    /// Bad arguments or a failed command; nothing was written.
    Failed(String),
}

/// The parsed `pause_or_stop_work` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseOrStopArgs {
    action: PauseOrStopAction,
}

/// The closed action set of `pause_or_stop_work`.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PauseOrStopAction {
    PauseScreen,
    ResumeScreen,
    StopRun,
}

/// One cached image of a tool result.
#[derive(Clone)]
pub(super) struct CachedScreenImage {
    pub(super) media_type: String,
    pub(super) bytes: Vec<u8>,
}

/// One cached tool output, bounded so a repeated call never re-runs a tool.
#[derive(Clone)]
pub(super) struct CachedToolResult {
    pub(super) output: String,
    pub(super) image: Option<CachedScreenImage>,
    pub(super) stored_at: Instant,
}

/// The bounded tool-result cache lookup.
pub(super) enum ToolLookup {
    Missing,
    Expired,
    Found(CachedToolResult),
}

/// Bounded results (text plus at most eight images or about 2.4 MiB) kept by
/// provider call id, so a duplicate call is answered without acting twice
/// while an old duplicate reports `result_expired`.
#[derive(Default)]
pub(super) struct ToolCache {
    entries: VecDeque<(String, CachedToolResult)>,
}

impl ToolCache {
    pub(super) fn lookup(&mut self, call_id: &str, now: Instant) -> ToolLookup {
        let Some(index) = self.entries.iter().position(|(id, _)| id == call_id) else {
            return ToolLookup::Missing;
        };
        if now.saturating_duration_since(self.entries[index].1.stored_at) > TOOL_CACHE_TTL {
            // The entry stays as a bounded tombstone so a repeated duplicate
            // keeps reporting expiry instead of running the tool again.
            return ToolLookup::Expired;
        }
        let entry = self.entries.remove(index).expect("the entry was found");
        let result = entry.1.clone();
        self.entries.push_back(entry);
        ToolLookup::Found(result)
    }

    pub(super) fn insert(&mut self, call_id: String, result: CachedToolResult, now: Instant) {
        self.entries.retain(|(id, _)| id != &call_id);
        self.entries.push_back((call_id, result));
        self.evict(now);
    }

    fn evict(&mut self, now: Instant) {
        loop {
            let images = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.image.is_some())
                .count();
            let image_bytes: usize = self
                .entries
                .iter()
                .filter_map(|(_, entry)| entry.image.as_ref())
                .map(|image| image.bytes.len())
                .sum();
            if self.entries.len() <= MAX_CACHED_TOOL_RESULTS
                && images <= MAX_CACHED_IMAGES
                && image_bytes <= MAX_CACHED_IMAGE_BYTES
            {
                break;
            }
            // Expired tombstones go first, then the oldest image result, then
            // the oldest text result, so the cache stays bounded.
            if let Some(index) = self.entries.iter().position(|(_, entry)| {
                now.saturating_duration_since(entry.stored_at) > TOOL_CACHE_TTL
            }) {
                self.entries.remove(index);
                continue;
            }
            let image_limit = images > MAX_CACHED_IMAGES || image_bytes > MAX_CACHED_IMAGE_BYTES;
            let Some(index) = self
                .entries
                .iter()
                .position(|(_, entry)| !image_limit || entry.image.is_some())
            else {
                break;
            };
            self.entries.remove(index);
        }
    }
}

/// One minimal tool output carrying only a status.
pub(super) fn tool_output(status: &str) -> String {
    json!({ "status": status }).to_string()
}

/// One tool error output carrying a stable code.
pub(super) fn tool_error(code: &str) -> Value {
    json!({ "status": "error", "code": code })
}

/// The structured parts of one cached tool result, in send order.
pub(super) fn tool_parts(result: &CachedToolResult) -> Vec<RealtimeToolOutputPart> {
    let mut parts = vec![RealtimeToolOutputPart::Text(result.output.clone())];
    if let Some(image) = &result.image {
        parts.push(RealtimeToolOutputPart::Image {
            media_type: image.media_type.clone(),
            bytes: image.bytes.clone(),
        });
    }
    parts
}

/// The wire locale tag for the message a delegation writes.
fn locale_tag(locale: Locale) -> &'static str {
    match locale {
        Locale::English => "en-US",
        Locale::Chinese => "zh-CN",
    }
}

impl TalkerCoordinator {
    /// Applies one Screen-control transition and tells the client and model
    /// only when control changed hands.
    pub(super) async fn apply_screen_control(
        &mut self,
        controlled: bool,
        session: Option<String>,
        open_screen: bool,
        from_voice: bool,
    ) {
        let was = self.screen_control.controlled;
        if controlled {
            self.screen_control.controlled = true;
            if let Some(session) = session {
                if from_voice {
                    self.screen_control.voice_session = Some(session);
                } else if self.screen_control.voice_session.as_deref() != Some(&session) {
                    // A different session claimed the screen, so this voice
                    // session no longer owns the control-only session.
                    self.screen_control.voice_session = None;
                }
            }
        } else {
            self.screen_control.controlled = false;
            if let Some(session) = self.screen_control.voice_session.take() {
                crate::commands::close_voice_control(&self.server, self.account.id, &session).await;
            }
            self.screen_control.paused_runs.clear();
        }
        if was != controlled {
            self.send_frame(VoiceServerFrame::ScreenControl {
                controlled,
                open_screen,
            })
            .await;
            let context = if controlled {
                SCREEN_CONTROL_CONTEXT
            } else {
                SCREEN_RELEASE_CONTEXT
            };
            self.inject(context.to_owned(), false);
        } else if controlled && open_screen {
            // The tool's caller asks the UI to open the Screen even when this
            // account already held control.
            self.send_frame(VoiceServerFrame::ScreenControl {
                controlled: true,
                open_screen: true,
            })
            .await;
        }
    }

    /// Closes the internal control-only session this voice conversation opened
    /// when it paused the screen, keeping the normal reconnect grace.
    pub(super) async fn close_voice_screen_control(&mut self) {
        if let Some(session) = self.screen_control.voice_session.take() {
            crate::commands::close_voice_control(&self.server, self.account.id, &session).await;
        }
    }

    /// Releases the screen on the listener's "I'm done" request if this
    /// account holds live control; never withdraws an unclaimed request.
    pub(super) async fn release_screen_control(&mut self) {
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        let outcome = crate::commands::resume_screen(
            &context.workspace_env(),
            context.run_wake(),
            self.account.id,
            self.bot,
        )
        .await;
        match outcome {
            crate::commands::ScreenResumeOutcome::Resumed => {
                self.screen_control.paused_runs.clear();
                self.apply_screen_control(false, None, false, false).await;
            }
            crate::commands::ScreenResumeOutcome::NotControlling => {
                let was = self.screen_control.controlled;
                self.refresh_screen_control();
                if was && !self.screen_control.controlled {
                    self.send_frame(VoiceServerFrame::ScreenControl {
                        controlled: false,
                        open_screen: false,
                    })
                    .await;
                }
            }
            crate::commands::ScreenResumeOutcome::Failed => {
                self.refresh_screen_control();
            }
        }
    }

    /// Handles one tool call from the Provider.
    pub(super) async fn on_tool_call(
        &mut self,
        call_id: String,
        item_id: String,
        response_id: Option<String>,
        name: String,
        arguments: String,
    ) {
        // A spoken context announcement is built from untrusted Record text;
        // its response may never call a tool, even when a Provider ignores the
        // absence of `tool_choice: none`. Check before any turn state or cache
        // mutation and answer with a static refusal and no follow-up response.
        match self.responses.check_tool_call_auth(response_id.as_deref()) {
            ToolCallAuth::RejectedInjected => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.tool_rejected_injected",
                    chat_id = %self.chat,
                    tool = %name,
                    item_id = %item_id,
                    response_id = ?response_id,
                    "a tool call from an injected context announcement was rejected"
                );
                self.reject_tool_output(&call_id, INJECTED_TOOL_REJECTION)
                    .await;
                return;
            }
            ToolCallAuth::RejectedStale { archived_injected } => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.tool_rejected_stale_response",
                    chat_id = %self.chat,
                    tool = %name,
                    item_id = %item_id,
                    response_id = ?response_id,
                    current_response_id = ?self.responses.current_id(),
                    injected = archived_injected,
                    "a tool call from a stale or untracked response was rejected"
                );
                self.reject_tool_output(&call_id, STALE_TOOL_REJECTION)
                    .await;
                return;
            }
            ToolCallAuth::Allowed => {}
        }
        if name == TOOL_PAUSE_OR_STOP && !self.has_active_user_turn() {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.native.tool_rejected_no_user_turn",
                chat_id = %self.chat,
                tool = %name,
                "a screen-control tool call without an active user turn was rejected"
            );
            self.reject_tool_output(&call_id, ORPHAN_TOOL_REJECTION)
                .await;
            return;
        }
        if let Some(turn) = self.turn.as_mut() {
            turn.note_response_started();
            // Every tool output asks for a follow-up answer that belongs to
            // this turn; the intermediate response must not close it.
            turn.awaiting_tool_answer = true;
        }
        // A duplicated provider call id is answered from the bounded cache
        // without running the tool again; an evicted result is expired.
        let now = self.server.plane.clock().monotonic_now();
        match self.tool_cache.lookup(&call_id, now) {
            ToolLookup::Found(cached) => {
                let sent_image = cached.image.is_some();
                if sent_image
                    && !self
                        .billing
                        .precheck_inspect_quota(self.chat, &self.target)
                        .await
                {
                    self.remember_and_send(&call_id, tool_error("quota").to_string(), None)
                        .await;
                    return;
                }
                let parts = tool_parts(&cached);
                self.send_tool_parts(&call_id, &parts, true).await;
                if sent_image {
                    self.billing
                        .arm_image_allowance(true, self.responses.is_active());
                }
                return;
            }
            ToolLookup::Expired => {
                let parts = [RealtimeToolOutputPart::Text(
                    tool_error("result_expired").to_string(),
                )];
                self.send_tool_parts(&call_id, &parts, true).await;
                return;
            }
            ToolLookup::Missing => {}
        }
        match name.as_str() {
            TOOL_DELEGATE => match self.delegate(&call_id, &arguments).await {
                DelegateDecision::Ok(output) => {
                    self.remember_and_send(&call_id, output, None).await;
                }
                DelegateDecision::Blocked {
                    output,
                    code,
                    message,
                } => {
                    self.error(code, message).await;
                    self.remember_and_send(&call_id, output, None).await;
                }
                DelegateDecision::Failed(output) => {
                    self.remember_and_send(&call_id, output, None).await;
                }
            },
            TOOL_PAUSE_OR_STOP => {
                let output = self.pause_or_stop(&call_id, &arguments).await;
                self.remember_and_send(&call_id, output, None).await;
            }
            TOOL_INSPECT_SCREEN => {
                self.inspect_screen(&call_id, &arguments).await;
            }
            _ => {
                let output = tool_output("error");
                self.remember_and_send(&call_id, output, None).await;
            }
        }
    }

    /// Inserts one completed tool result into the bounded cache and sends it
    /// to the Provider with a follow-up response.
    pub(super) async fn remember_and_send(
        &mut self,
        call_id: &str,
        output: String,
        image: Option<CachedScreenImage>,
    ) {
        let now = self.server.plane.clock().monotonic_now();
        let cached = CachedToolResult {
            output,
            image,
            stored_at: now,
        };
        self.tool_cache
            .insert(call_id.to_owned(), cached.clone(), now);
        let parts = tool_parts(&cached);
        self.send_tool_parts(call_id, &parts, true).await;
    }

    /// Answers one rejected tool call without requesting a follow-up response.
    async fn reject_tool_output(&mut self, call_id: &str, output: &'static str) {
        let parts = [RealtimeToolOutputPart::Text(output.to_owned())];
        self.send_tool_parts(call_id, &parts, false).await;
    }

    /// Sends one structured tool output; only a requested follow-up response
    /// that must wait behind the active response queues a tool follow-up.
    pub(super) async fn send_tool_parts(
        &mut self,
        call_id: &str,
        parts: &[RealtimeToolOutputPart],
        respond: bool,
    ) {
        match self.session.send_tool_output_parts(call_id, parts, respond) {
            Ok(()) => {
                if respond && self.responses.is_active() {
                    self.responses.queue_tool_followup();
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.tool_output_failed",
                    chat_id = %self.chat,
                    status = ?error.http_status(),
                    "a tool output could not be sent to the native Provider"
                );
            }
        }
    }

    /// Runs one `pause_or_stop_work` action.
    async fn pause_or_stop(&mut self, call_id: &str, arguments: &str) -> String {
        let Ok(args) = serde_json::from_str::<PauseOrStopArgs>(arguments) else {
            return tool_error("invalid_arguments").to_string();
        };
        if let Some(turn) = self.turn.as_mut() {
            turn.awaiting_tool_answer = true;
        }
        match args.action {
            PauseOrStopAction::PauseScreen => self.pause_screen_tool().await,
            PauseOrStopAction::ResumeScreen => self.resume_screen_tool().await,
            PauseOrStopAction::StopRun => self.stop_run_tool(call_id).await,
        }
    }

    /// Pauses the Bot's screen for the listener and opens it in the UI.
    async fn pause_screen_tool(&mut self) -> String {
        use crate::commands::{ScreenPauseOutcome, pause_screen};
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        match pause_screen(&context.workspace_env(), self.account.id, self.bot).await {
            ScreenPauseOutcome::Paused { session } => {
                self.apply_screen_control(true, Some(session), true, true)
                    .await;
                json!({
                    "status": "paused",
                    "note": "control accepted; an action already in flight finishes before the screen pauses",
                })
                .to_string()
            }
            ScreenPauseOutcome::AlreadyPaused => {
                self.apply_screen_control(true, None, true, false).await;
                json!({ "status": "already_paused" }).to_string()
            }
            ScreenPauseOutcome::ScreenUnavailable => tool_error("screen_unavailable").to_string(),
            ScreenPauseOutcome::WaitingOnScreen => tool_error("waiting_on_screen").to_string(),
            ScreenPauseOutcome::Failed => tool_error("internal").to_string(),
        }
    }

    /// Gives the screen back to the Bot when this account holds live control.
    async fn resume_screen_tool(&mut self) -> String {
        use crate::commands::{ScreenResumeOutcome, resume_screen};
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        match resume_screen(
            &context.workspace_env(),
            context.run_wake(),
            self.account.id,
            self.bot,
        )
        .await
        {
            ScreenResumeOutcome::Resumed => {
                self.screen_control.paused_runs.clear();
                self.apply_screen_control(false, None, false, false).await;
                json!({ "status": "resumed" }).to_string()
            }
            ScreenResumeOutcome::NotControlling => tool_error("not_controlling").to_string(),
            ScreenResumeOutcome::Failed => tool_error("internal").to_string(),
        }
    }

    /// Stops only the current main-lane Run of this Chat; quiet Watcher,
    /// Subagent and background branches are left running.
    async fn stop_run_tool(&mut self, call_id: &str) -> String {
        let active: Vec<Id> = {
            let Ok(state) = self.server.state.read() else {
                return tool_error("internal").to_string();
            };
            state
                .chat_all_active_runs(self.chat)
                .into_iter()
                .filter(|run| {
                    run.bot == self.bot && speak_eligible(run.quiet, run.subagent, run.origin)
                })
                .map(|run| run.id)
                .collect()
        };
        if active.is_empty() {
            let stale = self
                .runs
                .iter()
                .any(|(_, track)| track.eligible && !track.quiet);
            return if stale {
                json!({ "status": "already_finished" }).to_string()
            } else {
                json!({ "status": "no_active_run" }).to_string()
            };
        }
        let started_ms = self
            .turn
            .as_ref()
            .map_or_else(|| self.now_ms(), |turn| turn.started_ms);
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        let mut stopped = 0usize;
        for run in active {
            let command_id = Id::from_deterministic(
                started_ms,
                &[
                    b"voice-stop-run",
                    call_id.as_bytes(),
                    run.as_uuid().as_bytes(),
                    self.chat.as_uuid().as_bytes(),
                    self.account.id.as_uuid().as_bytes(),
                ],
            );
            self.record_tail.mark_own_command(command_id);
            match crate::commands::execute(
                &context,
                &self.account,
                &self.credential,
                command_id,
                CommandCall::RunStop { run },
            )
            .await
            {
                Ok(outcome) => {
                    stopped += 1;
                    for bot in &outcome.queued {
                        self.server.runs.enqueue_deps(&self.server.run_deps(), *bot);
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        target: "neha::voice",
                        event = "voice.native.run_stop",
                        code = error.code().as_str(),
                        chat_id = %self.chat,
                        "a stop_run found no Run to stop"
                    );
                }
            }
        }
        if stopped == 0 {
            json!({ "status": "already_finished" }).to_string()
        } else {
            json!({ "status": "stopped" }).to_string()
        }
    }

    /// Executes one `delegate_to_bot` call through the guarded voice send.
    async fn delegate(&mut self, call_id: &str, arguments: &str) -> DelegateDecision {
        let args: DelegateArgs = match serde_json::from_str(arguments) {
            Ok(args) => args,
            Err(_) => return DelegateDecision::Failed(tool_output("error")),
        };
        let instruction = args.instruction.trim().to_owned();
        if instruction.is_empty()
            || instruction.contains('\0')
            || instruction.chars().count() > MAX_DELEGATE_INSTRUCTION_CHARS
        {
            return DelegateDecision::Failed(tool_output("error"));
        }
        if !self.refresh_waits() {
            return DelegateDecision::Failed(tool_output("error"));
        }
        if !self.waits.is_empty() {
            let only_one_question = self.waits.entries.len() == 1
                && self
                    .waits
                    .entries
                    .values()
                    .all(|entry| matches!(entry.waiting, Waiting::Question { .. }));
            if only_one_question {
                return DelegateDecision::Failed(tool_output("question_pending"));
            }
            return DelegateDecision::Blocked {
                output: json!({
                    "status": "blocked",
                    "code": crate::commands::VOICE_DELEGATION_BLOCKED,
                })
                .to_string(),
                code: crate::commands::VOICE_DELEGATION_BLOCKED,
                message: "the Bot is waiting for an answer on screen; answer it before delegating by voice",
            };
        }
        if !self.refresh_screen_control() {
            return DelegateDecision::Failed(tool_output("error"));
        }
        if self.screen_control.controlled {
            return DelegateDecision::Blocked {
                output: json!({
                    "status": "blocked",
                    "code": SCREEN_CONTROLLED,
                })
                .to_string(),
                code: SCREEN_CONTROLLED,
                message: "the user is controlling the screen; wait until they finish before delegating by voice",
            };
        }
        // One delegate per user turn: a second call in the same turn never
        // writes a second Message or Run.
        let Some(turn) = self.turn.as_ref().filter(|turn| turn.is_open()) else {
            return DelegateDecision::Failed(tool_output("error"));
        };
        let started_ms = turn.started_ms;
        let command_id = Id::from_deterministic(
            started_ms,
            &[
                b"voice-delegate",
                call_id.as_bytes(),
                self.chat.as_uuid().as_bytes(),
                self.account.id.as_uuid().as_bytes(),
            ],
        );
        self.record_tail.mark_own_command(command_id);
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        let arguments = MessageSend {
            chat: self.chat,
            text: instruction,
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: Some(InFlightMode::Steer),
            app_context: Vec::new(),
            locale: Some(locale_tag(self.locale).to_owned()),
        };
        match crate::commands::message_send_voice(
            &context.send_env(),
            &self.account,
            self.credential.id,
            command_id,
            arguments,
        )
        .await
        {
            Ok(outcome) => {
                for bot in &outcome.queued {
                    self.server.runs.enqueue_deps(&self.server.run_deps(), *bot);
                }
                let result =
                    serde_json::from_value::<MessageSendResult>(outcome.result.clone()).ok();
                let mut message_id = None;
                let mut run_id = None;
                if let Some(result) = &result {
                    message_id = Some(result.message);
                    for target in &result.targets {
                        let run = target.run();
                        if run_id.is_none() {
                            run_id = Some(run);
                        }
                        self.runs.entry(run).or_default();
                        self.record_tail.track_run(run);
                    }
                }
                if let Some(message_id) = message_id {
                    self.record_tail.mark_own_messages([message_id]);
                }
                if let Some(turn) = self.turn.as_mut() {
                    turn.mark_delegated();
                }
                tracing::info!(
                    target: "neha::voice",
                    event = "voice.native.delegate",
                    chat_id = %self.chat,
                    tool = "delegate_to_bot",
                    run = ?run_id,
                    "the Talker delegated to the Bot"
                );
                let state = if self.waits.is_empty() {
                    "thinking"
                } else {
                    "waiting"
                };
                self.set_state(state, None).await;
                DelegateDecision::Ok(
                    json!({
                        "status": "ok",
                        "message_id": message_id,
                        "run_id": run_id,
                    })
                    .to_string(),
                )
            }
            Err(error) if crate::commands::is_voice_delegation_blocked(&error) => {
                DelegateDecision::Blocked {
                    output: json!({
                        "status": "blocked",
                        "code": crate::commands::VOICE_DELEGATION_BLOCKED,
                    })
                    .to_string(),
                    code: crate::commands::VOICE_DELEGATION_BLOCKED,
                    message: "the Bot is waiting for an answer on screen; answer it before delegating by voice",
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.native.delegate_failed",
                    chat_id = %self.chat,
                    code = error.code().as_str(),
                    "the Talker's delegation was refused"
                );
                DelegateDecision::Failed(tool_output("error"))
            }
        }
    }
}
