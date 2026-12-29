//! Native transcript parsing and dual-source fusion for the six coding agents.
//!
//! This module is pure: no file system, no clock, no environment. Layer 2 on
//! the Computer locates, safely opens, and slices a transcript file; this
//! module turns only the bytes of the current turn's slice into the natural
//! language a person reads.
//!
//! A watermark (`transcript_start_offset`) lives on the Computer so bytes
//! before the current turn are never read or parsed. The parsers here remain
//! tolerant of a partial trailing JSON line, unknown events, and upstream
//! additions because an agent's native log is not Neha's protocol.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coding_conversation::{
    CodingAgentKind, CodingConversationTurn, CodingLiveStatus, CodingTurnStatus, MAX_PROMPT_BYTES,
    ReplyBuilder, classify_tool, clean_text, collect_replies, extract_prompt_from_command,
    extract_prompt_source_from_command, is_safe_session_id, is_unexpanded_shell_expression,
    truncate_bytes,
};
use crate::time::Timestamp;

/// The most bytes one reduced conversation turn may serialize to.
pub const MAX_TRANSCRIPT_TURN_BYTES: usize = 16 * 1024;
/// The most bytes one transcript error sentence keeps.
const MAX_TRANSCRIPT_ERROR_BYTES: usize = 1024;
/// The most reply paragraphs one transcript slice keeps.
const MAX_TRANSCRIPT_REPLIES: usize = 64;
/// The longest system-injected user prefix the Codex parser rejects.
const CODEX_INJECTED_PREFIXES: [&str; 4] = [
    "# AGENTS.md instructions",
    "<environment_context>",
    "<user_instructions>",
    "# Instructions",
];
/// User-message prefixes that are Claude Code's own command metadata.
const CLAUDE_SKIP_PREFIXES: [&str; 4] = [
    "<command-name>",
    "<local-command-stdout>",
    "<command-message>",
    "<command-args>",
];

/// A half-open time slice `[started_at, ended_at]` used by historical reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptWindow {
    /// Earliest event timestamp included.
    pub started_at: Timestamp,
    /// Latest event timestamp included; absent leaves the window open-ended.
    pub ended_at: Option<Timestamp>,
}

impl TranscriptWindow {
    /// Builds a bounded window from the row's start and end instants.
    #[must_use]
    pub const fn bounded(started_at: Timestamp, ended_at: Timestamp) -> Self {
        Self {
            started_at,
            ended_at: Some(ended_at),
        }
    }

    /// Whether an event at `at` belongs to this window.
    #[must_use]
    pub fn contains(&self, at: Timestamp) -> bool {
        at >= self.started_at && self.ended_at.is_none_or(|ended| at <= ended)
    }
}

/// The reduced natural-language content of one transcript slice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptSlice {
    /// The business session id the transcript itself names, when any.
    pub session_id: Option<String>,
    /// The session's working directory declared in the transcript header.
    pub cwd: Option<String>,
    /// The turn's user instruction, when the slice recorded one.
    pub prompt: Option<String>,
    /// The agent's reply paragraphs in order.
    pub replies: Vec<String>,
    /// Structured tool steps observed in the slice.
    pub activity_count: u32,
    /// The agent's last live activity word, when still running.
    pub live_status: Option<CodingLiveStatus>,
    /// The latest timestamped event accepted from the slice.
    pub last_activity_at: Option<Timestamp>,
    /// A terminal state the agent recorded for this turn.
    pub status: Option<CodingTurnStatus>,
    /// The agent's failure reason, when it recorded one.
    pub error: Option<String>,
    /// How many real user instructions the slice recorded.
    pub user_messages: u32,
    /// Whether the slice recorded any real user instruction.
    pub entered_session: bool,
    /// Whether a parser budget trimmed prompt or replies.
    pub truncated: bool,
}

/// The wire reply of the `coding_transcript_slice` read-only RPC.
///
/// The Computer returns raw, unscrubbed natural-language text; the Space
/// passes it through its `inspect_scrubber` before it may be stored or shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodingTranscriptSlice {
    /// The requested safe business session id.
    pub agent_session_id: String,
    /// Whether the Computer could read a bound transcript for this window.
    ///
    /// `false` means the session file was missing or unbound; it does not
    /// prove the agent recorded no turn.
    #[serde(default)]
    pub readable: bool,
    /// The turn's user instruction within the requested window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The agent's replies within the requested window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<String>,
    /// Whether the window recorded at least one real user instruction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub entered_session: bool,
    /// Whether the readable window recorded no user input and no reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_turn_recorded: bool,
    /// The terminal state the transcript recorded within the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<CodingTurnStatus>,
    /// The agent's failure reason within the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Whether the transcript was bounded or trimmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl CodingTranscriptSlice {
    /// Builds a wire slice from one readable parsed slice.
    #[must_use]
    pub fn from_slice(agent_session_id: &str, slice: &TranscriptSlice) -> Self {
        let no_turn_recorded =
            slice.user_messages == 0 && slice.replies.is_empty() && !slice.truncated;
        Self {
            agent_session_id: agent_session_id.to_owned(),
            readable: true,
            prompt: slice.prompt.clone(),
            replies: slice.replies.clone(),
            entered_session: slice.entered_session,
            no_turn_recorded,
            status: slice.status,
            error: slice.error.clone(),
            truncated: slice.truncated,
        }
    }

    /// Builds the answer for a transcript that could not be read.
    #[must_use]
    pub fn unreadable(agent_session_id: &str) -> Self {
        Self {
            agent_session_id: agent_session_id.to_owned(),
            ..Self::default()
        }
    }
}

/// The metadata a transcript header exposes for safe new-session binding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptMetadata {
    /// The safe business session id named by the header.
    pub session_id: Option<String>,
    /// The working directory named by the header.
    pub cwd: Option<String>,
}

/// What one DSH projection cache declares about a session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DshProjection {
    /// The session's recorded working directory.
    pub cwd: Option<String>,
    /// Whether the cache still marks an open turn.
    pub open_turn: bool,
    /// When the session last accepted a prompt.
    pub last_prompt_at: Option<Timestamp>,
    /// The session's short title, when one was recorded.
    pub title: Option<String>,
}

struct SliceBuilder {
    slice: TranscriptSlice,
    replies: ReplyBuilder,
    truncated: bool,
}

impl SliceBuilder {
    fn new() -> Self {
        Self {
            slice: TranscriptSlice::default(),
            replies: ReplyBuilder::default(),
            truncated: false,
        }
    }

    fn set_session_id(&mut self, candidate: Option<&str>) {
        if self.slice.session_id.is_some() {
            return;
        }
        if let Some(candidate) = candidate.filter(|value| is_safe_session_id(value)) {
            self.slice.session_id = Some(candidate.to_owned());
        }
    }

    fn set_cwd(&mut self, candidate: Option<&str>) {
        if self.slice.cwd.is_some() {
            return;
        }
        let Some(candidate) = candidate.map(clean_text).filter(|value| !value.is_empty()) else {
            return;
        };
        self.slice.cwd = Some(truncate_bytes(&candidate, 4096).0);
    }

    fn accept_time(&mut self, at: Option<Timestamp>, window: Option<&TranscriptWindow>) -> bool {
        if let Some(window) = window {
            let Some(at) = at.filter(|at| window.contains(*at)) else {
                return false;
            };
            self.note_time(at);
            true
        } else {
            if let Some(at) = at {
                self.note_time(at);
            }
            true
        }
    }

    fn note_time(&mut self, at: Timestamp) {
        if self
            .slice
            .last_activity_at
            .is_none_or(|previous| at > previous)
        {
            self.slice.last_activity_at = Some(at);
        }
    }

    fn push_user(
        &mut self,
        raw: &str,
        at: Option<Timestamp>,
        window: Option<&TranscriptWindow>,
    ) -> bool {
        if !self.accept_time(at, window) {
            return false;
        }
        let cleaned = clean_text(raw);
        if cleaned.is_empty() {
            return false;
        }
        self.slice.user_messages = self.slice.user_messages.saturating_add(1);
        self.slice.entered_session = true;
        if self.slice.prompt.is_none() {
            let (prompt, cut) = truncate_bytes(&cleaned, MAX_PROMPT_BYTES);
            self.truncated |= cut;
            self.slice.prompt = Some(prompt);
        }
        true
    }

    fn push_assistant(
        &mut self,
        raw: &str,
        at: Option<Timestamp>,
        window: Option<&TranscriptWindow>,
    ) -> bool {
        if !self.accept_time(at, window) {
            return false;
        }
        let cleaned = clean_text(raw);
        if !cleaned.is_empty() {
            self.replies.push_complete(&cleaned);
            return true;
        }
        false
    }

    fn note_tool(
        &mut self,
        tool: Option<&str>,
        at: Option<Timestamp>,
        window: Option<&TranscriptWindow>,
    ) {
        if !self.accept_time(at, window) {
            return;
        }
        self.slice.activity_count = self.slice.activity_count.saturating_add(1);
        self.slice.live_status = Some(tool.map_or(CodingLiveStatus::Working, classify_tool));
    }

    fn note_live_status(
        &mut self,
        status: CodingLiveStatus,
        at: Option<Timestamp>,
        window: Option<&TranscriptWindow>,
    ) {
        if !self.accept_time(at, window) {
            return;
        }
        self.slice.live_status = Some(status);
    }

    fn clear_live_status(&mut self, at: Option<Timestamp>, window: Option<&TranscriptWindow>) {
        if !self.accept_time(at, window) {
            return;
        }
        self.slice.live_status = None;
    }

    fn finish_status(
        &mut self,
        status: CodingTurnStatus,
        error: Option<&str>,
        at: Option<Timestamp>,
        window: Option<&TranscriptWindow>,
    ) {
        if !self.accept_time(at, window) {
            return;
        }
        self.slice.status = Some(status);
        self.slice.live_status = None;
        if self.slice.error.is_none()
            && let Some(error) = error.map(clean_text).filter(|value| !value.is_empty())
        {
            self.slice.error = Some(truncate_bytes(&error, MAX_TRANSCRIPT_ERROR_BYTES).0);
        }
    }

    fn finish(mut self) -> TranscriptSlice {
        self.slice.replies = collect_replies(self.replies, &mut self.truncated);
        if self.slice.replies.len() > MAX_TRANSCRIPT_REPLIES {
            let excess = self.slice.replies.len() - MAX_TRANSCRIPT_REPLIES;
            self.slice.replies.drain(..excess);
            self.truncated = true;
        }
        self.slice.truncated = self.truncated;
        self.slice.entered_session = self.slice.user_messages > 0;
        self.slice
    }
}

fn parse_json_line(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(Value::is_object)
}

fn timestamp_from_number(raw: i64) -> Option<Timestamp> {
    // The unit is chosen by magnitude: modern epoch seconds are 1e9, millis
    // 1e12, micros 1e15, and nanos 1e18. Each tier starts above the previous
    // unit's plausible maximum so dates through the far future stay distinct.
    const MILLIS_FLOOR: i64 = 100_000_000_000;
    const MICROS_FLOOR: i64 = 100_000_000_000_000;
    const NANOS_FLOOR: i64 = 100_000_000_000_000_000;
    let micros = if raw >= NANOS_FLOOR {
        raw / 1_000
    } else if raw >= MICROS_FLOOR {
        raw
    } else if raw >= MILLIS_FLOOR {
        raw.checked_mul(1_000)?
    } else if raw >= 1_000_000_000 {
        raw.checked_mul(1_000_000)?
    } else {
        raw.checked_mul(1_000)?
    };
    Timestamp::from_microseconds(micros)
}

fn timestamp_from_value(value: &Value) -> Option<Timestamp> {
    match value {
        Value::Number(number) => number.as_i64().and_then(timestamp_from_number),
        Value::String(text) => {
            let trimmed = text.trim();
            trimmed
                .parse::<Timestamp>()
                .ok()
                .or_else(|| trimmed.parse::<i64>().ok().and_then(timestamp_from_number))
        }
        _ => None,
    }
}

fn timestamp_field(value: &Value, keys: &[&str]) -> Option<Timestamp> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(timestamp_from_value))
}

fn blocks_text(content: &Value, types: &[&str], separator: &str) -> String {
    match content {
        Value::String(text) => {
            if types.contains(&"text") {
                text.clone()
            } else {
                String::new()
            }
        }
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                let kind = block.get("type").and_then(Value::as_str);
                let accepted = kind.is_some_and(|kind| types.contains(&kind))
                    || (kind.is_none() && types.contains(&"text"));
                if !accepted {
                    return None;
                }
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(separator),
        Value::Object(_) => {
            let kind = content.get("type").and_then(Value::as_str);
            let accepted = kind.is_some_and(|kind| types.contains(&kind))
                || (kind.is_none() && types.contains(&"text"));
            if !accepted {
                return String::new();
            }
            content
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        }
        _ => String::new(),
    }
}

fn tool_name_from_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    for key in ["name", "tool", "toolName", "tool_name"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn strip_thinking_blocks(raw: &str) -> String {
    let mut output = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let next = [
            "<thinking>",
            "<thought>",
            "<tool_call>",
            "<tool_use>",
            "<tool_result>",
        ]
        .into_iter()
        .filter_map(|tag| rest.find(tag).map(|index| (index, tag)))
        .min_by_key(|(index, _)| *index);
        let Some((index, tag)) = next else {
            output.push_str(rest);
            break;
        };
        output.push_str(&rest[..index]);
        let closing = format!("</{}>", &tag[1..tag.len() - 1]);
        let after_open = &rest[index + tag.len()..];
        match after_open.find(&closing) {
            Some(end) => {
                rest = &after_open[end + closing.len()..];
            }
            None => break,
        }
    }
    output.trim().to_owned()
}

fn agy_user_text(raw: &str) -> String {
    let open = raw.find("<USER_REQUEST>");
    let close = raw.find("</USER_REQUEST>");
    if let (Some(open), Some(close)) = (open, close) {
        let start = open + "<USER_REQUEST>".len();
        if start <= close {
            return raw[start..close].trim().to_owned();
        }
    }
    raw.trim().to_owned()
}

/// Removes AGY's literal `\n<truncated N bytes>\n` markers from fallback
/// `transcript.jsonl` text while reporting that the source was cut.
fn strip_agy_truncation_markers(raw: &str) -> (String, bool) {
    const PREFIX: &str = "<truncated ";
    const SUFFIX: &str = " bytes>";
    if !raw.contains(PREFIX) {
        return (raw.to_owned(), false);
    }
    let mut output = String::with_capacity(raw.len());
    let mut rest = raw;
    let mut found = false;
    while let Some(start) = rest.find(PREFIX) {
        output.push_str(&rest[..start]);
        let after_prefix = &rest[start + PREFIX.len()..];
        let digits_end = after_prefix
            .char_indices()
            .take_while(|(_, character)| character.is_ascii_digit())
            .map(|(index, character)| index + character.len_utf8())
            .last()
            .unwrap_or(0);
        if digits_end > 0
            && let Some(after_suffix) = after_prefix[digits_end..].strip_prefix(SUFFIX)
        {
            found = true;
            let mut next = after_suffix;
            if let Some(stripped) = next.strip_prefix('\n') {
                next = stripped;
            }
            rest = next;
        } else {
            output.push_str(PREFIX);
            rest = after_prefix;
        }
    }
    output.push_str(rest);
    (output, found)
}

/// Parses one incremental AGY `transcript.jsonl` slice.
#[must_use]
pub fn parse_agy_transcript(text: &str, window: Option<&TranscriptWindow>) -> TranscriptSlice {
    let mut builder = SliceBuilder::new();
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        builder.set_session_id(
            value
                .get("conversation_id")
                .or_else(|| value.get("conversationId"))
                .and_then(Value::as_str),
        );
        builder.set_cwd(
            value
                .get("workspace")
                .or_else(|| value.get("cwd"))
                .and_then(Value::as_str),
        );
        let event = value
            .get("type")
            .or_else(|| value.get("event"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let at = timestamp_field(&value, &["created_at", "timestamp", "time"]);
        match event {
            "USER_INPUT" => {
                let raw = value.get("content").and_then(Value::as_str).unwrap_or("");
                let extracted = agy_user_text(raw);
                let (content, cut) = strip_agy_truncation_markers(&extracted);
                if builder.push_user(&content, at, window) && cut {
                    builder.truncated = true;
                }
            }
            "PLANNER_RESPONSE" => {
                let status = value.get("status").and_then(Value::as_str).unwrap_or("");
                let raw = value.get("content").and_then(Value::as_str).unwrap_or("");
                let stripped = strip_thinking_blocks(raw);
                let (content, content_truncated) = strip_agy_truncation_markers(&stripped);
                let tool_calls: Vec<Option<String>> = value
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|calls| {
                        calls
                            .iter()
                            .map(|call| tool_name_from_value(Some(call)))
                            .collect()
                    })
                    .unwrap_or_default();
                match status {
                    "RUNNING" => {
                        if tool_calls.is_empty() {
                            builder.note_tool(None, at, window);
                        } else {
                            for tool in &tool_calls {
                                builder.note_tool(tool.as_deref(), at, window);
                            }
                        }
                    }
                    "DONE" => {
                        if builder.push_assistant(&content, at, window) && content_truncated {
                            builder.truncated = true;
                        }
                        if tool_calls.is_empty() {
                            builder.finish_status(CodingTurnStatus::Completed, None, at, window);
                        } else {
                            for tool in &tool_calls {
                                builder.note_tool(tool.as_deref(), at, window);
                            }
                        }
                    }
                    "ERROR" | "CANCELED" | "CANCELLED" => {
                        let raw_error = value
                            .get("error")
                            .or_else(|| value.get("message"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| content.clone());
                        let (error, cut) = strip_agy_truncation_markers(&raw_error);
                        if cut
                            && window.is_none_or(|window| at.is_some_and(|at| window.contains(at)))
                        {
                            builder.truncated = true;
                        }
                        builder.finish_status(CodingTurnStatus::Failed, Some(&error), at, window);
                    }
                    _ => {
                        if builder.push_assistant(&content, at, window) && content_truncated {
                            builder.truncated = true;
                        }
                        if !tool_calls.is_empty() {
                            for tool in &tool_calls {
                                builder.note_tool(tool.as_deref(), at, window);
                            }
                        }
                    }
                }
            }
            other if other.to_ascii_uppercase().contains("TOOL") => {
                let tool = tool_name_from_value(
                    value
                        .get("tool_name")
                        .or_else(|| value.get("tool"))
                        .or_else(|| value.get("tool_info")),
                );
                builder.note_tool(tool.as_deref(), at, window);
            }
            _ => {}
        }
    }
    builder.finish()
}

fn claude_user_text(content: &Value) -> String {
    let text = blocks_text(content, &["text"], "\n");
    let trimmed = text.trim();
    if trimmed.is_empty()
        || CLAUDE_SKIP_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return String::new();
    }
    trimmed.to_owned()
}

/// Parses one incremental Claude Code project JSONL slice.
#[must_use]
pub fn parse_claude_transcript(text: &str, window: Option<&TranscriptWindow>) -> TranscriptSlice {
    let mut builder = SliceBuilder::new();
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        builder.set_session_id(value.get("sessionId").and_then(Value::as_str));
        builder.set_cwd(value.get("cwd").and_then(Value::as_str));
        if value.get("isMeta").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let event = value.get("type").and_then(Value::as_str).unwrap_or("");
        let at = timestamp_field(&value, &["timestamp", "created_at", "time"]);
        match event {
            "user" => {
                let content = value
                    .get("message")
                    .and_then(|message| message.get("content"));
                if let Some(content) = content {
                    let text = claude_user_text(content);
                    if !text.is_empty() {
                        builder.push_user(&text, at, window);
                    }
                }
            }
            "assistant" => {
                let content = value
                    .get("message")
                    .and_then(|message| message.get("content"));
                if let Some(content) = content {
                    builder.clear_live_status(at, window);
                    if let Some(blocks) = content.as_array() {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                                "tool_use" | "server_tool_use" => {
                                    let name = block.get("name").and_then(Value::as_str);
                                    builder.note_tool(name, at, window);
                                }
                                "text" => {
                                    if let Some(text) = block.get("text").and_then(Value::as_str)
                                        && !text.trim().is_empty()
                                    {
                                        builder.push_assistant(text, at, window);
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if let Some(text) = content.as_str() {
                        builder.push_assistant(text, at, window);
                    }
                }
            }
            "result" => {
                let is_error = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_error {
                    let error = value
                        .get("result")
                        .or_else(|| value.get("error"))
                        .or_else(|| value.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("The agent reported an error");
                    builder.finish_status(CodingTurnStatus::Failed, Some(error), at, window);
                } else {
                    builder.finish_status(CodingTurnStatus::Completed, None, at, window);
                }
            }
            "error" => {
                let error = value
                    .get("message")
                    .or_else(|| value.get("error"))
                    .or_else(|| value.get("result"))
                    .and_then(Value::as_str)
                    .unwrap_or("The agent reported an error");
                builder.finish_status(CodingTurnStatus::Failed, Some(error), at, window);
            }
            _ => {}
        }
    }
    builder.finish()
}

fn codex_user_text(content: &Value) -> String {
    let text = blocks_text(content, &["input_text", "text"], "\n");
    let trimmed = text.trim();
    if trimmed.is_empty()
        || CODEX_INJECTED_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return String::new();
    }
    trimmed.to_owned()
}

/// Parses one incremental Codex rollout JSONL slice.
#[must_use]
pub fn parse_codex_transcript(text: &str, window: Option<&TranscriptWindow>) -> TranscriptSlice {
    let mut builder = SliceBuilder::new();
    let mut event_messages: Vec<(bool, String, Option<Timestamp>)> = Vec::new();
    let mut saw_response_message = false;
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        let at = timestamp_field(&value, &["timestamp", "created_at", "time"]);
        if kind == "session_meta" {
            let payload = value.get("payload").unwrap_or(&value);
            builder.set_session_id(
                payload
                    .get("id")
                    .or_else(|| payload.get("session_id"))
                    .and_then(Value::as_str),
            );
            builder.set_cwd(payload.get("cwd").and_then(Value::as_str));
            continue;
        }
        match kind {
            "response_item" => {
                let Some(payload) = value.get("payload") else {
                    continue;
                };
                match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "message" => {
                        let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
                        let content = payload.get("content").unwrap_or(&Value::Null);
                        let visible = match window {
                            None => true,
                            Some(window) => at.is_some_and(|at| window.contains(at)),
                        };
                        match role {
                            "user" => {
                                saw_response_message |= visible;
                                let text = codex_user_text(content);
                                if !text.is_empty() {
                                    builder.push_user(&text, at, window);
                                }
                            }
                            "assistant" => {
                                saw_response_message |= visible;
                                let text = blocks_text(content, &["output_text", "text"], "\n");
                                if !text.trim().is_empty() {
                                    builder.push_assistant(&text, at, window);
                                }
                            }
                            _ => {}
                        }
                    }
                    "reasoning" => {
                        builder.note_live_status(CodingLiveStatus::Working, at, window);
                    }
                    "function_call" | "custom_tool_call" | "web_search_call"
                    | "local_shell_call" | "mcp_tool_call" => {
                        let tool = payload
                            .get("name")
                            .and_then(Value::as_str)
                            .or_else(|| payload.get("type").and_then(Value::as_str));
                        builder.note_tool(tool, at, window);
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        builder.clear_live_status(at, window);
                    }
                    _ => {}
                }
            }
            "event_msg" => {
                let Some(payload) = value.get("payload") else {
                    continue;
                };
                match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "task_started" => {
                        builder.note_live_status(CodingLiveStatus::Working, at, window);
                    }
                    "task_complete" => {
                        if let Some(message) =
                            payload.get("last_agent_message").and_then(Value::as_str)
                        {
                            event_messages.push((false, message.to_owned(), at));
                        }
                        builder.finish_status(CodingTurnStatus::Completed, None, at, window);
                    }
                    "task_failed" => {
                        let error = payload
                            .get("message")
                            .or_else(|| payload.get("error"))
                            .or_else(|| payload.get("last_agent_message"))
                            .and_then(Value::as_str)
                            .unwrap_or("The agent reported an error");
                        builder.finish_status(CodingTurnStatus::Failed, Some(error), at, window);
                    }
                    "error" => {
                        let error = payload
                            .get("message")
                            .or_else(|| payload.get("error"))
                            .and_then(Value::as_str)
                            .unwrap_or("The agent reported an error");
                        builder.finish_status(CodingTurnStatus::Failed, Some(error), at, window);
                    }
                    "user_message" => {
                        if let Some(message) = payload.get("message").and_then(Value::as_str) {
                            event_messages.push((true, message.to_owned(), at));
                        }
                    }
                    "agent_message" => {
                        if let Some(message) = payload.get("message").and_then(Value::as_str) {
                            event_messages.push((false, message.to_owned(), at));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !saw_response_message {
        for (is_user, message, at) in event_messages {
            if is_user {
                let injected = Value::String(message.clone());
                if codex_user_text(&injected).is_empty() {
                    continue;
                }
                builder.push_user(&message, at, window);
            } else {
                builder.push_assistant(&message, at, window);
            }
        }
    }
    builder.finish()
}

/// Parses one incremental pi session JSONL slice.
#[must_use]
pub fn parse_pi_transcript(text: &str, window: Option<&TranscriptWindow>) -> TranscriptSlice {
    let mut builder = SliceBuilder::new();
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "session" {
            builder.set_session_id(value.get("id").and_then(Value::as_str));
            builder.set_cwd(value.get("cwd").and_then(Value::as_str));
            continue;
        }
        if kind != "message" {
            continue;
        }
        let Some(message) = value.get("message") else {
            continue;
        };
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let at = timestamp_field(message, &["timestamp"])
            .or_else(|| timestamp_field(&value, &["timestamp"]));
        let content = message.get("content").unwrap_or(&Value::Null);
        match role {
            "user" => {
                let text = blocks_text(content, &["text"], "\n");
                if !text.trim().is_empty() {
                    builder.push_user(&text, at, window);
                }
            }
            "assistant" => {
                if let Some(blocks) = content.as_array() {
                    for block in blocks {
                        let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
                        if matches!(block_type, "toolCall" | "tool_use" | "tool_call") {
                            let name = block
                                .get("name")
                                .or_else(|| block.get("toolName"))
                                .or_else(|| block.get("tool"))
                                .and_then(Value::as_str);
                            builder.note_tool(name, at, window);
                        }
                    }
                }
                let text = blocks_text(content, &["text"], "\n");
                if !text.trim().is_empty() {
                    builder.push_assistant(&text, at, window);
                }
                if let Some(stop) = message.get("stopReason").and_then(Value::as_str) {
                    match stop {
                        "stop" | "endTurn" | "length" => {
                            builder.finish_status(CodingTurnStatus::Completed, None, at, window);
                        }
                        "error" | "aborted" => {
                            let error = message
                                .get("errorMessage")
                                .or_else(|| message.get("error"))
                                .and_then(Value::as_str)
                                .unwrap_or("The agent reported an error");
                            builder.finish_status(
                                CodingTurnStatus::Failed,
                                Some(error),
                                at,
                                window,
                            );
                        }
                        "toolUse" if builder.slice.live_status.is_none() => {
                            builder.note_live_status(CodingLiveStatus::Working, at, window);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    builder.finish()
}

fn projcache_cell<'a>(rows: &'a Value, name: &str) -> Option<&'a Value> {
    rows.get(name).and_then(|cell| cell.get("val"))
}

fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Null) | None => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Parses one DSH projection-cache document for live state and identity.
#[must_use]
pub fn parse_dsh_projcache(text: &str) -> DshProjection {
    let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
        return DshProjection::default();
    };
    let record = value.get("record");
    let identity = record.and_then(|record| record.get("identity"));
    let cwd = identity
        .and_then(|identity| identity.get("cwd"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let rows = record
        .and_then(|record| record.get("rows"))
        .filter(|rows| rows.is_object());
    let open_turn = rows.is_some_and(|rows| {
        let stats = projcache_cell(rows, "sessionStats");
        let boundary = projcache_cell(rows, "turnBoundary");
        let approval = projcache_cell(rows, "approvalState");
        json_truthy(stats.and_then(|stats| stats.get("openStep")))
            || boundary
                .and_then(|boundary| boundary.get("openTurnStartSeq"))
                .is_some_and(|value| !value.is_null())
            || approval
                .and_then(|approval| approval.get("turnOpen"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
    });
    let last_prompt_at = rows
        .and_then(|rows| projcache_cell(rows, "sessionListMetadata"))
        .and_then(|meta| meta.get("lastPromptAt"))
        .and_then(timestamp_from_value);
    let title = rows
        .and_then(|rows| projcache_cell(rows, "title"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            rows.and_then(|rows| projcache_cell(rows, "turnOutline"))
                .and_then(|outline| outline.get("turns"))
                .and_then(Value::as_array)
                .and_then(|turns| turns.last())
                .and_then(|turn| turn.get("prompt"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    DshProjection {
        cwd,
        open_turn,
        last_prompt_at,
        title,
    }
}

/// Parses one decompressed DSH session JSONL slice.
#[must_use]
pub fn parse_dsh_transcript(
    text: &str,
    projcache: Option<&str>,
    window: Option<&TranscriptWindow>,
) -> TranscriptSlice {
    let projection = projcache.map(parse_dsh_projcache);
    let mut builder = SliceBuilder::new();
    if let Some(projection) = &projection {
        builder.set_cwd(projection.cwd.as_deref());
        if window.is_none()
            && let Some(at) = projection.last_prompt_at
        {
            builder.note_time(at);
        }
    }
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        let at = timestamp_field(&value, &["time", "timestamp", "created_at"]);
        match kind {
            "session" => {
                builder.set_session_id(
                    value
                        .get("sessionId")
                        .or_else(|| value.pointer("/session/sessionId"))
                        .and_then(Value::as_str),
                );
                builder.set_cwd(
                    value
                        .get("cwd")
                        .or_else(|| value.pointer("/session/cwd"))
                        .and_then(Value::as_str),
                );
            }
            "turn/start" => {
                builder.note_live_status(CodingLiveStatus::Working, at, window);
            }
            "user/message" => {
                let data = value.get("data").unwrap_or(&Value::Null);
                let source_kind = data
                    .pointer("/source/kind")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !matches!(source_kind, "user" | "agent-message") {
                    continue;
                }
                let content = data.get("content").unwrap_or(&Value::Null);
                let text = blocks_text(content, &["text"], "\n");
                if !text.trim().is_empty() {
                    builder.push_user(&text, at, window);
                }
            }
            "assistant/message" => {
                let content = value
                    .pointer("/data/message/content")
                    .unwrap_or(&Value::Null);
                let text = blocks_text(content, &["text"], "\n");
                if !text.trim().is_empty() {
                    builder.push_assistant(&text, at, window);
                }
            }
            "turn/end" => {
                let reason = value.pointer("/data/reason");
                let reason_kind = reason
                    .and_then(|reason| reason.get("kind"))
                    .and_then(Value::as_str);
                let status = match reason_kind {
                    Some("completed" | "aborted" | "interrupted") => CodingTurnStatus::Completed,
                    _ => CodingTurnStatus::Failed,
                };
                let error = reason
                    .and_then(|reason| {
                        reason
                            .get("message")
                            .or_else(|| reason.get("error"))
                            .and_then(Value::as_str)
                    })
                    .or_else(|| value.get("error").and_then(Value::as_str))
                    .map(str::to_owned)
                    .or_else(|| {
                        (status == CodingTurnStatus::Failed).then(|| {
                            reason_kind.map_or_else(
                                || "The run ended without a reason".to_owned(),
                                |kind| format!("The run ended with reason \"{kind}\""),
                            )
                        })
                    });
                builder.finish_status(status, error.as_deref(), at, window);
            }
            "session/end-seed" => {
                builder.finish_status(CodingTurnStatus::Completed, None, at, window);
            }
            other if other.contains("tool") => {
                let data = value.get("data").unwrap_or(&Value::Null);
                if other.contains("result") || other.contains("end") {
                    builder.clear_live_status(at, window);
                } else {
                    let tool = tool_name_from_value(
                        data.get("tool")
                            .or_else(|| data.get("name"))
                            .or_else(|| data.get("toolName"))
                            .or_else(|| value.get("tool")),
                    );
                    builder.note_tool(tool.as_deref(), at, window);
                }
            }
            _ => {}
        }
    }
    if window.is_none()
        && builder.slice.status.is_none()
        && builder.slice.live_status.is_none()
        && projection
            .as_ref()
            .is_some_and(|projection| projection.open_turn)
    {
        builder.slice.live_status = Some(CodingLiveStatus::Working);
    }
    builder.finish()
}

fn opencode_messages(value: &Value, depth: usize) -> Option<&[Value]> {
    if depth > 4 {
        return None;
    }
    if let Some(items) = value.as_array() {
        return Some(items.as_slice());
    }
    let object = value.as_object()?;
    for key in ["messages", "items", "entries"] {
        if let Some(items) = object.get(key).and_then(Value::as_array) {
            return Some(items.as_slice());
        }
    }
    for key in ["session", "data"] {
        if let Some(nested) = object.get(key)
            && let Some(items) = opencode_messages(nested, depth + 1)
        {
            return Some(items);
        }
    }
    None
}

/// Reduces one official OpenCode `session export` JSON document.
///
/// Returns `None` when the payload is not a message list this build knows.
/// A window requires every accepted message to carry a timestamp in range, so
/// a historical reply never leaks a neighbouring turn.
#[must_use]
pub fn parse_opencode_export(
    text: &str,
    window: Option<&TranscriptWindow>,
) -> Option<TranscriptSlice> {
    let value = serde_json::from_str::<Value>(text.trim()).ok()?;
    let messages = opencode_messages(&value, 0)?;
    let mut builder = SliceBuilder::new();
    let info = value
        .get("session")
        .or_else(|| value.get("info"))
        .filter(|info| info.is_object());
    if let Some(info) = info {
        builder.set_session_id(
            info.get("id")
                .or_else(|| info.get("sessionID"))
                .and_then(Value::as_str),
        );
        builder.set_cwd(
            info.get("cwd")
                .or_else(|| info.get("directory"))
                .or_else(|| info.get("path"))
                .and_then(Value::as_str),
        );
    }
    for item in messages {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .or_else(|| item.pointer("/info/role").and_then(Value::as_str))
            .or_else(|| item.pointer("/message/role").and_then(Value::as_str));
        let Some(role @ ("user" | "assistant")) = role else {
            continue;
        };
        let at = item
            .pointer("/time/created")
            .or_else(|| item.get("created_at"))
            .or_else(|| item.get("timestamp"))
            .or_else(|| item.pointer("/info/time/created"))
            .and_then(timestamp_from_value);
        let parts = item.get("parts").filter(|parts| parts.is_array());
        if let Some(parts) = parts {
            for part in parts.as_array().into_iter().flatten() {
                let part_type = part.get("type").and_then(Value::as_str).unwrap_or("");
                if part_type == "tool" || part_type == "tool_use" || part_type == "tool-invocation"
                {
                    let tool = part
                        .get("tool")
                        .or_else(|| part.get("name"))
                        .or_else(|| part.get("toolName"));
                    builder.note_tool(tool.and_then(Value::as_str), at, window);
                }
            }
        }
        let content = item
            .get("content")
            .or_else(|| item.pointer("/message/content"))
            .or(parts)
            .unwrap_or(&Value::Null);
        let text = if let Some(parts) = content.as_array() {
            parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .filter(|text| !text.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(text) = content.as_str() {
            text.to_owned()
        } else {
            blocks_text(content, &["text"], "\n")
        };
        if !text.trim().is_empty() {
            match role {
                "user" => {
                    builder.push_user(&text, at, window);
                }
                "assistant" => {
                    builder.push_assistant(&text, at, window);
                }
                _ => {}
            }
        }
        if let Some(id) = item
            .get("sessionID")
            .or_else(|| item.get("session_id"))
            .and_then(Value::as_str)
        {
            builder.set_session_id(Some(id));
        }
    }
    if builder.slice.session_id.is_none() {
        builder.set_session_id(
            value
                .get("id")
                .or_else(|| value.pointer("/session/id"))
                .or_else(|| value.pointer("/info/id"))
                .and_then(Value::as_str),
        );
    }
    Some(builder.finish())
}

/// Dispatches one plain transcript text slice to its agent parser.
#[must_use]
pub fn parse_transcript_slice(
    kind: CodingAgentKind,
    text: &str,
    window: Option<&TranscriptWindow>,
) -> TranscriptSlice {
    match kind {
        CodingAgentKind::Dsh => parse_dsh_transcript(text, None, window),
        CodingAgentKind::Pi => parse_pi_transcript(text, window),
        CodingAgentKind::Codex => parse_codex_transcript(text, window),
        CodingAgentKind::Claude => parse_claude_transcript(text, window),
        CodingAgentKind::Agy => parse_agy_transcript(text, window),
        CodingAgentKind::Opencode => TranscriptSlice::default(),
    }
}

/// Extracts a transcript header's session id and working directory.
#[must_use]
pub fn parse_transcript_metadata(kind: CodingAgentKind, text: &str) -> TranscriptMetadata {
    let mut metadata = TranscriptMetadata::default();
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        match kind {
            CodingAgentKind::Agy => {
                if metadata.session_id.is_none() {
                    metadata.session_id = value
                        .get("conversation_id")
                        .or_else(|| value.get("conversationId"))
                        .and_then(Value::as_str)
                        .filter(|id| is_safe_session_id(id))
                        .map(str::to_owned);
                }
                if metadata.cwd.is_none() {
                    metadata.cwd = value
                        .get("workspace")
                        .or_else(|| value.get("cwd"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            CodingAgentKind::Claude => {
                if metadata.session_id.is_none() {
                    metadata.session_id = value
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .filter(|id| is_safe_session_id(id))
                        .map(str::to_owned);
                }
                if metadata.cwd.is_none() {
                    metadata.cwd = value.get("cwd").and_then(Value::as_str).map(str::to_owned);
                }
            }
            CodingAgentKind::Codex => {
                if value.get("type").and_then(Value::as_str) == Some("session_meta")
                    || metadata.session_id.is_none()
                        && metadata.cwd.is_none()
                        && value.get("payload").is_some()
                {
                    let payload = value.get("payload").unwrap_or(&value);
                    if metadata.session_id.is_none() {
                        metadata.session_id = payload
                            .get("id")
                            .or_else(|| payload.get("session_id"))
                            .and_then(Value::as_str)
                            .filter(|id| is_safe_session_id(id))
                            .map(str::to_owned);
                    }
                    if metadata.cwd.is_none() {
                        metadata.cwd = payload
                            .get("cwd")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                    }
                }
            }
            CodingAgentKind::Pi => {
                if value.get("type").and_then(Value::as_str) == Some("session") {
                    metadata.session_id = value
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| is_safe_session_id(id))
                        .map(str::to_owned);
                    metadata.cwd = value.get("cwd").and_then(Value::as_str).map(str::to_owned);
                }
            }
            CodingAgentKind::Dsh => {
                if value.get("type").and_then(Value::as_str) == Some("session") {
                    metadata.session_id = value
                        .get("sessionId")
                        .or_else(|| value.pointer("/session/sessionId"))
                        .and_then(Value::as_str)
                        .filter(|id| is_safe_session_id(id))
                        .map(str::to_owned);
                    metadata.cwd = value
                        .get("cwd")
                        .or_else(|| value.pointer("/session/cwd"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            CodingAgentKind::Opencode => {
                // OpenCode has no local text header; its CLI export reducer
                // reads metadata from the JSON document instead.
                break;
            }
        }
        if metadata.session_id.is_some() && metadata.cwd.is_some() {
            break;
        }
    }
    metadata
}

/// Reads the working directory a conversation last recorded in AGY's
/// `history.jsonl`, which carries `workspace` beside its `conversationId`.
#[must_use]
pub fn parse_agy_history_cwd(text: &str, id: &str) -> Option<String> {
    let mut current: Option<String> = None;
    let mut cwd = None;
    for line in text.lines() {
        let Some(value) = parse_json_line(line) else {
            continue;
        };
        if let Some(conversation) = value
            .get("conversationId")
            .or_else(|| value.get("conversation_id"))
            .and_then(Value::as_str)
            .filter(|conversation| !conversation.is_empty())
        {
            current = Some(conversation.to_owned());
        }
        if current.as_deref() == Some(id)
            && let Some(workspace) = value.get("workspace").and_then(Value::as_str)
            && !workspace.trim().is_empty()
        {
            cwd = Some(workspace.to_owned());
        }
    }
    cwd
}

fn clean_prompt_candidate(raw: &str) -> Option<String> {
    let cleaned = clean_text(raw);
    if cleaned.is_empty() || is_unexpanded_shell_expression(&cleaned) {
        return None;
    }
    let (text, _) = truncate_bytes(&cleaned, MAX_PROMPT_BYTES);
    Some(text)
}

fn stream_replies_lead(stream: &[String], transcript: &[String]) -> bool {
    if stream.is_empty() {
        return false;
    }
    if transcript.is_empty() {
        return true;
    }
    let stream_bytes: usize = stream.iter().map(String::len).sum();
    let transcript_bytes: usize = transcript.iter().map(String::len).sum();
    stream_bytes > transcript_bytes
        || (stream_bytes == transcript_bytes && stream.len() > transcript.len())
}

fn serialized_turn_len(turn: &CodingConversationTurn) -> usize {
    serde_json::to_string(turn).map_or(usize::MAX, |json| json.len())
}

fn longest_fitting_prefix(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_owned();
    }
    let ends: Vec<usize> = text
        .char_indices()
        .map(|(index, _)| index)
        .skip(1)
        .chain(std::iter::once(text.len()))
        .collect();
    let (mut low, mut high) = (0_usize, ends.len());
    while low < high {
        let mid = (low + high) / 2;
        if fits(&text[..ends[mid]]) {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low.checked_sub(1)
        .map_or_else(String::new, |index| text[..ends[index]].to_owned())
}

fn fit_turn_budget(turn: &mut CodingConversationTurn) {
    if serialized_turn_len(turn) <= MAX_TRANSCRIPT_TURN_BYTES {
        return;
    }
    turn.truncated = true;
    while turn.replies.len() > 1 && serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES {
        turn.replies.remove(0);
    }
    if serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES
        && let Some(last) = turn.replies.pop()
    {
        let fitted = longest_fitting_prefix(&last, |prefix| {
            let mut probe = turn.clone();
            probe.replies.push(prefix.to_owned());
            serialized_turn_len(&probe) <= MAX_TRANSCRIPT_TURN_BYTES
        });
        if !fitted.is_empty() {
            turn.replies.push(fitted);
        }
    }
    if serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES
        && let Some(prompt) = turn.prompt.clone()
    {
        let fitted = longest_fitting_prefix(&prompt, |prefix| {
            let mut probe = turn.clone();
            probe.prompt = (!prefix.is_empty()).then(|| prefix.to_owned());
            serialized_turn_len(&probe) <= MAX_TRANSCRIPT_TURN_BYTES
        });
        turn.prompt = (!fitted.is_empty()).then_some(fitted);
    }
    if serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES
        && let Some(error) = turn.error.clone()
    {
        let fitted = longest_fitting_prefix(&error, |prefix| {
            let mut probe = turn.clone();
            probe.error = (!prefix.is_empty()).then(|| prefix.to_owned());
            serialized_turn_len(&probe) <= MAX_TRANSCRIPT_TURN_BYTES
        });
        turn.error = (!fitted.is_empty()).then_some(fitted);
    }
    if serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES {
        turn.prompt_source = None;
    }
    if serialized_turn_len(turn) > MAX_TRANSCRIPT_TURN_BYTES {
        turn.agent_session_id = None;
    }
    debug_assert!(serialized_turn_len(turn) <= MAX_TRANSCRIPT_TURN_BYTES);
}

/// Fuses the retained process stream with the current turn's native
/// transcript slice using deterministic precedence rules.
///
/// `transcript` is `None` only when no safe transcript was readable; a
/// readable but empty slice is `Some(default)`, which allows an exited turn
/// to prove `no_turn_recorded`. `transcript_last_activity_at` is the file's
/// latest modification instant, used only when the stream is silent and the
/// transcript shows progress.
#[must_use]
pub fn merge_stream_and_transcript(
    kind: CodingAgentKind,
    command: &str,
    stdin_head: &str,
    running: bool,
    stream: &CodingConversationTurn,
    transcript: Option<&TranscriptSlice>,
    transcript_last_activity_at: Option<Timestamp>,
) -> CodingConversationTurn {
    let mut merged = stream.clone();
    merged.no_turn_recorded = false;

    if merged.agent_session_id.is_none() {
        merged.agent_session_id = transcript
            .and_then(|slice| slice.session_id.clone())
            .filter(|id| is_safe_session_id(id))
            .or_else(|| extract_session_from_command(kind, command));
    }

    let transcript_prompt = transcript
        .and_then(|slice| slice.prompt.as_deref())
        .and_then(clean_prompt_candidate);
    let stream_prompt = stream.prompt.as_deref().and_then(clean_prompt_candidate);
    let command_prompt = extract_prompt_from_command(kind, command, Some(stdin_head))
        .and_then(|prompt| clean_prompt_candidate(&prompt));
    let (prompt, prompt_source) = if let Some(prompt) = transcript_prompt {
        (Some(prompt), None)
    } else if let Some(prompt) = stream_prompt {
        (Some(prompt), None)
    } else if let Some(prompt) = command_prompt {
        (Some(prompt), None)
    } else {
        (
            None,
            stream
                .prompt_source
                .clone()
                .or_else(|| extract_prompt_source_from_command(kind, command)),
        )
    };
    merged.prompt = prompt;
    merged.prompt_source = prompt_source;

    let transcript_replies = transcript
        .map(|slice| slice.replies.as_slice())
        .filter(|replies| !replies.is_empty());
    let replies_from_transcript = if running {
        transcript_replies
            .filter(|replies| !stream_replies_lead(&stream.replies, replies))
            .is_some()
    } else {
        transcript_replies.is_some()
    };
    if replies_from_transcript {
        merged.replies = transcript_replies.unwrap_or_default().to_vec();
    } else {
        merged.replies = stream.replies.clone();
    }
    if transcript.is_some_and(|slice| slice.truncated) {
        merged.truncated = true;
    }

    if running {
        let stream_specific = matches!(
            stream.live_status,
            Some(
                CodingLiveStatus::Reading
                    | CodingLiveStatus::Editing
                    | CodingLiveStatus::RunningCommand
                    | CodingLiveStatus::Searching
            )
        );
        let stream_reports_progress = matches!(
            stream.live_status,
            Some(status) if status != CodingLiveStatus::Waiting
        ) || stream.activity_count > 0
            || stream.unstructured_output
            || !stream.replies.is_empty();
        let transcript_reports_progress = transcript.is_some_and(|slice| {
            slice.entered_session
                || slice.activity_count > 0
                || slice.live_status.is_some()
                || !slice.replies.is_empty()
        });
        if stream_reports_progress {
            merged.live_status = if stream_specific {
                stream.live_status
            } else {
                Some(CodingLiveStatus::Working)
            };
            merged.activity_count = stream
                .activity_count
                .max(transcript.map_or(0, |slice| slice.activity_count));
            merged.last_activity_at = stream
                .last_activity_at
                .or(transcript_last_activity_at)
                .or_else(|| transcript.and_then(|slice| slice.last_activity_at));
        } else if transcript_reports_progress {
            merged.live_status = Some(
                transcript
                    .and_then(|slice| slice.live_status)
                    .unwrap_or(CodingLiveStatus::Working),
            );
            merged.activity_count = transcript.map_or(0, |slice| slice.activity_count);
            merged.last_activity_at = transcript_last_activity_at
                .or_else(|| transcript.and_then(|slice| slice.last_activity_at));
        } else {
            merged.live_status = Some(CodingLiveStatus::Waiting);
            merged.activity_count = 0;
            merged.last_activity_at = None;
        }
        merged.unstructured_output = stream.unstructured_output;
    } else {
        merged.live_status = None;
        merged.activity_count = 0;
        merged.unstructured_output = false;
        merged.last_activity_at = None;
        if merged.status == CodingTurnStatus::Completed
            && merged.error.is_none()
            && let Some(slice) = transcript
            && slice.status == Some(CodingTurnStatus::Failed)
        {
            merged.status = CodingTurnStatus::Failed;
            merged.error = slice.error.clone();
        }
        if let Some(slice) = transcript
            && slice.user_messages == 0
            && slice.replies.is_empty()
            && !slice.truncated
            && stream.replies.is_empty()
        {
            merged.no_turn_recorded = true;
        }
    }

    fit_turn_budget(&mut merged);
    merged
}

fn extract_session_from_command(kind: CodingAgentKind, command: &str) -> Option<String> {
    crate::coding_conversation::extract_session_id_from_command(kind, command)
}

#[cfg(test)]
mod tests;
