//! The six coding agents Neha drives, recognized and reduced to the
//! natural-language conversation a person reads.
//!
//! This module is pure: no I/O, no clock, no environment. The Computer parses
//! its session's retained output here, the Space validates, scrubs, and
//! stitches turns here, and both share one recognition rule so a list row, an
//! exit capture, and a conversation view name the same agent.
//!
//! A coding agent is driven through ordinary `process_*` sessions. Its stream
//! protocol is not Neha's contract and may change upstream, so every parser
//! here is deliberately tolerant: a line that is not the JSON shape it knows
//! is skipped, a missing terminal event is reported as a failure rather than
//! as success, and the raw tool payloads are dropped instead of forwarded.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// The most bytes one turn's prompt keeps.
pub const MAX_PROMPT_BYTES: usize = 4 * 1024;
/// The most bytes one turn's replies keep together.
pub const MAX_REPLIES_BYTES: usize = 16 * 1024;
/// The longest business session id one agent may name.
pub const MAX_SESSION_ID_BYTES: usize = 128;

/// Why a conversation view has no structured turn to answer with.
pub const CONVERSATION_NOT_AGENT_NOTE: &str = "This session does not run a recognized coding agent, so it has no structured coding conversation. Read its raw output with process_read view: \"stream\".";
/// Why a Computer returned no structured conversation for a session.
pub const CONVERSATION_UNAVAILABLE_NOTE: &str = "This Computer returned no structured coding conversation for this session. Read its raw output with process_read view: \"stream\".";
/// Why an older Computer cannot answer the conversation view.
pub const CONVERSATION_OLD_COMPUTER_NOTE: &str = "This Computer cannot read a structured coding conversation because its software is older. Read its raw output with process_read view: \"stream\".";
/// Why a recorded turn has no prompt or reply.
pub const CONVERSATION_NO_TURN_NOTE: &str = "The coding agent exited before recording a turn in its transcript, so there is no prompt or reply. Read its raw output with process_read view: \"stream\".";
/// Why a finished turn has a prompt but no reply.
pub const CONVERSATION_NO_REPLY_NOTE: &str = "The coding agent recorded an instruction but no natural-language reply for this turn. Read its raw output with process_read view: \"stream\".";
/// Why a turn has neither a prompt nor a reply.
pub const CONVERSATION_NO_CONTENT_NOTE: &str = "The coding agent recorded no natural-language prompt or reply for this turn. Read its raw output with process_read view: \"stream\".";
/// The non-blocking reminder for a coding-agent command that masks its exit code.
pub const EXIT_CODE_MASKED_NOTE: &str = "A trailing command such as `; echo \"EXIT=$?\"` replaces the coding agent's exit code with 0, hiding failures; run the agent directly and read its result with process_read(view: \"conversation\").";
/// The non-blocking notice for a coding-agent command whose stdout is
/// redirected to a file, so the live conversation view and streaming output
/// cannot follow it.
pub const REDIRECTED_OUTPUT_NOTE: &str = "This coding agent's stdout is redirected to a file, so the live coding chat view and streaming output are unavailable; run the agent without stdout redirection to follow it live.";

/// Builds the conversation-view reply a Computer cannot answer with a turn.
///
/// The reply keeps the normal `ProcessReply` shape and carries a readable
/// explanation in `note` instead of an empty conversation object.
#[must_use]
pub fn unavailable_conversation_reply(session: &str, note: &str) -> crate::computer::ProcessReply {
    crate::computer::ProcessReply {
        session: session.to_owned(),
        stdout: Default::default(),
        stderr: Default::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        conversation: None,
        written: 0,
        note: Some(note.to_owned()),
        watch_id: None,
    }
}

/// Returns the degradation note for a turn with no natural-language content.
///
/// A turn with replies needs no note. An exited turn with only a prompt or
/// neither field points the Bot at the raw stream; a running turn with a
/// prompt is still structured enough to answer without one.
#[must_use]
pub fn conversation_degradation_note(
    turn: &CodingConversationTurn,
    exited: bool,
) -> Option<&'static str> {
    if turn.no_turn_recorded {
        return Some(CONVERSATION_NO_TURN_NOTE);
    }
    if turn.replies.iter().any(|reply| !reply.trim().is_empty()) {
        return None;
    }
    let has_prompt = turn
        .prompt
        .as_deref()
        .is_some_and(|prompt| !prompt.trim().is_empty());
    if !has_prompt {
        return Some(CONVERSATION_NO_CONTENT_NOTE);
    }
    exited.then_some(CONVERSATION_NO_REPLY_NOTE)
}

/// The agent that produced one conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum CodingAgentKind {
    /// DeepSeek Harness.
    Dsh,
    /// `pi` coding agent.
    Pi,
    /// OpenAI Codex CLI.
    Codex,
    /// Anthropic Claude Code.
    Claude,
    /// Google Antigravity CLI.
    Agy,
    /// OpenCode.
    Opencode,
}

impl CodingAgentKind {
    /// Every agent this build recognizes.
    pub const ALL: [Self; 6] = [
        Self::Dsh,
        Self::Pi,
        Self::Codex,
        Self::Claude,
        Self::Agy,
        Self::Opencode,
    ];

    /// The stable wire and record spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dsh => "dsh",
            Self::Pi => "pi",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
            Self::Opencode => "opencode",
        }
    }

    /// Reads the stable wire and record spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The command a person pastes to take this session over locally.
    ///
    /// `session_id` must already be a safe identifier; the caller validates it
    /// with [`is_safe_session_id`] and only passes what a shell can treat as
    /// one word. `dsh` resumes a session by its id alone, every other agent
    /// resumes through its own flag.
    #[must_use]
    pub fn resume_command(self, session_id: &str) -> Option<String> {
        if !is_safe_session_id(session_id) {
            return None;
        }
        Some(match self {
            Self::Dsh => session_id.to_owned(),
            Self::Pi => format!("pi --session {session_id}"),
            Self::Codex => format!("codex resume {session_id}"),
            Self::Claude => format!("claude --resume {session_id}"),
            Self::Agy => format!("agy --resume {session_id}"),
            Self::Opencode => format!("opencode -s {session_id}"),
        })
    }
}

/// Whether one agent's session id reached a terminal state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum CodingTurnStatus {
    /// The agent is still running.
    #[default]
    Running,
    /// The agent reached its own completion.
    Completed,
    /// The agent reported a failure or ended without completing.
    Failed,
    /// The agent was stopped before it finished.
    Stopped,
}

/// What a running coding agent is doing right now.
///
/// These are display words for one transient line; they are never stored, and
/// a finished turn has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum CodingLiveStatus {
    /// Waiting for the agent's first reply.
    Waiting,
    /// Reading or searching the project.
    Reading,
    /// Editing or writing files.
    Editing,
    /// Running a command or test.
    RunningCommand,
    /// Searching the web or the codebase.
    Searching,
    /// Working without a more specific action.
    Working,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// One turn of a coding conversation, as a Computer reduces it and the Space
/// stores it.
///
/// A turn is the natural language only: the prompt the Bot sent, the reply
/// paragraphs the agent streamed, a failure reason when there is one, and the
/// transient running word while the process is alive. Raw tool payloads never
/// enter this shape, so the snapshot stays small even when the underlying
/// stream is hundreds of kilobytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodingConversationTurn {
    /// The agent's business session id, when the stream named a safe one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// The instruction the Bot sent to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The safe basename of an input file passed to the agent when no inline
    /// prompt text could be recovered (for example `cat handoff.md | dsh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_source: Option<String>,
    /// The agent's reply paragraphs, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<String>,
    /// What the agent is doing now; only present while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_status: Option<CodingLiveStatus>,
    /// How many structured tool actions the agent has started in the retained
    /// stream; only populated while it runs.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub activity_count: u32,
    /// Whether the running agent has emitted non-empty stdout that does not
    /// follow a structured JSON event stream; only true while it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unstructured_output: bool,
    /// When the running process last emitted output, when known; only
    /// populated while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<crate::time::Timestamp>,
    /// How the turn ended, or that it still runs.
    #[serde(default)]
    pub status: CodingTurnStatus,
    /// The concise failure or refused-action reason, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Whether the stream's earliest bytes were lost or its text was trimmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Whether the process exited after proving that its bound native
    /// transcript recorded no user input and no reply for this turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_turn_recorded: bool,
    /// Whether the Space already attempted a one-shot historical transcript
    /// backfill for this stored snapshot.
    ///
    /// A Computer never sets this; it keeps a snapshot whose backfill found no
    /// record from asking the Computer again on every later open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backfill_attempted: bool,
}

/// Everything one stream parse needs to know about the session it read.
pub struct CodingConversationInput<'a> {
    /// The full command line the session runs.
    pub command: &'a str,
    /// The bounded input the Space wrote before the agent answered.
    pub stdin_head: &'a str,
    /// The retained standard output.
    pub stdout: &'a [u8],
    /// The retained standard error.
    pub stderr: &'a [u8],
    /// The exit code, when the process exited normally.
    pub exit_code: Option<i32>,
    /// The terminating signal, when the platform reported one.
    pub signal: Option<i32>,
    /// Whether the process still runs.
    pub running: bool,
    /// How many stdout bytes the ring dropped before the retained output.
    pub lost_bytes: u64,
    /// When the running process last emitted output, when known.
    pub last_activity_at: Option<crate::time::Timestamp>,
}

/// Whether a session id may be copied into a shell.
///
/// A copied identifier is a shell argument whenever the reader pastes it, so
/// it starts with a letter or digit and contains no quoting or metacharacter
/// any supported shell could interpret.
#[must_use]
pub fn is_safe_session_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    if bytes.len() > MAX_SESSION_ID_BYTES {
        return false;
    }
    bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Returns the coding agent a command line drives, if any.
///
/// The recognition skips the wrappers starters commonly put in front of the
/// program (`env`, `npx`, `pnpm exec`, `cd ... &&`, and `bash -c '...'` /
/// `sh -c '...'`) and accepts absolute or Windows-shimmed paths, matching the
/// Background Processes panel.
#[must_use]
pub fn detect_coding_agent_command(command: &str) -> Option<CodingAgentKind> {
    let (tokens, index) = resolved_command_tokens(command);
    match normalized_command_name(tokens.get(index)).as_str() {
        "dsh" => Some(CodingAgentKind::Dsh),
        "pi" => Some(CodingAgentKind::Pi),
        "codex" => Some(CodingAgentKind::Codex),
        "claude" => Some(CodingAgentKind::Claude),
        "agy" => Some(CodingAgentKind::Agy),
        "opencode" => Some(CodingAgentKind::Opencode),
        _ => None,
    }
}

/// Returns the business session id an explicit command line names, if any.
///
/// Only the positions each agent documents are read, and the result must pass
/// [`is_safe_session_id`], so a file path or a later shell word never becomes a
/// copied session identifier.
#[must_use]
pub fn extract_session_id_from_command(kind: CodingAgentKind, command: &str) -> Option<String> {
    let (tokens, index) = resolved_command_tokens(command);
    if index >= tokens.len() {
        return None;
    }
    if normalized_command_name(tokens.get(index)) != kind.as_str() {
        return None;
    }
    let args = &tokens[index + 1..];
    let found = match kind {
        CodingAgentKind::Dsh => flag_value(args, &["--session-id"], &[]),
        CodingAgentKind::Pi => flag_value(args, &["--session-id", "--session"], &["-p", "--print"]),
        CodingAgentKind::Codex => codex_session_id(args),
        CodingAgentKind::Claude => flag_value(
            args,
            &["--resume", "-r", "--session-id"],
            &["-p", "--print"],
        ),
        CodingAgentKind::Agy => flag_value(args, &["--resume", "--conversation", "-r"], &["-p"]),
        CodingAgentKind::Opencode => flag_value(args, &["--session", "-s"], &[]),
    }?;
    is_safe_session_id(&found).then_some(found)
}

/// Returns the instruction a command line or its standard input carries, if
/// any.
///
/// The prompt is the human's natural-language instruction, never a file path
/// or another option's value: a heredoc body wins, then one clearly positional
/// prompt, then the bounded standard input captured before the first output.
#[must_use]
pub fn extract_prompt_from_command(
    kind: CodingAgentKind,
    full_command: &str,
    stdin_head: Option<&str>,
) -> Option<String> {
    extract_prompt_details(kind, full_command, stdin_head).map(|(prompt, _)| prompt)
}

/// Reduces one session's retained streams to the natural language one turn
/// carries.
///
/// The parse reads the whole retained stream, skips an incomplete first line
/// after a ring eviction, drops every tool payload, merges streaming deltas
/// into reply paragraphs, and judges the terminal state from the agent's own
/// terminal event together with the exit status. `live_status` is present only
/// while `running` is true.
#[must_use]
pub fn parse_coding_conversation_turn(
    kind: CodingAgentKind,
    input: &CodingConversationInput<'_>,
) -> CodingConversationTurn {
    let mut truncated = input.lost_bytes > 0;

    let stdout = String::from_utf8_lossy(input.stdout);
    let mut events = parse_json_lines(&stdout, input.lost_bytes > 0);
    if events.is_empty() && !input.stderr.is_empty() {
        let stderr = String::from_utf8_lossy(input.stderr);
        let stderr_events = parse_json_lines(&stderr, false);
        if !stderr_events.is_empty() {
            events = stderr_events;
        }
    }
    let saw_events = !events.is_empty();

    let mut outcome = match kind {
        CodingAgentKind::Dsh => parse_dsh(&events),
        CodingAgentKind::Pi => parse_pi(&events),
        CodingAgentKind::Codex => parse_codex(&events),
        CodingAgentKind::Claude => parse_claude(&events),
        CodingAgentKind::Agy => parse_agy(&events),
        CodingAgentKind::Opencode => parse_opencode(&events),
    };
    if outcome.truncated {
        truncated = true;
    }

    // A user message echoed by the stream is the real prompt; the command line
    // only fills in when the stream did not carry one.
    let prompt = match outcome.prompt.take() {
        Some(prompt) => Some(prompt),
        None => match extract_prompt_details(kind, input.command, Some(input.stdin_head)) {
            Some((prompt, cut)) => {
                if cut {
                    truncated = true;
                }
                Some(prompt)
            }
            None => None,
        },
    };
    let prompt_source = if prompt.is_none() {
        extract_prompt_source_from_command(kind, input.command)
    } else {
        None
    };

    let mut replies_truncated = false;
    let replies = collect_replies(std::mem::take(&mut outcome.replies), &mut replies_truncated);
    if replies_truncated {
        truncated = true;
    }

    let unstructured_output =
        input.running && !saw_events && (!stdout.trim().is_empty() || input.lost_bytes > 0);
    let live_status = if input.running {
        if let Some(category) = outcome.active_tools.current() {
            Some(category)
        } else if outcome.saw_activity
            || !replies.is_empty()
            || input.lost_bytes > 0
            || unstructured_output
        {
            Some(CodingLiveStatus::Working)
        } else {
            Some(CodingLiveStatus::Waiting)
        }
    } else {
        None
    };

    let signal = input.signal.filter(|code| *code != 0);
    // `opencode` has no terminal success event of its own: its last
    // `step_finish` followed by end of stream is the completion, and a
    // non-zero exit already failed above. An exit code the Computer has not
    // filled in yet therefore does not turn a finished stream into a failure.
    let success_evidence = if saw_events {
        outcome.success
    } else {
        input.exit_code == Some(0)
    };

    let denied = outcome.denied_error.take();
    let status;
    let mut raw_error: Option<String> = None;
    if input.running {
        status = CodingTurnStatus::Running;
    } else if let Some(protocol_error) = outcome.protocol_error.take() {
        status = CodingTurnStatus::Failed;
        raw_error = Some(protocol_error);
    } else if let Some(signal) = signal.filter(|signal| is_crash_signal(*signal)) {
        status = CodingTurnStatus::Failed;
        raw_error = Some(format!(
            "The process was terminated by {}",
            signal_name(signal)
        ));
    } else if signal.is_some() && denied.is_none() {
        status = CodingTurnStatus::Stopped;
    } else if let Some(code) = input.exit_code.filter(|code| *code != 0) {
        status = CodingTurnStatus::Failed;
        raw_error = Some(
            denied
                .clone()
                .unwrap_or_else(|| format!("The process exited with code {code}")),
        );
    } else if success_evidence {
        status = CodingTurnStatus::Completed;
        raw_error = denied.clone();
    } else {
        status = CodingTurnStatus::Failed;
        raw_error = Some(
            denied
                .clone()
                .unwrap_or_else(|| "The run ended without a completion event".to_string()),
        );
    }

    let error = match status {
        CodingTurnStatus::Running | CodingTurnStatus::Stopped => None,
        CodingTurnStatus::Completed => raw_error.as_deref().and_then(normalize_error),
        CodingTurnStatus::Failed => Some(
            raw_error
                .as_deref()
                .and_then(normalize_error)
                .unwrap_or_else(|| "The run failed".to_string()),
        ),
    };

    CodingConversationTurn {
        agent_session_id: outcome
            .session_id
            .take()
            .filter(|session_id| is_safe_session_id(session_id)),
        prompt,
        prompt_source,
        replies,
        live_status,
        activity_count: if input.running {
            outcome.activity_count
        } else {
            0
        },
        unstructured_output,
        last_activity_at: if input.running {
            input.last_activity_at
        } else {
            None
        },
        status,
        error,
        truncated,
        no_turn_recorded: false,
        backfill_attempted: false,
    }
}

const MAX_ERROR_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommandToken {
    value: String,
    quoted: bool,
    /// An unquoted word ended against a shell operator that continues straight
    /// into more text (`--session-id=x;rm`). Such a boundary is not read as a
    /// flag value or an identifier.
    operator_attached: bool,
}

fn flush_token(
    tokens: &mut Vec<CommandToken>,
    value: &mut String,
    quoted: &mut bool,
    active: &mut bool,
    operator_attached: bool,
) {
    if !*active {
        return;
    }
    tokens.push(CommandToken {
        value: std::mem::take(value),
        quoted: *quoted,
        operator_attached,
    });
    *quoted = false;
    *active = false;
}

// The command summary keeps shell metacharacters and can end inside an open
// quote where it was truncated. Split on whitespace and unquoted operators
// while carrying quotes as literal grouping: double quotes accept `\"` and
// `\\`, single quotes stay literal, and a token left open at the end is an
// incomplete fragment and produces no match.
fn tokenize_command(line: &str) -> Vec<CommandToken> {
    let characters: Vec<char> = line.chars().collect();
    let mut tokens = Vec::new();
    let mut value = String::new();
    let mut quoted = false;
    let mut active = false;
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if quote == Some('\'') {
            if character == '\'' {
                quote = None;
            } else {
                value.push(character);
            }
            active = true;
            index += 1;
            continue;
        }
        if quote == Some('"') {
            if character == '\\' {
                if let Some(&escaped) = characters.get(index + 1) {
                    if escaped == '"' || escaped == '\\' {
                        value.push(escaped);
                        index += 2;
                    } else {
                        value.push(character);
                        index += 1;
                    }
                } else {
                    value.push(character);
                    index += 1;
                }
            } else if character == '"' {
                quote = None;
                index += 1;
            } else {
                value.push(character);
                index += 1;
            }
            active = true;
            continue;
        }
        match character {
            '\\' if characters.get(index + 1) == Some(&'\n') => {
                index += 2;
            }
            '\\' if characters.get(index + 1) == Some(&'\r')
                && characters.get(index + 2) == Some(&'\n') =>
            {
                index += 3;
            }
            '\'' | '"' => {
                quote = Some(character);
                quoted = true;
                active = true;
                index += 1;
            }
            character if character.is_whitespace() => {
                flush_token(&mut tokens, &mut value, &mut quoted, &mut active, false);
                index += 1;
            }
            '&' | '|' | ';' => {
                let doubled = character != ';' && characters.get(index + 1) == Some(&character);
                let width = if doubled { 2 } else { 1 };
                let following = characters.get(index + width);
                let attached =
                    active && !quoted && following.is_some_and(|next| !next.is_whitespace());
                flush_token(&mut tokens, &mut value, &mut quoted, &mut active, attached);
                let mut operator = String::new();
                operator.push(character);
                if doubled {
                    operator.push(character);
                }
                tokens.push(CommandToken {
                    value: operator,
                    quoted: false,
                    operator_attached: false,
                });
                index += width;
            }
            other => {
                value.push(other);
                active = true;
                index += 1;
            }
        }
    }
    if quote.is_none() {
        flush_token(&mut tokens, &mut value, &mut quoted, &mut active, false);
    }
    tokens
}

fn is_command_separator(token: &CommandToken) -> bool {
    !token.quoted && matches!(token.value.as_str(), "&&" | "||" | ";" | "|" | "&")
}

fn is_flag_boundary(token: &CommandToken) -> bool {
    is_command_separator(token) || (!token.quoted && token.value == "--")
}

fn is_env_assignment(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    let mut index = 1;
    while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_') {
        index += 1;
    }
    bytes.get(index) == Some(&b'=')
}

fn command_basename(value: &str) -> &str {
    match value.rfind('/').max(value.rfind('\\')) {
        Some(separator) => &value[separator + 1..],
        None => value,
    }
}

// Program names match case-insensitively and ignore the Windows command shim
// suffixes, so `C:\tools\dsh.exe`, `PI.EXE`, and `claude.cmd` name their tools.
fn normalized_command_name(token: Option<&CommandToken>) -> String {
    let Some(token) = token else {
        return String::new();
    };
    let base = command_basename(&token.value).to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    base
}

// The index of the program itself after the wrappers a starter commonly puts
// in front of it. A path prefix is kept intact until the caller takes its
// basename, so `/usr/local/bin/dsh` still names dsh.
fn executable_index(tokens: &[CommandToken]) -> usize {
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.value.is_empty() || is_env_assignment(&token.value) {
            index += 1;
            continue;
        }
        let name = normalized_command_name(Some(token));
        if name == "env" {
            index += 1;
            while index < tokens.len() {
                let option = tokens[index].value.as_str();
                if option == "-u" {
                    index += 2;
                    continue;
                }
                if option == "-i" || option == "--" {
                    index += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        if name == "npx" {
            index += 1;
            while tokens
                .get(index)
                .is_some_and(|token| token.value == "-y" || token.value == "--yes")
            {
                index += 1;
            }
            continue;
        }
        if name == "pnpm" && tokens.get(index + 1).map(|token| token.value.as_str()) == Some("exec")
        {
            index += 2;
            continue;
        }
        if matches!(name.as_str(), "cd" | "export" | "unset" | "set" | "umask") {
            // `cd <dir> && <command>` or `set -o pipefail; <command>`: prelude
            // builtins before `&&` or `;` are not the program that names the
            // tool. With no separator, the builtin is the only command on the
            // line, so its arguments are not a program.
            let mut separator = index + 1;
            while separator < tokens.len() {
                let candidate = &tokens[separator];
                if !candidate.quoted && (candidate.value == "&&" || candidate.value == ";") {
                    break;
                }
                separator += 1;
            }
            if separator >= tokens.len() {
                return tokens.len();
            }
            index = separator + 1;
            continue;
        }
        if is_command_separator(token) {
            index += 1;
            continue;
        }
        break;
    }
    index
}

const MAX_SHELL_UNWRAP_DEPTH: usize = 3;

/// Returns the embedded script when `tokens[index..]` invokes a POSIX shell
/// with `-c` (including combined short switches such as `-lc`, `-ec`, or
/// `-co pipefail`, `+o` switches, and `--` before the script operand).
fn shell_c_script(tokens: &[CommandToken], index: usize) -> Option<&str> {
    let name = normalized_command_name(tokens.get(index));
    if !matches!(
        name.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh"
    ) {
        return None;
    }
    let mut cursor = index + 1;
    let mut saw_c = false;
    while cursor < tokens.len() {
        let token = &tokens[cursor];
        if is_command_separator(token) {
            return None;
        }
        if token.quoted {
            break;
        }
        if token.value == "--" {
            cursor += 1;
            break;
        }
        if token.value.starts_with("--") {
            cursor += 1;
            continue;
        }
        if (token.value.starts_with('-') || token.value.starts_with('+')) && token.value.len() > 1 {
            let prefix = token.value.as_bytes()[0];
            let flags = &token.value[1..];
            if !flags.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return None;
            }
            if prefix == b'-' && flags.contains('c') {
                saw_c = true;
            }
            // Each `o` in a short option cluster (such as `-o pipefail`,
            // `+o posix`, `-oc pipefail`, `-eoc pipefail`, or
            // `-oo pipefail errexit`) consumes one following token as its
            // option name.
            let option_args = flags.bytes().filter(|&byte| byte == b'o').count();
            for offset in 1..=option_args {
                let arg = tokens.get(cursor + offset)?;
                if is_command_separator(arg) {
                    return None;
                }
            }
            cursor += 1 + option_args;
            continue;
        }
        break;
    }
    if !saw_c {
        return None;
    }
    let script = tokens.get(cursor)?;
    if is_command_separator(script) {
        return None;
    }
    Some(script.value.as_str())
}

/// Splits `text` into logical command lines, keeping newlines inside single or
/// double quotes intact while splitting on unquoted newlines.
fn logical_command_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut quote: Option<u8> = None;
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(b'\'') => {
                if byte == b'\'' {
                    quote = None;
                }
            }
            Some(b'"') => {
                if byte == b'\\' && index + 1 < bytes.len() {
                    index += 2;
                    continue;
                }
                if byte == b'"' {
                    quote = None;
                }
            }
            Some(_) => {}
            None => match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'#' if index == start
                    || matches!(
                        bytes[index - 1],
                        b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|'
                    ) =>
                {
                    while index < bytes.len() && bytes[index] != b'\n' {
                        index += 1;
                    }
                    continue;
                }
                b'\\' => {
                    if bytes.get(index + 1) == Some(&b'\n') {
                        index += 2;
                        continue;
                    }
                    if bytes.get(index + 1) == Some(&b'\r') && bytes.get(index + 2) == Some(&b'\n')
                    {
                        index += 3;
                        continue;
                    }
                    if matches!(bytes.get(index + 1), Some(b'\'' | b'"' | b'\\')) {
                        index += 2;
                        continue;
                    }
                }
                b'\n' => {
                    let trimmed = text[start..index].trim_end_matches('\r').trim();
                    if !trimmed.is_empty() {
                        lines.push(trimmed);
                    }
                    start = index + 1;
                }
                _ => {}
            },
        }
        index += 1;
    }
    let tail = text[start..].trim_end_matches('\r').trim();
    if !tail.is_empty() {
        lines.push(tail);
    }
    lines
}

fn is_coding_agent_name(name: &str) -> bool {
    matches!(name, "dsh" | "pi" | "codex" | "claude" | "agy" | "opencode")
}

/// If `tokens[index..]` is `cat <file> | <coding-agent ...>`, returns the
/// token index of the downstream coding agent and the single file argument
/// passed to `cat`.
fn piped_cat_to_agent(tokens: &[CommandToken], index: usize) -> Option<(usize, &str)> {
    if normalized_command_name(tokens.get(index)) != "cat" {
        return None;
    }
    let mut cursor = index + 1;
    let mut file: Option<&str> = None;
    while cursor < tokens.len() {
        let token = &tokens[cursor];
        if !token.quoted && token.value == "|" {
            let rhs_tokens = &tokens[cursor + 1..];
            let rhs_offset = executable_index(rhs_tokens);
            let rhs_index = cursor + 1 + rhs_offset;
            let rhs_name = normalized_command_name(tokens.get(rhs_index));
            if is_coding_agent_name(&rhs_name) {
                return file.map(|path| (rhs_index, path));
            }
            return None;
        }
        if is_command_separator(token) {
            return None;
        }
        if !token.quoted && token.value == "--" {
            cursor += 1;
            continue;
        }
        if !token.quoted && token.value.starts_with('-') {
            cursor += 1;
            continue;
        }
        if file.is_some() {
            return None;
        }
        file = Some(token.value.as_str());
        cursor += 1;
    }
    None
}

/// Walks quote-aware logical lines, skipping comments and pure prelude lines
/// (such as `unset DEEPSEEK_API_KEY` or `set -euo pipefail`), and returns the
/// first line that resolves to an executable command.
fn first_executable_command_tokens(text: &str) -> (Vec<CommandToken>, usize) {
    let mut fallback = (Vec::new(), 0);
    for (idx, line) in logical_command_lines(text).into_iter().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let tokens = tokenize_command(line);
        let mut index = executable_index(&tokens);
        if let Some((rhs_index, _)) = piped_cat_to_agent(&tokens, index) {
            index = rhs_index;
        }
        if index < tokens.len() {
            return (tokens, index);
        }
        if idx == 0 {
            fallback = (tokens, index);
        }
    }
    fallback
}

/// Tokenizes a command's headline and unwraps `sh`/`bash`/`zsh` `-c '...'`
/// wrappers (including after `cd ... &&`, `env ...`, or multi-line prelude
/// builtins) so detection, session id extraction, and prompt extraction all
/// see the inner coding-agent command.
fn resolved_command_tokens(command: &str) -> (Vec<CommandToken>, usize) {
    let (mut tokens, mut index) = first_executable_command_tokens(command);
    for _ in 0..MAX_SHELL_UNWRAP_DEPTH {
        let Some(script) = shell_c_script(&tokens, index) else {
            break;
        };
        let (inner, inner_index) = first_executable_command_tokens(script);
        if inner_index >= inner.len() {
            break;
        }
        tokens = inner;
        index = inner_index;
    }
    (tokens, index)
}

// The next argument after one of these is prompt text, not another option.
const PROMPT_VALUE_FLAGS: [&str; 3] = ["-p", "--prompt", "--print"];

fn match_value_flag<'a>(token: &'a CommandToken, names: &[&str]) -> Option<Option<&'a str>> {
    for name in names {
        if token.value == *name {
            return Some(None);
        }
        if let Some(rest) = token
            .value
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
        {
            return Some(Some(rest));
        }
    }
    None
}

/// Reads one session-id flag's value.
///
/// `prompt_bool_flags` names the "print mode" switches whose *next* token is
/// not a value: `pi`, `claude`, and `agy` take the prompt positionally after
/// `-p`, so skipping a token there would swallow the very flag being read
/// (`claude -p --resume <id>`).
fn flag_value(args: &[CommandToken], names: &[&str], prompt_bool_flags: &[&str]) -> Option<String> {
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        if is_flag_boundary(token) {
            return None;
        }
        if token.quoted {
            index += 1;
            continue;
        }
        match match_value_flag(token, names) {
            Some(None) => {
                let value = args.get(index + 1)?;
                if is_flag_boundary(value) {
                    return None;
                }
                if value.operator_attached && !value.quoted {
                    return None;
                }
                return Some(value.value.clone());
            }
            Some(Some(value)) => {
                if token.operator_attached {
                    return None;
                }
                return Some(value.to_string());
            }
            None => {}
        }
        if PROMPT_VALUE_FLAGS.contains(&token.value.as_str()) {
            let value = args.get(index + 1)?;
            if is_flag_boundary(value) {
                return None;
            }
            // A print switch followed by exactly the flag being read must not
            // swallow it: `claude -p --resume <id>` is a resume even though the
            // references recommend the other order. Anything else after the
            // switch stays what it was — prompt text — so an attached
            // `--resume=<id>` there is still not read as a flag.
            if prompt_bool_flags.contains(&token.value.as_str())
                && names.contains(&value.value.as_str())
            {
                index += 1;
                continue;
            }
            index += 2;
            continue;
        }
        index += 1;
    }
    None
}

const CODEX_GLOBAL_VALUE_FLAGS: [&str; 12] = [
    "-a",
    "--ask-for-approval",
    "-s",
    "--sandbox",
    "-m",
    "--model",
    "-c",
    "--config",
    "-p",
    "--profile",
    "-C",
    "--cd",
];
const CODEX_GLOBAL_BOOL_FLAGS: [&str; 6] = [
    "--full-auto",
    "--dangerously-bypass-approvals-and-sandbox",
    "--oss",
    "--search",
    "--strict-config",
    "--no-daemon",
];

fn codex_session_id(args: &[CommandToken]) -> Option<String> {
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        if is_flag_boundary(token) {
            return None;
        }
        if token.quoted {
            return None;
        }
        match match_value_flag(token, &CODEX_GLOBAL_VALUE_FLAGS) {
            Some(None) => {
                let value = args.get(index + 1)?;
                if is_flag_boundary(value) {
                    return None;
                }
                if value.operator_attached && !value.quoted {
                    return None;
                }
                index += 2;
                continue;
            }
            Some(Some(_)) => {
                if token.operator_attached {
                    return None;
                }
                index += 1;
                continue;
            }
            None => {}
        }
        if CODEX_GLOBAL_BOOL_FLAGS.contains(&token.value.as_str()) {
            index += 1;
            continue;
        }
        if token.value == "resume" {
            let id = args.get(index + 1)?;
            if is_flag_boundary(id) || id.operator_attached {
                return None;
            }
            return Some(id.value.clone());
        }
        if token.value == "exec" {
            let next = args.get(index + 1)?;
            if is_flag_boundary(next) || next.quoted || next.operator_attached {
                return None;
            }
            if next.value != "resume" {
                return None;
            }
            let id = args.get(index + 2)?;
            if is_flag_boundary(id) || id.operator_attached {
                return None;
            }
            return Some(id.value.clone());
        }
        return None;
    }
    None
}

fn looks_like_path(value: &str) -> bool {
    if value.starts_with('/')
        || value.starts_with("./")
        || value.starts_with("../")
        || value.starts_with('~')
    {
        return true;
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    value.contains('\\') && !value.chars().any(char::is_whitespace)
}

// A redirection operand: an optional file descriptor, an operator, then at
// most one word (`2>err.log`, `<<'EOF'`, `>`). A prompt that merely starts
// with a shell character (`"<div> fix the markup"`) carries a space after the
// operator and is not one.
fn is_redirection(token: &CommandToken) -> bool {
    let mut rest = token.value.as_str();
    rest = rest.trim_start_matches(|character: char| character.is_ascii_digit());
    if !rest.starts_with('<') && !rest.starts_with('>') {
        return false;
    }
    rest = rest.trim_start_matches(['<', '>', '&', '-']);
    !rest.chars().any(char::is_whitespace)
}

// `2>&1`, `>>`, `>`, `>&2`: a token that is nothing but the operator. Only an
// unquoted one takes the next word as its target; a here-document marker such
// as `<<'EOF'` carries its delimiter in the same token, and its body is read
// by the command's own here-document parse instead.
fn is_pure_redirection_operator(token: &CommandToken) -> bool {
    let value = token
        .value
        .trim_start_matches(|character: char| character.is_ascii_digit());
    !token.quoted
        && !value.is_empty()
        && value
            .chars()
            .all(|character| matches!(character, '<' | '>' | '&' | '-'))
}

// Shell redirections are not arguments to the agent. Skip the token and, for
// an operator written apart from its target, the target word too; an fd
// duplication such as `2>&1` spans three tokens because `&` is an operator.
fn redirection_skip(args: &[CommandToken], index: usize) -> usize {
    let token = &args[index];
    if let (Some(next), Some(target)) = (args.get(index + 1), args.get(index + 2))
        && !next.quoted
        && next.value == "&"
    {
        let target_value = target.value.as_str();
        if target_value == "-"
            || (!target_value.is_empty()
                && target_value
                    .chars()
                    .all(|character| character.is_ascii_digit()))
        {
            return index + 3;
        }
    }
    if is_pure_redirection_operator(token)
        && let Some(next) = args.get(index + 1)
        && !is_command_separator(next)
        && !is_flag_boundary(next)
    {
        return index + 2;
    }
    index + 1
}

fn accept_prompt_candidate(value: &str) -> Option<(String, bool)> {
    if value == "-" || looks_like_path(value) {
        return None;
    }
    let cleaned = clean_text(value);
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_bytes(&cleaned, MAX_PROMPT_BYTES))
}

fn scan_prompt_args(
    args: &[CommandToken],
    value_flags: &[&str],
    bool_flags: &[&str],
) -> Option<(String, bool)> {
    let mut index = 0;
    let mut after_double_dash = false;
    while index < args.len() {
        let token = &args[index];
        if is_command_separator(token) {
            return None;
        }
        if is_redirection(token) {
            index = redirection_skip(args, index);
            continue;
        }
        if !after_double_dash && token.value == "--" {
            after_double_dash = true;
            index += 1;
            continue;
        }
        if after_double_dash {
            if token.value.trim().is_empty() {
                index += 1;
                continue;
            }
            return accept_prompt_candidate(&token.value);
        }
        if token.value.trim().is_empty() {
            index += 1;
            continue;
        }
        if token.value == "-" {
            return None;
        }
        if token.value.starts_with('-') {
            match match_value_flag(token, value_flags) {
                Some(Some(_)) => {
                    index += 1;
                    continue;
                }
                Some(None) => {
                    let value = args.get(index + 1)?;
                    if is_flag_boundary(value) {
                        return None;
                    }
                    index += 2;
                    continue;
                }
                None => {}
            }
            if bool_flags.contains(&token.value.as_str()) {
                index += 1;
                continue;
            }
            return None;
        }
        return accept_prompt_candidate(&token.value);
    }
    None
}

const DSH_PROMPT_VALUE_FLAGS: [&str; 8] = [
    "--profile",
    "--session-id",
    "--approval-policy",
    "--add-dir",
    "--permission-mode",
    "--patch",
    "--model",
    "--provider",
];
const DSH_PROMPT_BOOL_FLAGS: [&str; 3] = ["--json", "--help", "--version"];
const PI_PROMPT_VALUE_FLAGS: [&str; 7] = [
    "--session-id",
    "--session",
    "--mode",
    "--model",
    "--provider",
    "--tools",
    "--thinking",
];
const PI_PROMPT_BOOL_FLAGS: [&str; 5] =
    ["-p", "--print", "--approve", "--no-approve", "--no-session"];
const CLAUDE_PROMPT_VALUE_FLAGS: [&str; 12] = [
    "--output-format",
    "--permission-mode",
    "--session-id",
    "--resume",
    "-r",
    "--model",
    "--max-turns",
    "--allowedTools",
    "--tools",
    "--add-dir",
    "--system-prompt",
    "--append-system-prompt",
];
const CLAUDE_PROMPT_BOOL_FLAGS: [&str; 9] = [
    "-p",
    "--print",
    "--verbose",
    "--include-partial-messages",
    "--dangerously-skip-permissions",
    "--continue",
    "-c",
    "--sso",
    "--fork-session",
];
const AGY_PROMPT_VALUE_FLAGS: [&str; 8] = [
    "--output-format",
    "--mode",
    "--model",
    "--effort",
    "--add-dir",
    "--resume",
    "--conversation",
    "-r",
];
const AGY_PROMPT_BOOL_FLAGS: [&str; 5] = [
    "-p",
    "--no-server",
    "--sandbox",
    "--dangerously-skip-permissions",
    "--help",
];
const CODEX_PROMPT_VALUE_FLAGS: [&str; 16] = [
    "-a",
    "--ask-for-approval",
    "-s",
    "--sandbox",
    "-m",
    "--model",
    "-c",
    "--config",
    "-p",
    "--profile",
    "-C",
    "--cd",
    "-o",
    "--output-last-message",
    "--color",
    "--add-dir",
];
const CODEX_PROMPT_BOOL_FLAGS: [&str; 10] = [
    "--full-auto",
    "--dangerously-bypass-approvals-and-sandbox",
    "--oss",
    "--search",
    "--json",
    "--skip-git-repo-check",
    "--worktree",
    "--approve-for-me",
    "--strict-config",
    "--no-daemon",
];
const OPENCODE_PROMPT_VALUE_FLAGS: [&str; 6] =
    ["--format", "--session", "-s", "--model", "-m", "--provider"];
const OPENCODE_PROMPT_BOOL_FLAGS: [&str; 3] = ["--standalone", "--auto", "--print-logs"];

fn scan_codex_prompt(args: &[CommandToken]) -> Option<(String, bool)> {
    let mut index = 0;
    let mut after_double_dash = false;
    while index < args.len() {
        let token = &args[index];
        if is_command_separator(token) {
            return None;
        }
        if is_redirection(token) {
            index = redirection_skip(args, index);
            continue;
        }
        if !after_double_dash && token.value == "--" {
            after_double_dash = true;
            index += 1;
            continue;
        }
        if after_double_dash {
            if token.value.trim().is_empty() {
                index += 1;
                continue;
            }
            return accept_prompt_candidate(&token.value);
        }
        if token.value.trim().is_empty() {
            index += 1;
            continue;
        }
        if token.value == "-" {
            return None;
        }
        if token.value.starts_with('-') {
            match match_value_flag(token, &CODEX_PROMPT_VALUE_FLAGS) {
                Some(Some(_)) => {
                    index += 1;
                    continue;
                }
                Some(None) => {
                    let value = args.get(index + 1)?;
                    if is_flag_boundary(value) {
                        return None;
                    }
                    index += 2;
                    continue;
                }
                None => {}
            }
            if CODEX_PROMPT_BOOL_FLAGS.contains(&token.value.as_str()) {
                index += 1;
                continue;
            }
            return None;
        }
        match token.value.as_str() {
            "exec" => {
                let next = args.get(index + 1)?;
                if is_command_separator(next) {
                    return None;
                }
                if next.value == "review" {
                    return None;
                }
                if next.value == "resume" {
                    let id = args.get(index + 2)?;
                    if is_flag_boundary(id) || id.value.is_empty() || id.value.starts_with('-') {
                        return None;
                    }
                    index += 3;
                    continue;
                }
                index += 1;
            }
            "resume" => {
                let id = args.get(index + 1)?;
                if is_flag_boundary(id) || id.value.is_empty() || id.value.starts_with('-') {
                    return None;
                }
                index += 2;
            }
            "review" => {
                index += 1;
            }
            _ => return accept_prompt_candidate(&token.value),
        }
    }
    None
}

fn scan_opencode_prompt(args: &[CommandToken]) -> Option<(String, bool)> {
    let first = args.first()?;
    if is_command_separator(first) || first.value != "run" {
        return None;
    }
    scan_prompt_args(
        &args[1..],
        &OPENCODE_PROMPT_VALUE_FLAGS,
        &OPENCODE_PROMPT_BOOL_FLAGS,
    )
}

fn extract_positional_prompt(kind: CodingAgentKind, full_command: &str) -> Option<(String, bool)> {
    let (tokens, index) = resolved_command_tokens(full_command);
    if index >= tokens.len() {
        return None;
    }
    if normalized_command_name(tokens.get(index)) != kind.as_str() {
        return None;
    }
    let args = &tokens[index + 1..];
    let extracted = match kind {
        CodingAgentKind::Dsh => {
            scan_prompt_args(args, &DSH_PROMPT_VALUE_FLAGS, &DSH_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Pi => {
            scan_prompt_args(args, &PI_PROMPT_VALUE_FLAGS, &PI_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Claude => {
            scan_prompt_args(args, &CLAUDE_PROMPT_VALUE_FLAGS, &CLAUDE_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Codex => scan_codex_prompt(args),
        CodingAgentKind::Agy => {
            scan_prompt_args(args, &AGY_PROMPT_VALUE_FLAGS, &AGY_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Opencode => scan_opencode_prompt(args),
    }?;
    if is_unexpanded_shell_expression(&extracted.0) {
        return None;
    }
    Some(extracted)
}

/// Whether an extracted positional prompt is solely an unexpanded shell
/// substitution or parameter expansion (such as `$(cat prompt.md)`,
/// `` `cat prompt.md` ``, `$PROMPT`, or `${PROMPT}`), which would expose raw
/// shell syntax instead of the real prompt text.
pub(crate) fn is_unexpanded_shell_expression(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    // `$(...)` spanning the entire prompt with balanced parentheses.
    if let Some(rest) = trimmed.strip_prefix("$(")
        && rest.ends_with(')')
    {
        let mut depth: usize = 1;
        let mut quote: Option<char> = None;
        let mut chars = rest.chars().peekable();
        let mut closed_at_end = false;
        while let Some(ch) = chars.next() {
            if let Some(open) = quote {
                if open == '"' && ch == '\\' {
                    chars.next();
                    continue;
                }
                if ch == open {
                    quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '\\' => {
                    chars.next();
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        closed_at_end = chars.peek().is_none();
                        break;
                    }
                }
                _ => {}
            }
        }
        if closed_at_end {
            return true;
        }
    }
    // Backtick command substitution `` `...` `` spanning the entire prompt.
    if let Some(inner) = trimmed.strip_prefix('`').and_then(|s| s.strip_suffix('`'))
        && !inner.is_empty()
    {
        let mut escaped = false;
        let mut has_unescaped_backtick = false;
        for ch in inner.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '`' {
                has_unescaped_backtick = true;
                break;
            }
        }
        if !has_unescaped_backtick && !escaped {
            return true;
        }
    }
    // `${...}` parameter expansion spanning the entire prompt.
    if let Some(rest) = trimmed.strip_prefix("${")
        && rest.ends_with('}')
    {
        let mut depth: usize = 1;
        let mut chars = rest.chars().peekable();
        let mut closed_at_end = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    chars.next();
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        closed_at_end = chars.peek().is_none();
                        break;
                    }
                }
                _ => {}
            }
        }
        if closed_at_end {
            return true;
        }
    }
    // `$VAR` parameter expansion spanning the entire prompt.
    if let Some(name) = trimmed.strip_prefix('$') {
        let mut chars = name.chars();
        if let Some(first) = chars.next()
            && (first.is_ascii_alphabetic() || first == '_')
            && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return true;
        }
    }
    false
}

fn find_heredoc_marker(header: &str) -> Option<usize> {
    let bytes = header.as_bytes();
    let mut index = 0;
    let mut quote: Option<char> = None;
    let mut subshell_quotes: Vec<Option<char>> = Vec::new();
    while index < header.len() {
        let character = header[index..].chars().next()?;
        if let Some(open) = quote {
            if open == '"' && character == '\\' {
                index += 1;
                if let Some(next) = header[index..].chars().next() {
                    index += next.len_utf8();
                }
                continue;
            }
            // POSIX shells expand `$(...)` inside double quotes, so a heredoc
            // such as `-p "$(cat <<'EOF'\n...\nEOF\n)"` is unquoted inside
            // that command substitution.
            if open == '"' && character == '$' && bytes.get(index + 1) == Some(&b'(') {
                subshell_quotes.push(Some('"'));
                quote = None;
                index += 2;
                continue;
            }
            if character == open {
                quote = None;
            }
            index += character.len_utf8();
            continue;
        }
        match character {
            '\'' | '"' => {
                quote = Some(character);
                index += character.len_utf8();
            }
            '\\' => {
                index += 1;
                if let Some(next) = header[index..].chars().next() {
                    index += next.len_utf8();
                }
            }
            '(' => {
                if !subshell_quotes.is_empty() {
                    subshell_quotes.push(None);
                }
                index += 1;
            }
            ')' => {
                if let Some(outer) = subshell_quotes.pop() {
                    quote = outer;
                }
                index += 1;
            }
            '<' => {
                let doubled = bytes.get(index + 1) == Some(&b'<');
                let tripled = bytes.get(index + 2) == Some(&b'<');
                let preceded = index > 0 && bytes[index - 1] == b'<';
                if doubled && !tripled && !preceded {
                    return Some(index);
                }
                index += 1;
            }
            _ => index += character.len_utf8(),
        }
    }
    None
}

fn parse_heredoc_delimiter(header: &str, marker: usize) -> Option<(bool, String)> {
    let bytes = header.as_bytes();
    let mut cursor = marker + 2;
    let strip_tabs = bytes.get(cursor) == Some(&b'-');
    if strip_tabs {
        cursor += 1;
    }
    while matches!(bytes.get(cursor), Some(b' ' | b'\t')) {
        cursor += 1;
    }
    let first = *bytes.get(cursor)?;
    let mut delimiter = String::new();
    if first == b'\'' || first == b'"' {
        let open = first as char;
        cursor += 1;
        let mut closed = false;
        while cursor < header.len() {
            let character = header[cursor..].chars().next()?;
            if open == '"' && character == '\\' {
                cursor += 1;
                if let Some(next) = header[cursor..].chars().next() {
                    delimiter.push(next);
                    cursor += next.len_utf8();
                }
                continue;
            }
            if character == open {
                closed = true;
                break;
            }
            delimiter.push(character);
            cursor += character.len_utf8();
        }
        if !closed {
            return None;
        }
    } else {
        while cursor < header.len() {
            let character = header[cursor..].chars().next()?;
            if character.is_whitespace()
                || matches!(character, ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`')
            {
                break;
            }
            if character == '\\' {
                cursor += 1;
                if let Some(next) = header[cursor..].chars().next() {
                    delimiter.push(next);
                    cursor += next.len_utf8();
                }
                continue;
            }
            delimiter.push(character);
            cursor += character.len_utf8();
        }
    }
    if delimiter.is_empty() {
        None
    } else {
        Some((strip_tabs, delimiter))
    }
}

fn collect_heredoc_body(rest: &str, delimiter: &str, strip_tabs: bool) -> Option<String> {
    let mut body = String::new();
    let mut line_start = 0;
    let mut first_line = true;
    loop {
        let (line, next) = match rest[line_start..].find('\n') {
            Some(offset) => (
                &rest[line_start..line_start + offset],
                Some(line_start + offset + 1),
            ),
            None => (&rest[line_start..], None),
        };
        let line = line.strip_suffix('\r').unwrap_or(line);
        let candidate = if strip_tabs {
            line.trim_start_matches('\t')
        } else {
            line
        };
        if candidate == delimiter {
            return Some(body);
        }
        if !first_line {
            body.push('\n');
        }
        body.push_str(candidate);
        first_line = false;
        {
            let next = next?;
            line_start = next
        }
    }
}

fn extract_heredoc_prompt(command: &str) -> Option<(String, bool)> {
    let mut offset = 0;
    for line in command.split('\n') {
        let line_end = offset + line.len();
        let trimmed = line.strip_suffix('\r').unwrap_or(line).trim();
        let rest = if line_end < command.len() {
            line_end + 1
        } else {
            line_end
        };
        if trimmed.is_empty() || trimmed.starts_with('#') {
            offset = rest;
            continue;
        }
        if let Some(marker) = find_heredoc_marker(trimmed) {
            let (strip_tabs, delimiter) = parse_heredoc_delimiter(trimmed, marker)?;
            let body = collect_heredoc_body(&command[rest..], &delimiter, strip_tabs)?;
            let cleaned = clean_text(&body);
            if cleaned.is_empty() {
                return None;
            }
            return Some(truncate_bytes(&cleaned, MAX_PROMPT_BYTES));
        }
        // Keep scanning past pure prelude lines (`unset ...`, `export ...`,
        // `set ...`, `cd ...`, `umask ...`) so a heredoc on the following
        // coding-agent line is still captured.
        let tokens = tokenize_command(trimmed);
        if executable_index(&tokens) < tokens.len() {
            return None;
        }
        offset = rest;
    }
    None
}

const MAX_PROMPT_SOURCE_BYTES: usize = 128;

/// Returns a safe, basename-only filename when `raw` names an ordinary prompt
/// file (never parent directories, `/dev/null`, flags, or shell syntax).
fn safe_prompt_source_basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "/dev/null"
        || trimmed.eq_ignore_ascii_case("nul")
        || trimmed.eq_ignore_ascii_case("null")
    {
        return None;
    }
    let base = command_basename(trimmed).trim();
    if base.is_empty()
        || base.len() > MAX_PROMPT_SOURCE_BYTES
        || base == "."
        || base == ".."
        || base.starts_with('-')
        || base.eq_ignore_ascii_case("nul")
        || base.eq_ignore_ascii_case("null")
    {
        return None;
    }
    if base.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '$' | '`' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '*' | '?' | '"' | '\''
            )
    }) {
        return None;
    }
    Some(base.to_owned())
}

fn cat_basename_from_shell_substitution(expr: &str) -> Option<String> {
    let trimmed = expr.trim();
    let inner = trimmed
        .strip_prefix("$(")
        .and_then(|rest| rest.strip_suffix(')'))
        .or_else(|| {
            trimmed
                .strip_prefix('`')
                .and_then(|rest| rest.strip_suffix('`'))
        })?;
    let tokens = tokenize_command(inner);
    let idx = executable_index(&tokens);
    if normalized_command_name(tokens.get(idx)) != "cat" {
        return None;
    }
    let mut file: Option<&str> = None;
    for token in &tokens[idx + 1..] {
        if is_command_separator(token) {
            return None;
        }
        if !token.quoted && (token.value == "--" || token.value.starts_with('-')) {
            continue;
        }
        if file.is_some() {
            return None;
        }
        file = Some(token.value.as_str());
    }
    file.and_then(safe_prompt_source_basename)
}

/// Extracts the safe basename of an input file passed to a coding agent via
/// `cat <file> | <agent>`, `<agent> < <file>`, or `<agent> "$(cat <file>)"`.
#[must_use]
pub fn extract_prompt_source_from_command(kind: CodingAgentKind, command: &str) -> Option<String> {
    let (tokens, index) = resolved_command_tokens(command);
    if index >= tokens.len() || normalized_command_name(tokens.get(index)) != kind.as_str() {
        return None;
    }
    // 1. `cat <file> | <agent>`
    let base_idx = executable_index(&tokens);
    if let Some((rhs_index, path)) = piped_cat_to_agent(&tokens, base_idx)
        && rhs_index == index
        && let Some(name) = safe_prompt_source_basename(path)
    {
        return Some(name);
    }
    let args = &tokens[index + 1..];
    // 2. `<agent> ... < <file>` or `<agent> ... 0< <file>` or `<agent> ... </path/file>`
    let mut cursor = 0;
    while cursor < args.len() {
        let token = &args[cursor];
        if is_command_separator(token) {
            break;
        }
        if !token.quoted {
            let trimmed = token.value.strip_prefix('0').unwrap_or(&token.value);
            if trimmed == "<" {
                if let Some(target) = args.get(cursor + 1)
                    && !is_command_separator(target)
                    && !is_flag_boundary(target)
                    && let Some(name) = safe_prompt_source_basename(&target.value)
                {
                    return Some(name);
                }
                cursor += 2;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('<')
                && !rest.is_empty()
                && !rest.starts_with('<')
                && !rest.starts_with('&')
                && let Some(name) = safe_prompt_source_basename(rest)
            {
                return Some(name);
            }
        }
        cursor += 1;
    }
    // 3. Positional `"$(cat <file>)"` or `` "`cat <file>`" ``
    let raw_positional = match kind {
        CodingAgentKind::Dsh => {
            scan_prompt_args(args, &DSH_PROMPT_VALUE_FLAGS, &DSH_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Pi => {
            scan_prompt_args(args, &PI_PROMPT_VALUE_FLAGS, &PI_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Claude => {
            scan_prompt_args(args, &CLAUDE_PROMPT_VALUE_FLAGS, &CLAUDE_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Codex => scan_codex_prompt(args),
        CodingAgentKind::Agy => {
            scan_prompt_args(args, &AGY_PROMPT_VALUE_FLAGS, &AGY_PROMPT_BOOL_FLAGS)
        }
        CodingAgentKind::Opencode => scan_opencode_prompt(args),
    };
    if let Some((candidate, _)) = raw_positional
        && is_unexpanded_shell_expression(&candidate)
        && let Some(name) = cat_basename_from_shell_substitution(&candidate)
    {
        return Some(name);
    }
    None
}

/// Clears a prompt that is only an unexpanded shell expression and fills
/// `prompt_source` from the command when a safe input basename is known.
///
/// The Space applies this to every stored snapshot and live turn before
/// showing or projecting it, so an older Computer's raw `$(cat ...)` value
/// never reaches a person. Returns whether the prompt was cleared.
pub fn sanitize_turn_prompt(
    kind: CodingAgentKind,
    turn: &mut CodingConversationTurn,
    command_summary: &str,
) -> bool {
    let Some(prompt) = turn.prompt.as_deref() else {
        return false;
    };
    if !prompt.trim().is_empty() && !is_unexpanded_shell_expression(prompt) {
        return false;
    }
    turn.prompt = None;
    if turn.prompt_source.is_none() {
        turn.prompt_source = extract_prompt_source_from_command(kind, command_summary);
    }
    true
}

/// Removes shell heredoc bodies so only command header lines are inspected.
fn command_without_heredoc_bodies(command: &str) -> String {
    let mut header = String::new();
    let mut skipping: Option<(String, bool)> = None;
    for raw_line in command.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some((delimiter, strip_tabs)) = skipping.as_ref() {
            let candidate = if *strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if candidate == delimiter {
                skipping = None;
            }
            continue;
        }
        header.push_str(line);
        header.push('\n');
        if let Some(marker) = find_heredoc_marker(line)
            && let Some((strip_tabs, delimiter)) = parse_heredoc_delimiter(line, marker)
        {
            skipping = Some((delimiter, strip_tabs));
        }
    }
    header
}

/// Splits one shell line into simple-command token slices without splitting
/// inside a redirection such as `2>&1` or `&>file`.
fn split_command_segments(tokens: &[CommandToken]) -> Vec<&[CommandToken]> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if !token.quoted && token.value == "&" && is_redirection_ampersand(tokens, index) {
            index += 1;
            continue;
        }
        if is_command_separator(token) {
            if start < index {
                segments.push(&tokens[start..index]);
            }
            start = index + 1;
        }
        index += 1;
    }
    if start < tokens.len() {
        segments.push(&tokens[start..]);
    }
    segments
}

fn is_redirection_ampersand(tokens: &[CommandToken], index: usize) -> bool {
    let previous_ends_redirect = index
        .checked_sub(1)
        .and_then(|previous| tokens.get(previous))
        .is_some_and(|token| !token.quoted && token.value.ends_with('>'));
    let next = tokens.get(index + 1);
    if previous_ends_redirect
        && next.is_some_and(|token| {
            !token.quoted
                && (token.value == "-"
                    || (!token.value.is_empty()
                        && token
                            .value
                            .chars()
                            .all(|character| character.is_ascii_digit())))
        })
    {
        return true;
    }
    next.is_some_and(|token| !token.quoted && token.value.starts_with('>'))
}

/// Whether one simple command redirects standard output (or both output
/// streams) to a file. Stderr-only redirection (`2>`/`2>>`) and descriptor
/// duplication (`2>&1`, `>&2`) do not count.
fn segment_redirects_stdout(tokens: &[CommandToken]) -> bool {
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.quoted {
            index += 1;
            continue;
        }
        if token.value == "&"
            && tokens
                .get(index + 1)
                .is_some_and(|next| !next.quoted && next.value.starts_with('>'))
        {
            // `&>file`, `&>>file`, `&> file`: both streams go to a file.
            return true;
        }
        if !token.value.contains('>') {
            index += 1;
            continue;
        }
        // `2>&1`, `2> &1`, `>&2`, `2>&-`: an operator token ending in `>`
        // followed by `&` and a descriptor is descriptor duplication.
        if token.value.ends_with('>')
            && tokens
                .get(index + 1)
                .is_some_and(|next| !next.quoted && next.value == "&")
            && tokens.get(index + 2).is_some_and(|target| {
                !target.quoted
                    && (target.value == "-"
                        || (!target.value.is_empty()
                            && target.value.chars().all(|ch| ch.is_ascii_digit())))
            })
        {
            index += 3;
            continue;
        }
        let Some(operator) = token.value.find('>') else {
            index += 1;
            continue;
        };
        let prefix = &token.value[..operator];
        let descriptor = if prefix.is_empty() || !prefix.chars().all(|ch| ch.is_ascii_digit()) {
            // A word immediately touching `>` (`word>file`) still redirects
            // standard output.
            "1"
        } else {
            prefix
        };
        if descriptor != "1" {
            // `2>`, `2>>`, `0>`, etc. redirect another descriptor.
            index += 1;
            continue;
        }
        let mut rest = &token.value[operator + 1..];
        if let Some(stripped) = rest.strip_prefix('>') {
            rest = stripped;
        }
        if let Some(stripped) = rest.strip_prefix('|') {
            rest = stripped;
        }
        if rest.starts_with('&') {
            index += 1;
            continue;
        }
        if !rest.is_empty() {
            return true;
        }
        if let Some(target) = tokens.get(index + 1) {
            if is_command_separator(target) {
                index += 1;
                continue;
            }
            if !target.quoted && target.value.starts_with('&') {
                index += 1;
                continue;
            }
            return true;
        }
        index += 1;
    }
    false
}

fn script_redirects_agent_output(script: &str, depth: usize) -> bool {
    if depth > MAX_SHELL_UNWRAP_DEPTH {
        return false;
    }
    let tokens = tokenize_command(script);
    for segment in split_command_segments(&tokens) {
        let index = executable_index(segment);
        if index >= segment.len() {
            continue;
        }
        let name = normalized_command_name(segment.get(index));
        if is_coding_agent_name(&name) {
            if segment_redirects_stdout(segment) {
                return true;
            }
        } else if let Some(inner) = shell_c_script(segment, index)
            && ((segment_redirects_stdout(segment) && detect_coding_agent_command(inner).is_some())
                || script_redirects_agent_output(inner, depth + 1))
        {
            return true;
        }
    }
    false
}

/// Whether a shell command's coding-agent segment sends standard output (or
/// both output streams) to a file.
///
/// Only the agent's own simple command is inspected: a redirect in a prelude
/// or trailing command does not count, stderr-only redirection (`2>err.log`,
/// `2>>err.log`) does not count, and pure descriptor duplication such as
/// `2>&1` is not a file redirection. Quoted text and heredoc bodies are never
/// mistaken for shell operators.
#[must_use]
pub fn command_redirects_output(command: &str) -> bool {
    let header = command_without_heredoc_bodies(command);
    let lines = logical_command_lines(&header);
    if lines.is_empty() {
        return false;
    }
    script_redirects_agent_output(&lines.join("; "), 0)
}

/// Whether a shell command ends by chaining another command after the coding
/// agent, hiding the agent's exit code behind the chained command's status.
///
/// `&&` is excluded because it preserves a failure status; trailing `;`,
/// `||`, `|`, and background `&` replace the status a caller would read.
#[must_use]
pub fn command_masks_exit_code(command: &str) -> bool {
    let Some(kind) = detect_coding_agent_command(command) else {
        return false;
    };
    let header = command_without_heredoc_bodies(command);
    let lines = logical_command_lines(&header);
    let joined = lines.join("; ");
    let (tokens, _) = resolved_command_tokens(&joined);
    let Some(agent_index) = tokens
        .iter()
        .position(|token| normalized_command_name(Some(token)) == kind.as_str())
    else {
        return false;
    };
    let mut index = agent_index + 1;
    while index < tokens.len() {
        let token = &tokens[index];
        // Skip descriptor duplication such as `2>&1`, whose tokenizer splits
        // `&` into its own token.
        if !token.quoted
            && token.value == "&"
            && index > 0
            && tokens[index - 1].value.ends_with('>')
            && tokens.get(index + 1).is_some_and(|target| {
                !target.quoted
                    && (target.value == "-"
                        || (!target.value.is_empty()
                            && target.value.chars().all(|ch| ch.is_ascii_digit())))
            })
        {
            index += 2;
            continue;
        }
        if is_command_separator(token) {
            if token.value == "&&" {
                index += 1;
                continue;
            }
            if token.value == "&"
                && tokens
                    .get(index + 1)
                    .is_some_and(|next| !next.quoted && next.value.starts_with('>'))
            {
                // `&>file` / `&>>file` is an output redirection, not a
                // background operator that replaces the exit status.
                index += 2;
                continue;
            }
            if token.value == "&" {
                return true;
            }
            if tokens[index + 1..]
                .iter()
                .any(|next| !is_command_separator(next))
            {
                return true;
            }
        }
        index += 1;
    }
    false
}

fn extract_prompt_details(
    kind: CodingAgentKind,
    full_command: &str,
    stdin_head: Option<&str>,
) -> Option<(String, bool)> {
    if let Some(prompt) = extract_heredoc_prompt(full_command) {
        return Some(prompt);
    }
    if let Some(prompt) = extract_positional_prompt(kind, full_command) {
        return Some(prompt);
    }
    let head = stdin_head?;
    let cleaned = clean_text(head);
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_bytes(&cleaned, MAX_PROMPT_BYTES))
}

pub(crate) fn clean_text(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut characters = raw.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
                normalized.push('\n');
            }
        } else if character == '\n' || character == '\t' {
            normalized.push(character);
        } else if character == '\0' || character.is_control() {
            // Drop everything else a reader cannot see.
        } else {
            normalized.push(character);
        }
    }
    normalized.trim().to_string()
}

pub(crate) fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

fn normalize_error(raw: &str) -> Option<String> {
    let cleaned = clean_text(raw);
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_bytes(&cleaned, MAX_ERROR_BYTES).0)
}

/// Whether a JSON field names something: a `null`, empty string, or empty
/// object/array is a field the sender filled in without a value.
fn value_present(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Null) | None => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Bool(_) | Value::Number(_)) => true,
    }
}

fn value_string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

fn first_string_at<'a>(value: &'a Value, paths: &[&[&str]]) -> Option<&'a str> {
    for path in paths {
        let mut current = value;
        let mut found = true;
        for key in *path {
            match current.get(*key) {
                Some(next) => current = next,
                None => {
                    found = false;
                    break;
                }
            }
        }
        if !found {
            continue;
        }
        if let Some(text) = current.as_str()
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    None
}

fn tool_name_from_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return (!text.trim().is_empty()).then(|| text.to_string());
    }
    first_string_at(
        value,
        &[&["name"], &["tool"], &["toolName"], &["tool_name"]],
    )
    .map(str::to_string)
}

pub(crate) fn block_text(block: &Value) -> Option<&str> {
    match block {
        Value::String(text) => Some(text.as_str()),
        Value::Object(_) => {
            let kind = block.get("type").and_then(Value::as_str);
            if kind.is_none() || kind == Some("text") {
                block.get("text").and_then(Value::as_str)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => {
            if text.trim().is_empty() {
                None
            } else {
                Some(text.clone())
            }
        }
        Value::Array(blocks) => {
            let mut parts: Vec<&str> = Vec::new();
            for block in blocks {
                if let Some(text) = block_text(block)
                    && !text.trim().is_empty()
                {
                    parts.push(text);
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n\n"))
            }
        }
        Value::Object(_) => block_text(content)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string),
        _ => None,
    }
}

fn record_session_id(slot: &mut Option<String>, candidate: Option<&str>) {
    if slot.is_some() {
        return;
    }
    let Some(candidate) = candidate else {
        return;
    };
    if is_safe_session_id(candidate) {
        *slot = Some(candidate.to_string());
    }
}

fn consider_prompt(outcome: &mut ProtocolOutcome, raw: &str) {
    if outcome.prompt.is_some() {
        return;
    }
    let cleaned = clean_text(raw);
    if cleaned.is_empty() {
        return;
    }
    let (text, cut) = truncate_bytes(&cleaned, MAX_PROMPT_BYTES);
    if cut {
        outcome.truncated = true;
    }
    outcome.prompt = Some(text);
}

fn record_protocol_error(outcome: &mut ProtocolOutcome, message: &str) {
    if outcome.protocol_error.is_some() || message.trim().is_empty() {
        return;
    }
    outcome.protocol_error = Some(message.to_string());
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

pub(crate) fn classify_tool(name: &str) -> CodingLiveStatus {
    let lower = name.to_ascii_lowercase();
    if contains_any(
        &lower,
        &["bash", "shell", "command", "exec", "terminal", "powershell"],
    ) {
        CodingLiveStatus::RunningCommand
    } else if contains_any(
        &lower,
        &[
            "read",
            "view",
            "cat",
            "list",
            "open",
            "file_read",
            "get_file",
        ],
    ) {
        CodingLiveStatus::Reading
    } else if contains_any(
        &lower,
        &["edit", "write", "patch", "apply", "create", "replace"],
    ) {
        CodingLiveStatus::Editing
    } else if contains_any(&lower, &["search", "grep", "glob", "find", "web", "fetch"]) {
        CodingLiveStatus::Searching
    } else {
        CodingLiveStatus::Working
    }
}

fn is_benign_finish_reason(reason: &str) -> bool {
    matches!(
        reason.to_ascii_lowercase().as_str(),
        "completed"
            | "complete"
            | "success"
            | "succeeded"
            | "done"
            | "stop"
            | "stopped"
            | "end_turn"
            | "endturn"
            | "finished"
            | "normal"
            | "ok"
            | "none"
            | "natural"
            | "stop_sequence"
            | "model_stop"
    )
}

fn fatal_finished_reason(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(false) => None,
        Value::Bool(true) => Some("true".to_string()),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || is_benign_finish_reason(trimmed) {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Object(map) => {
            if let Some(fatal) = map.get("fatal").and_then(Value::as_bool) {
                if !fatal {
                    return None;
                }
                let detail = first_string_at(
                    value,
                    &[
                        &["message"],
                        &["reason"],
                        &["kind"],
                        &["type"],
                        &["name"],
                        &["code"],
                    ],
                );
                return Some(detail.unwrap_or("fatal").to_string());
            }
            for key in [
                "message", "reason", "kind", "type", "name", "code", "status",
            ] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if is_benign_finish_reason(trimmed) {
                        return None;
                    }
                    return Some(trimmed.to_string());
                }
            }
            if map.is_empty() {
                None
            } else {
                Some(value.to_string())
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                None
            } else {
                Some(value.to_string())
            }
        }
        other => Some(other.to_string()),
    }
}

fn denied_actions_summary(value: Option<&Value>) -> Option<String> {
    let actions = value?.as_array()?;
    if actions.is_empty() {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    for action in actions {
        let name = match action {
            Value::String(text) => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Value::Object(_) => first_string_at(
                action,
                &[
                    &["action"],
                    &["tool"],
                    &["name"],
                    &["tool_name"],
                    &["description"],
                    &["title"],
                    &["tool", "name"],
                ],
            )
            .map(str::to_string),
            _ => None,
        };
        if let Some(name) = name
            && !names.iter().any(|existing| existing == &name)
        {
            names.push(name);
        }
        if names.len() >= 3 {
            break;
        }
    }
    if names.is_empty() {
        Some("The agent was denied permission for an action".to_string())
    } else {
        Some(format!(
            "The agent was denied permission for: {}",
            names.join(", ")
        ))
    }
}

fn is_crash_signal(signal: i32) -> bool {
    // SIGILL, SIGABRT, SIGBUS, SIGSEGV: a crash, not a stop.
    matches!(signal, 4 | 6 | 7 | 11)
}

fn signal_name(signal: i32) -> String {
    match signal {
        1 => "SIGHUP".to_string(),
        2 => "SIGINT".to_string(),
        3 => "SIGQUIT".to_string(),
        4 => "SIGILL".to_string(),
        6 => "SIGABRT".to_string(),
        7 => "SIGBUS".to_string(),
        8 => "SIGFPE".to_string(),
        9 => "SIGKILL".to_string(),
        11 => "SIGSEGV".to_string(),
        13 => "SIGPIPE".to_string(),
        14 => "SIGALRM".to_string(),
        15 => "SIGTERM".to_string(),
        other => format!("signal {other}"),
    }
}

#[derive(Default)]
struct ActiveTools {
    entries: Vec<(Option<String>, CodingLiveStatus)>,
}

impl ActiveTools {
    fn set(&mut self, key: Option<String>, category: CodingLiveStatus) {
        if let Some(position) = self
            .entries
            .iter()
            .position(|(existing, _)| *existing == key)
        {
            self.entries.remove(position);
        }
        self.entries.push((key, category));
    }

    fn clear(&mut self, key: Option<String>) {
        match key {
            Some(key) => self
                .entries
                .retain(|(existing, _)| existing.as_deref() != Some(key.as_str())),
            None => self.entries.clear(),
        }
    }

    fn current(&self) -> Option<CodingLiveStatus> {
        self.entries.last().map(|(_, category)| *category)
    }
}

#[derive(Default)]
struct ReplySegment {
    text: String,
    key: Option<String>,
}

#[derive(Default)]
pub(crate) struct ReplyBuilder {
    segments: Vec<ReplySegment>,
    streaming: bool,
}

impl ReplyBuilder {
    pub(crate) fn append_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if !self.streaming {
            self.segments.push(ReplySegment {
                text: String::new(),
                key: None,
            });
            self.streaming = true;
        }
        if let Some(last) = self.segments.last_mut() {
            last.text.push_str(delta);
        }
    }

    pub(crate) fn begin_message(&mut self) {
        self.streaming = false;
    }

    pub(crate) fn finish_stream(&mut self, final_text: Option<&str>) {
        if let Some(text) = final_text.filter(|text| !text.is_empty()) {
            if self.streaming {
                if let Some(last) = self.segments.last_mut() {
                    last.text = text.to_string();
                }
            } else {
                self.segments.push(ReplySegment {
                    text: text.to_string(),
                    key: None,
                });
            }
        }
        self.streaming = false;
    }

    pub(crate) fn push_complete(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.streaming = false;
        self.segments.push(ReplySegment {
            text: text.to_string(),
            key: None,
        });
    }

    pub(crate) fn replace_keyed(&mut self, key: &str, text: &str) {
        self.streaming = false;
        if let Some(segment) = self
            .segments
            .iter_mut()
            .find(|segment| segment.key.as_deref() == Some(key))
        {
            segment.text = text.to_string();
            return;
        }
        self.segments.push(ReplySegment {
            text: text.to_string(),
            key: Some(key.to_string()),
        });
    }

    pub(crate) fn last_cleaned(&self) -> Option<String> {
        self.segments
            .iter()
            .rev()
            .map(|segment| clean_text(&segment.text))
            .find(|text| !text.is_empty())
    }

    pub(crate) fn push_fallback_exact(&mut self, text: &str) {
        let candidate = clean_text(text);
        if candidate.is_empty() {
            return;
        }
        self.streaming = false;
        if self.last_cleaned().as_deref() == Some(candidate.as_str()) {
            return;
        }
        self.segments.push(ReplySegment {
            text: candidate,
            key: None,
        });
    }

    pub(crate) fn push_fallback_prefix(&mut self, text: &str) {
        let candidate = clean_text(text);
        if candidate.is_empty() {
            return;
        }
        self.streaming = false;
        if let Some(last) = self.last_cleaned()
            && (last == candidate || last.starts_with(&candidate) || candidate.starts_with(&last))
        {
            return;
        }
        self.segments.push(ReplySegment {
            text: candidate,
            key: None,
        });
    }
}

pub(crate) fn collect_replies(builder: ReplyBuilder, truncated: &mut bool) -> Vec<String> {
    let cleaned: Vec<String> = builder
        .segments
        .into_iter()
        .map(|segment| clean_text(&segment.text))
        .filter(|text| !text.is_empty())
        .collect();
    let mut replies: Vec<String> = Vec::new();
    for text in cleaned {
        if replies.last().map(String::as_str) != Some(text.as_str()) {
            replies.push(text);
        }
    }
    let mut total: usize = replies.iter().map(String::len).sum();
    while total > MAX_REPLIES_BYTES && replies.len() > 1 {
        let removed = replies.remove(0);
        total -= removed.len();
        *truncated = true;
    }
    if replies.len() == 1
        && total > MAX_REPLIES_BYTES
        && let Some(last) = replies.pop()
    {
        let (cut, _) = truncate_bytes(&last, MAX_REPLIES_BYTES);
        replies.push(cut);
        *truncated = true;
    }
    replies
}

#[derive(Default)]
struct ProtocolOutcome {
    session_id: Option<String>,
    prompt: Option<String>,
    truncated: bool,
    replies: ReplyBuilder,
    active_tools: ActiveTools,
    saw_activity: bool,
    activity_count: u32,
    protocol_error: Option<String>,
    denied_error: Option<String>,
    success: bool,
}

fn parse_json_lines(text: &str, skip_first: bool) -> Vec<Value> {
    let mut events = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index == 0 && skip_first {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if value.is_object() {
            events.push(value);
        }
    }
    events
}

fn parse_dsh(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    let mut saw_text = false;
    for event in events {
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "session" => {
                let session_id =
                    first_string_at(event, &[&["sessionId"], &["session", "sessionId"]]);
                record_session_id(&mut outcome.session_id, session_id);
            }
            "status" => {
                outcome.saw_activity = true;
                if value_string(event, "phase") == Some("turn_end") {
                    outcome.active_tools.clear(None);
                }
            }
            "thinking" => {
                outcome.saw_activity = true;
            }
            "text" => {
                outcome.saw_activity = true;
                if let Some(text) = event.get("text").and_then(Value::as_str)
                    && !clean_text(text).is_empty()
                {
                    saw_text = true;
                    outcome.replies.push_complete(text);
                }
                outcome.active_tools.clear(None);
            }
            "tool_call" => {
                outcome.saw_activity = true;
                outcome.activity_count = outcome.activity_count.saturating_add(1);
                let tool = tool_name_from_value(event.get("tool"));
                let call_id = first_string_at(event, &[&["callId"], &["call_id"], &["id"]])
                    .map(str::to_string);
                outcome
                    .active_tools
                    .set(call_id, classify_tool(tool.as_deref().unwrap_or("")));
            }
            "tool_result" => {
                outcome.saw_activity = true;
                let call_id = first_string_at(event, &[&["callId"], &["call_id"], &["id"]])
                    .map(str::to_string);
                outcome.active_tools.clear(call_id);
            }
            "user" => {
                if let Some(text) = event.get("text").and_then(Value::as_str) {
                    consider_prompt(&mut outcome, text);
                } else if let Some(content) = event
                    .get("message")
                    .and_then(|message| message.get("content"))
                    && let Some(text) = content_text(content)
                {
                    consider_prompt(&mut outcome, &text);
                }
            }
            "final" => {
                let session_id =
                    first_string_at(event, &[&["sessionId"], &["session", "sessionId"]]);
                record_session_id(&mut outcome.session_id, session_id);
                let reason = event.get("reason");
                let kind = reason
                    .and_then(|reason| value_string(reason, "kind"))
                    .or_else(|| value_string(event, "reason"));
                if kind == Some("completed") {
                    outcome.success = true;
                } else {
                    let error = first_string_at(
                        event,
                        &[
                            &["reason", "message"],
                            &["message"],
                            &["error"],
                            &["error", "message"],
                        ],
                    );
                    let message = error.map(str::to_string).unwrap_or_else(|| match kind {
                        Some(kind) => format!("The run ended with reason \"{kind}\""),
                        None => "The run ended without a reason".to_string(),
                    });
                    record_protocol_error(&mut outcome, &message);
                }
                if !saw_text && let Some(text) = event.get("text").and_then(Value::as_str) {
                    outcome.replies.push_fallback_prefix(text);
                }
                outcome.active_tools.clear(None);
            }
            "error" => {
                let error = first_string_at(
                    event,
                    &[
                        &["message"],
                        &["error"],
                        &["reason", "message"],
                        &["error", "message"],
                    ],
                );
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The run reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
                outcome.active_tools.clear(None);
            }
            _ => {}
        }
    }
    outcome
}

fn pi_text_delta(event: &Value) -> Option<&str> {
    let candidates = [event.get("assistantMessageEvent"), Some(event)];
    for candidate in candidates.into_iter().flatten() {
        if candidate.get("type").and_then(Value::as_str) == Some("text_delta") {
            for key in ["delta", "text", "textDelta"] {
                if let Some(text) = candidate.get(key).and_then(Value::as_str)
                    && !text.is_empty()
                {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn parse_pi(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    let mut saw_settled = false;
    let mut last_stop_reason: Option<String> = None;
    let mut last_stop_error: Option<String> = None;
    for event in events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "session" => {
                record_session_id(&mut outcome.session_id, value_string(event, "id"));
            }
            "message_start" => {
                let message = event.get("message");
                let role = message
                    .and_then(|message| value_string(message, "role"))
                    .or_else(|| value_string(event, "role"));
                match role {
                    Some("assistant") => {
                        outcome.saw_activity = true;
                        outcome.replies.begin_message();
                    }
                    Some("user") => {
                        if let Some(content) = message.and_then(|message| message.get("content"))
                            && let Some(text) = content_text(content)
                        {
                            consider_prompt(&mut outcome, &text);
                        }
                    }
                    _ => {}
                }
            }
            "message_update" | "text_delta" => {
                outcome.saw_activity = true;
                if let Some(delta) = pi_text_delta(event) {
                    outcome.replies.append_delta(delta);
                }
            }
            "message_end" => {
                let message = event.get("message");
                let role = message
                    .and_then(|message| value_string(message, "role"))
                    .or_else(|| value_string(event, "role"));
                match role {
                    Some("assistant") => {
                        let text = message
                            .and_then(|message| message.get("content"))
                            .and_then(content_text);
                        outcome.replies.finish_stream(text.as_deref());
                        let stop_reason =
                            first_string_at(event, &[&["message", "stopReason"], &["stopReason"]]);
                        if let Some(stop_reason) = stop_reason {
                            last_stop_reason = Some(stop_reason.to_string());
                            last_stop_error = first_string_at(
                                event,
                                &[
                                    &["message", "errorMessage"],
                                    &["errorMessage"],
                                    &["message", "error"],
                                    &["message", "error", "message"],
                                    &["error"],
                                    &["error", "message"],
                                ],
                            )
                            .map(str::to_string);
                        }
                    }
                    Some("user") => {
                        if let Some(content) = message.and_then(|message| message.get("content"))
                            && let Some(text) = content_text(content)
                        {
                            consider_prompt(&mut outcome, &text);
                        }
                    }
                    _ => {}
                }
            }
            "tool_execution_start" => {
                outcome.saw_activity = true;
                outcome.activity_count = outcome.activity_count.saturating_add(1);
                outcome.replies.begin_message();
                let tool = value_string(event, "toolName")
                    .map(str::to_string)
                    .or_else(|| value_string(event, "name").map(str::to_string))
                    .or_else(|| tool_name_from_value(event.get("tool")));
                let call_id = first_string_at(
                    event,
                    &[&["toolCallId"], &["callId"], &["call_id"], &["id"]],
                )
                .map(str::to_string);
                outcome
                    .active_tools
                    .set(call_id, classify_tool(tool.as_deref().unwrap_or("")));
            }
            "tool_execution_end" => {
                outcome.saw_activity = true;
                let call_id = first_string_at(
                    event,
                    &[&["toolCallId"], &["callId"], &["call_id"], &["id"]],
                )
                .map(str::to_string);
                outcome.active_tools.clear(call_id);
            }
            "agent_settled" => {
                saw_settled = true;
            }
            // `pi` reports a provider or tool failure as its own event when it
            // never reaches a message end, so the turn still says why.
            "error" => {
                outcome.active_tools.clear(None);
                let error = first_string_at(
                    event,
                    &[
                        &["message"],
                        &["error"],
                        &["error", "message"],
                        &["errorMessage"],
                    ],
                );
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
            }
            _ => {}
        }
    }
    if let Some(reason) = &last_stop_reason {
        let normalized = reason.to_ascii_lowercase();
        if matches!(normalized.as_str(), "error" | "aborted" | "length") {
            let message = last_stop_error
                .clone()
                .unwrap_or_else(|| format!("The agent stopped with reason \"{reason}\""));
            record_protocol_error(&mut outcome, &message);
        }
    }
    outcome.success = saw_settled;
    outcome
}

const CODEX_TOOL_ITEM_TYPES: [&str; 4] = [
    "command_execution",
    "file_change",
    "web_search",
    "mcp_tool_call",
];

fn codex_item_category(item: &Value, item_type: &str) -> CodingLiveStatus {
    match item_type {
        "file_change" => CodingLiveStatus::Editing,
        "mcp_tool_call" => {
            let name = value_string(item, "name")
                .or_else(|| value_string(item, "tool"))
                .or_else(|| value_string(item, "tool_name"))
                .unwrap_or("mcp_tool_call");
            classify_tool(name)
        }
        other => classify_tool(other),
    }
}

fn parse_codex(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    let mut saw_turn_completed = false;
    for event in events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "thread.started" => {
                record_session_id(&mut outcome.session_id, value_string(event, "thread_id"));
            }
            "item.started" | "item.updated" | "item.completed" => {
                let Some(item) = event.get("item") else {
                    continue;
                };
                let item_type = value_string(item, "type").unwrap_or("");
                let item_key = value_string(item, "id")
                    .map(str::to_string)
                    .unwrap_or_else(|| item_type.to_string());
                match item_type {
                    "agent_message" => {
                        outcome.saw_activity = true;
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            outcome.replies.replace_keyed(&item_key, text);
                        }
                    }
                    "reasoning" => {
                        outcome.saw_activity = true;
                    }
                    "user_message" => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            consider_prompt(&mut outcome, text);
                        }
                    }
                    other if CODEX_TOOL_ITEM_TYPES.contains(&other) => {
                        outcome.saw_activity = true;
                        if event_type == "item.started" {
                            outcome.activity_count = outcome.activity_count.saturating_add(1);
                        }
                        if event_type == "item.completed" {
                            outcome.active_tools.clear(Some(item_key));
                        } else {
                            let category = codex_item_category(item, other);
                            outcome.active_tools.set(Some(item_key), category);
                        }
                    }
                    _ => {}
                }
            }
            "turn.completed" => {
                saw_turn_completed = true;
                outcome.active_tools.clear(None);
            }
            "turn.failed" => {
                let error =
                    first_string_at(event, &[&["error", "message"], &["error"], &["message"]]);
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
                outcome.active_tools.clear(None);
            }
            "error" => {
                let error =
                    first_string_at(event, &[&["message"], &["error", "message"], &["error"]]);
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
                outcome.active_tools.clear(None);
            }
            _ => {}
        }
    }
    outcome.success = saw_turn_completed;
    outcome
}

fn parse_agy(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    for event in events {
        let event_key = event.get("event").and_then(Value::as_str).unwrap_or("");
        let session_id = event
            .get("conversation_id")
            .and_then(Value::as_str)
            .or_else(|| {
                event
                    .get("result")
                    .and_then(|result| result.get("conversation_id"))
                    .and_then(Value::as_str)
            });
        record_session_id(&mut outcome.session_id, session_id);
        match event_key {
            "step_update" => {
                let step = event.get("step_update");
                let tool_name = step
                    .and_then(|step| value_string(step, "tool_name"))
                    .map(str::to_string)
                    .or_else(|| value_string(event, "tool_name").map(str::to_string))
                    .or_else(|| step.and_then(|step| tool_name_from_value(step.get("tool_info"))))
                    .or_else(|| tool_name_from_value(event.get("tool_info")));
                // A field that is present but `null` names no tool: `agy`
                // sends `"tool_name": null` on every plain text step, so
                // `is_some()` alone would start a paragraph and report a tool
                // on each delta.
                let tool_present = tool_name.is_some()
                    || step.is_some_and(|step| {
                        value_present(step.get("tool_name")) || value_present(step.get("tool_info"))
                    })
                    || value_present(event.get("tool_name"))
                    || value_present(event.get("tool_info"));
                outcome.saw_activity = true;
                if tool_present {
                    outcome.activity_count = outcome.activity_count.saturating_add(1);
                    // A tool step ends the reply paragraph before it.
                    outcome.replies.begin_message();
                    outcome
                        .active_tools
                        .set(None, classify_tool(tool_name.as_deref().unwrap_or("")));
                } else {
                    outcome.active_tools.clear(None);
                }
                if let Some(delta) = step
                    .and_then(|step| step.get("text_delta"))
                    .and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    outcome.replies.append_delta(delta);
                }
            }
            "result" => {
                outcome.active_tools.clear(None);
                let result = event.get("result").unwrap_or(event);
                let status =
                    value_string(result, "status").or_else(|| value_string(event, "status"));
                let finished_reason = result
                    .get("finished_reason")
                    .or_else(|| event.get("finished_reason"));
                let fatal_reason = finished_reason.and_then(fatal_finished_reason);
                if status == Some("SUCCESS") && fatal_reason.is_none() {
                    outcome.success = true;
                } else {
                    let fallback = if let Some(reason) = &fatal_reason {
                        format!("The agent stopped: {reason}")
                    } else if let Some(status) = status {
                        format!("The agent ended with status \"{status}\"")
                    } else {
                        "The agent did not report a successful status".to_string()
                    };
                    let error = first_string_at(
                        event,
                        &[
                            &["result", "error"],
                            &["result", "error", "message"],
                            &["result", "message"],
                            &["error"],
                            &["error", "message"],
                            &["message"],
                        ],
                    );
                    let message = error.map(str::to_string).unwrap_or(fallback);
                    record_protocol_error(&mut outcome, &message);
                }
                let denied_actions = result
                    .get("denied_actions")
                    .or_else(|| event.get("denied_actions"));
                if let Some(summary) = denied_actions_summary(denied_actions) {
                    outcome.denied_error = Some(summary);
                }
                let response = result
                    .get("response")
                    .and_then(Value::as_str)
                    .or_else(|| event.get("response").and_then(Value::as_str));
                if let Some(response) = response {
                    outcome.replies.push_fallback_exact(response);
                }
            }
            "error" => {
                outcome.active_tools.clear(None);
                let error = first_string_at(
                    event,
                    &[
                        &["message"],
                        &["error"],
                        &["error", "message"],
                        &["result", "message"],
                        &["result", "error", "message"],
                    ],
                );
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
            }
            _ => {}
        }
    }
    outcome
}

fn parse_opencode(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    let mut saw_step_finish = false;
    for event in events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        let session_id = event
            .get("sessionID")
            .and_then(Value::as_str)
            .or_else(|| event.get("sessionId").and_then(Value::as_str));
        record_session_id(&mut outcome.session_id, session_id);
        let part = event.get("part");
        match event_type {
            "text" => {
                outcome.saw_activity = true;
                let text = part
                    .and_then(|part| part.get("text"))
                    .and_then(Value::as_str)
                    .or_else(|| event.get("text").and_then(Value::as_str));
                if let Some(text) = text
                    && !text.is_empty()
                {
                    outcome.replies.push_complete(text);
                }
            }
            "tool_use" => {
                outcome.saw_activity = true;
                let state_status = part
                    .and_then(|part| part.get("state"))
                    .and_then(|state| value_string(state, "status"));
                if state_status == Some("running") {
                    outcome.activity_count = outcome.activity_count.saturating_add(1);
                    let tool = part.and_then(|part| tool_name_from_value(part.get("tool")));
                    outcome
                        .active_tools
                        .set(None, classify_tool(tool.as_deref().unwrap_or("")));
                } else {
                    if outcome.active_tools.current().is_none() {
                        outcome.activity_count = outcome.activity_count.saturating_add(1);
                    }
                    outcome.active_tools.clear(None);
                }
            }
            "step_start" | "reasoning" => {
                outcome.saw_activity = true;
            }
            "step_finish" => {
                outcome.saw_activity = true;
                saw_step_finish = true;
                outcome.active_tools.clear(None);
            }
            "error" => {
                let error = first_string_at(
                    event,
                    &[
                        &["error", "message"],
                        &["error"],
                        &["message"],
                        &["part", "text"],
                        &["part", "message"],
                    ],
                );
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
                outcome.active_tools.clear(None);
            }
            _ => {}
        }
    }
    outcome.success = saw_step_finish;
    outcome
}

fn parse_claude(events: &[Value]) -> ProtocolOutcome {
    let mut outcome = ProtocolOutcome::default();
    let mut saw_success = false;
    let mut saw_stream_tool_start = false;
    for event in events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        record_session_id(
            &mut outcome.session_id,
            event.get("session_id").and_then(Value::as_str),
        );
        match event_type {
            "assistant" => {
                outcome.saw_activity = true;
                let content = event
                    .get("message")
                    .and_then(|message| message.get("content"));
                let mut last_tool: Option<String> = None;
                let mut tool_count: u32 = 0;
                if let Some(blocks) = content.and_then(Value::as_array) {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                            tool_count = tool_count.saturating_add(1);
                            if let Some(name) = value_string(block, "name") {
                                last_tool = Some(name.to_string());
                            }
                        }
                    }
                }
                if !saw_stream_tool_start {
                    outcome.activity_count = outcome.activity_count.saturating_add(tool_count);
                }
                saw_stream_tool_start = false;
                outcome.active_tools.clear(None);
                if let Some(name) = last_tool {
                    outcome.active_tools.set(None, classify_tool(&name));
                }
                match content.and_then(content_text) {
                    Some(text) => outcome.replies.finish_stream(Some(&text)),
                    None => outcome.replies.finish_stream(None),
                }
            }
            "stream_event" => {
                outcome.saw_activity = true;
                let stream_event = event.get("event");
                match stream_event
                    .and_then(|stream_event| stream_event.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                {
                    "content_block_delta" => {
                        if let Some(delta) =
                            stream_event.and_then(|stream_event| stream_event.get("delta"))
                            && delta.get("type").and_then(Value::as_str) == Some("text_delta")
                            && let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            outcome.replies.append_delta(text);
                        }
                    }
                    "content_block_start" => {
                        if let Some(block) =
                            stream_event.and_then(|stream_event| stream_event.get("content_block"))
                            && block.get("type").and_then(Value::as_str) == Some("tool_use")
                        {
                            saw_stream_tool_start = true;
                            outcome.activity_count = outcome.activity_count.saturating_add(1);
                            outcome.replies.begin_message();
                            if let Some(name) = value_string(block, "name") {
                                outcome.active_tools.clear(None);
                                outcome.active_tools.set(None, classify_tool(name));
                            }
                        }
                    }
                    _ => {}
                }
            }
            "user" => {
                outcome.active_tools.clear(None);
                outcome.replies.begin_message();
                let content = event
                    .get("message")
                    .and_then(|message| message.get("content"));
                if let Some(text) = content.and_then(content_text) {
                    consider_prompt(&mut outcome, &text);
                }
            }
            "result" => {
                outcome.active_tools.clear(None);
                let subtype = event.get("subtype").and_then(Value::as_str);
                let is_error = event
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if subtype == Some("success") && !is_error {
                    saw_success = true;
                    if let Some(text) = event.get("result").and_then(Value::as_str) {
                        outcome.replies.push_fallback_prefix(text);
                    }
                } else {
                    let error = first_string_at(
                        event,
                        &[&["result"], &["error"], &["error", "message"], &["message"]],
                    );
                    let message = error
                        .map(str::to_string)
                        .unwrap_or_else(|| "The agent reported an error".to_string());
                    record_protocol_error(&mut outcome, &message);
                }
            }
            "error" => {
                let error = first_string_at(
                    event,
                    &[&["message"], &["error"], &["error", "message"], &["result"]],
                );
                let message = error
                    .map(str::to_string)
                    .unwrap_or_else(|| "The agent reported an error".to_string());
                record_protocol_error(&mut outcome, &message);
            }
            _ => {}
        }
    }
    outcome.success = saw_success;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_turn(
        kind: CodingAgentKind,
        stdout: &str,
        exit_code: Option<i32>,
        running: bool,
    ) -> CodingConversationTurn {
        parse_turn_cmd(kind, stdout, "", "", exit_code, running)
    }

    fn parse_turn_cmd(
        kind: CodingAgentKind,
        stdout: &str,
        command: &str,
        stdin_head: &str,
        exit_code: Option<i32>,
        running: bool,
    ) -> CodingConversationTurn {
        let input = CodingConversationInput {
            command,
            stdin_head,
            stdout: stdout.as_bytes(),
            stderr: b"",
            exit_code,
            signal: None,
            running,
            lost_bytes: 0,
            last_activity_at: None,
        };
        parse_coding_conversation_turn(kind, &input)
    }

    // The fixture helper names every input field on purpose: a test that reads
    // one parse call should see the whole stream shape, not a builder.
    #[allow(clippy::too_many_arguments)]
    fn parse_full(
        kind: CodingAgentKind,
        stdout: &[u8],
        stderr: &[u8],
        command: &str,
        stdin_head: &str,
        exit_code: Option<i32>,
        signal: Option<i32>,
        running: bool,
        lost_bytes: u64,
    ) -> CodingConversationTurn {
        let input = CodingConversationInput {
            command,
            stdin_head,
            stdout,
            stderr,
            exit_code,
            signal,
            running,
            lost_bytes,
            last_activity_at: None,
        };
        parse_coding_conversation_turn(kind, &input)
    }

    fn completed_dsh_events() -> &'static str {
        concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-1\"}\n",
            "{\"type\":\"text\",\"text\":\"I'll inspect the config.\"}\n",
            "{\"type\":\"tool_call\",\"tool\":\"read_file\"}\n",
            "{\"type\":\"tool_result\",\"tool\":\"read_file\",\"output\":\"...\"}\n",
            "{\"type\":\"text\",\"text\":\"Root cause fixed.\"}\n",
            "{\"type\":\"final\",\"sessionId\":\"session-1\",\"reason\":{\"kind\":\"completed\"}}",
        )
    }

    #[test]
    fn dsh_stream_reduces_to_prompt_replies_and_completion() {
        let turn = parse_turn_cmd(
            CodingAgentKind::Dsh,
            completed_dsh_events(),
            "dsh --profile headless --session-id session-1 --json \"fix it\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-1"));
        assert_eq!(turn.prompt.as_deref(), Some("fix it"));
        assert_eq!(
            turn.replies,
            vec!["I'll inspect the config.", "Root cause fixed."]
        );
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);
        assert_eq!(turn.error, None);
        assert!(!turn.truncated);
    }

    #[test]
    fn dsh_final_text_is_only_a_fallback_and_never_duplicates_text() {
        let fallback = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-2\"}\n",
            "{\"type\":\"final\",\"sessionId\":\"session-2\",\"text\":\"Only final text.\",",
            "\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, fallback, Some(0), false);
        assert_eq!(turn.replies, vec!["Only final text."]);

        let with_text = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-2\"}\n",
            "{\"type\":\"text\",\"text\":\"Only final text.\"}\n",
            "{\"type\":\"final\",\"sessionId\":\"session-2\",\"text\":\"Only final text.\",",
            "\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, with_text, Some(0), false);
        assert_eq!(turn.replies, vec!["Only final text."]);
    }

    #[test]
    fn dsh_reads_a_streamed_user_prompt_and_the_nested_session_shape() {
        let stream = concat!(
            "{\"type\":\"session\",\"session\":{\"sessionId\":\"session-nested\"}}\n",
            "{\"type\":\"user\",\"text\":\"  streamed instruction \\n\"}\n",
            "{\"type\":\"text\",\"text\":\"Done.\"}\n",
            "{\"type\":\"final\",\"session\":{\"sessionId\":\"session-nested\"},",
            "\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Dsh,
            stream,
            "dsh --json \"command prompt\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-nested"));
        assert_eq!(turn.prompt.as_deref(), Some("streamed instruction"));
        assert_eq!(turn.replies, vec!["Done."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
    }

    #[test]
    fn dsh_running_turn_has_a_transient_live_status() {
        let waiting = parse_turn(
            CodingAgentKind::Dsh,
            "{\"type\":\"session\",\"sessionId\":\"session-run\"}",
            None,
            true,
        );
        assert_eq!(waiting.status, CodingTurnStatus::Running);
        assert_eq!(waiting.live_status, Some(CodingLiveStatus::Waiting));

        let working = parse_turn(
            CodingAgentKind::Dsh,
            "{\"type\":\"session\",\"sessionId\":\"session-run\"}\n{\"type\":\"text\",\"text\":\"Hi\"}",
            None,
            true,
        );
        assert_eq!(working.live_status, Some(CodingLiveStatus::Working));

        let reading = parse_turn(
            CodingAgentKind::Dsh,
            "{\"type\":\"session\",\"sessionId\":\"session-run\"}\n{\"type\":\"tool_call\",\"tool\":\"read_file\"}",
            None,
            true,
        );
        assert_eq!(reading.live_status, Some(CodingLiveStatus::Reading));
        assert_eq!(reading.status, CodingTurnStatus::Running);
        assert_eq!(reading.error, None);

        let done = parse_turn(CodingAgentKind::Dsh, completed_dsh_events(), Some(0), false);
        assert_eq!(done.live_status, None);
        assert_eq!(done.status, CodingTurnStatus::Completed);
    }

    #[test]
    fn dsh_failure_boundaries_are_not_taken_from_exit_code_alone() {
        let cancelled = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-f\"}\n",
            "{\"type\":\"text\",\"text\":\"partial\"}\n",
            "{\"type\":\"final\",\"reason\":{\"kind\":\"cancelled\",\"message\":\"cancelled by user\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, cancelled, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("cancelled by user"));

        let no_final = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-f\"}\n",
            "{\"type\":\"text\",\"text\":\"partial\"}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, no_final, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(
            turn.error.as_deref(),
            Some("The run ended without a completion event")
        );

        let errored = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-f\"}\n",
            "{\"type\":\"error\",\"message\":\"provider refused\"}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, errored, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("provider refused"));
    }

    #[test]
    fn pi_stream_merges_deltas_and_checks_the_last_stop_reason() {
        let stream = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-1\"}\n",
            "{\"type\":\"message_start\",\"message\":{\"role\":\"user\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"do the thing\"}]}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"user\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"do the thing\"}]}}\n",
            "{\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":",
            "{\"type\":\"text_delta\",\"delta\":\"Checking \"}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":",
            "{\"type\":\"text_delta\",\"delta\":\"files.\"}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"Checking files.\"}],",
            "\"stopReason\":\"toolUse\"}}\n",
            "{\"type\":\"tool_execution_start\",\"toolName\":\"bash\"}\n",
            "{\"type\":\"tool_execution_end\",\"toolName\":\"bash\"}\n",
            "{\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":",
            "{\"type\":\"text_delta\",\"delta\":\"Fixed.\"}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"Fixed.\"}],",
            "\"stopReason\":\"stop\"}}\n",
            "{\"type\":\"agent_settled\"}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Pi,
            stream,
            "pi --session-id pi-session-1 -p --mode json \"command prompt\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("pi-session-1"));
        assert_eq!(turn.prompt.as_deref(), Some("do the thing"));
        assert_eq!(turn.replies, vec!["Checking files.", "Fixed."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);
        assert_eq!(turn.error, None);

        let live = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-2\"}\n",
            "{\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":",
            "{\"type\":\"text_delta\",\"delta\":\"Working\"}}\n",
            "{\"type\":\"tool_execution_start\",\"toolName\":\"read_file\"}",
        );
        let turn = parse_turn(CodingAgentKind::Pi, live, None, true);
        assert_eq!(turn.status, CodingTurnStatus::Running);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Reading));

        let failed = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-3\"}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"Oops.\"}],",
            "\"stopReason\":\"error\",\"errorMessage\":\"provider failed\"}}\n",
            "{\"type\":\"agent_settled\"}",
        );
        let turn = parse_turn(CodingAgentKind::Pi, failed, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("provider failed"));
        assert_eq!(turn.replies, vec!["Oops."]);

        let aborted = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-4\"}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",",
            "\"content\":[{\"type\":\"text\",\"text\":\"Half.\"}],",
            "\"stopReason\":\"aborted\"}}\n",
            "{\"type\":\"agent_settled\"}",
        );
        let turn = parse_turn(CodingAgentKind::Pi, aborted, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert!(
            turn.error
                .as_deref()
                .is_some_and(|error| error.contains("aborted"))
        );

        // A failure that never reaches a message end still names its reason.
        let errored = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-5\"}\n",
            "{\"type\":\"error\",\"message\":\"provider disconnected\"}",
        );
        let turn = parse_turn(CodingAgentKind::Pi, errored, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("provider disconnected"));
        assert_eq!(turn.agent_session_id.as_deref(), Some("pi-session-5"));

        let bare = concat!(
            "{\"type\":\"session\",\"id\":\"pi-session-6\"}\n",
            "{\"type\":\"error\"}",
        );
        let turn = parse_turn(CodingAgentKind::Pi, bare, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("The agent reported an error"));
    }

    #[test]
    fn agy_ignores_null_tool_fields_on_a_plain_text_step() {
        // `agy` fills every step with the tool keys and sends `null` when no
        // tool ran: a present-but-null field must not start a paragraph or
        // report work in progress.
        let stream = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"conv-null\"}\n",
            "{\"event\":\"step_update\",\"step_update\":{\"tool_name\":null,",
            "\"tool_info\":null,\"text_delta\":\"One \"}}\n",
            "{\"event\":\"step_update\",\"step_update\":{\"tool_name\":null,",
            "\"tool_info\":{},\"text_delta\":\"paragraph.\"}}\n",
            "{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",",
            "\"response\":\"One paragraph.\",\"finished_reason\":null,",
            "\"denied_actions\":[]}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, stream, Some(0), false);
        assert_eq!(
            turn.replies,
            vec!["One paragraph."],
            "null tool fields must not split the reply"
        );
        assert_eq!(turn.live_status, None);
        assert_eq!(turn.status, CodingTurnStatus::Completed);

        // A real tool still ends the paragraph before it and reports the work.
        let tooled = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"conv-tool\"}\n",
            "{\"event\":\"step_update\",\"step_update\":{\"text_delta\":\"Before.\"}}\n",
            "{\"event\":\"step_update\",\"step_update\":",
            "{\"tool_name\":\"read_file\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, tooled, None, true);
        assert_eq!(turn.replies, vec!["Before."]);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Reading));

        // A plain text step after the tool ends that tool and names the next
        // paragraph, so the reader sees the two replies in order.
        let after_tool = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"conv-tool\"}\n",
            "{\"event\":\"step_update\",\"step_update\":{\"text_delta\":\"Before.\"}}\n",
            "{\"event\":\"step_update\",\"step_update\":",
            "{\"tool_name\":\"read_file\"}}\n",
            "{\"event\":\"step_update\",\"step_update\":{\"text_delta\":\"After.\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, after_tool, None, true);
        assert_eq!(turn.replies, vec!["Before.", "After."]);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Working));
    }

    #[test]
    fn codex_merges_agent_messages_by_item_id_and_tracks_tools() {
        let stream = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thread-1\"}\n",
            "{\"type\":\"item.started\",\"item\":{\"id\":\"item-1\",\"type\":\"agent_message\"}}\n",
            "{\"type\":\"item.updated\",\"item\":{\"id\":\"item-1\",\"type\":\"agent_message\",",
            "\"text\":\"Let me check.\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"item-1\",\"type\":\"agent_message\",",
            "\"text\":\"Let me check the file.\"}}\n",
            "{\"type\":\"item.started\",\"item\":{\"id\":\"item-2\",",
            "\"type\":\"command_execution\",\"command\":\"ls\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"item-2\",",
            "\"type\":\"command_execution\",\"command\":\"ls\",\"status\":\"completed\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"item-3\",\"type\":\"agent_message\",",
            "\"text\":\"Done.\"}}\n",
            "{\"type\":\"turn.completed\"}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Codex,
            stream,
            "codex -a never exec resume thread-1 --json \"follow up\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("thread-1"));
        assert_eq!(turn.prompt.as_deref(), Some("follow up"));
        assert_eq!(turn.replies, vec!["Let me check the file.", "Done."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);

        let running = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thread-2\"}\n",
            "{\"type\":\"item.started\",\"item\":{\"id\":\"cmd-1\",",
            "\"type\":\"command_execution\",\"command\":\"cargo test\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Codex, running, None, true);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::RunningCommand));

        let editing = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thread-2\"}\n",
            "{\"type\":\"item.started\",\"item\":{\"id\":\"edit-1\",\"type\":\"file_change\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Codex, editing, None, true);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Editing));

        let failed = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thread-3\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"i1\",\"type\":\"agent_message\",",
            "\"text\":\"partial\"}}\n",
            "{\"type\":\"turn.failed\",\"error\":{\"message\":\"rate limited\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Codex, failed, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("rate limited"));
        assert_eq!(turn.replies, vec!["partial"]);

        let errored = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thread-4\"}\n",
            "{\"type\":\"error\",\"message\":\"stream broke\"}",
        );
        let turn = parse_turn(CodingAgentKind::Codex, errored, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("stream broke"));
    }

    #[test]
    fn agy_uses_the_event_key_and_reports_denied_actions() {
        let stream = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"conv-1\"}\n",
            "{\"event\":\"step_update\",\"conversation_id\":\"conv-1\",",
            "\"step_update\":{\"text_delta\":\"Checking \"}}\n",
            "{\"event\":\"step_update\",\"conversation_id\":\"conv-1\",",
            "\"step_update\":{\"text_delta\":\"now.\"}}\n",
            "{\"event\":\"step_update\",\"conversation_id\":\"conv-1\",",
            "\"step_update\":{\"tool_name\":\"read_file\"}}\n",
            "{\"event\":\"step_update\",\"conversation_id\":\"conv-1\",",
            "\"step_update\":{\"text_delta\":\"Final answer.\"}}\n",
            "{\"event\":\"result\",\"conversation_id\":\"conv-1\",",
            "\"result\":{\"status\":\"SUCCESS\",\"response\":\"Final answer.\",",
            "\"finished_reason\":null,\"denied_actions\":[]}}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Agy,
            stream,
            "agy -p \"check it\" --output-format stream-json --mode accept-edits --no-server",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("conv-1"));
        assert_eq!(turn.prompt.as_deref(), Some("check it"));
        assert_eq!(turn.replies, vec!["Checking now.", "Final answer."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.error, None);
        assert_eq!(turn.live_status, None);

        let live = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"conv-2\"}\n",
            "{\"event\":\"step_update\",\"conversation_id\":\"conv-2\",",
            "\"step_update\":{\"tool_info\":{\"name\":\"web_search\"}}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, live, None, true);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Searching));

        let denied = concat!(
            "{\"event\":\"result\",\"conversation_id\":\"conv-3\",",
            "\"result\":{\"status\":\"SUCCESS\",\"response\":\"Trying.\",",
            "\"denied_actions\":[{\"action\":\"run_command\"},{\"tool\":\"write_file\"}]}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, denied, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(
            turn.error.as_deref(),
            Some("The agent was denied permission for: run_command, write_file")
        );
        assert_eq!(turn.replies, vec!["Trying."]);

        let fatal = concat!(
            "{\"event\":\"result\",\"conversation_id\":\"conv-4\",",
            "\"result\":{\"status\":\"SUCCESS\",\"response\":\"Stopped early.\",",
            "\"finished_reason\":\"MAX_TURNS\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, fatal, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert!(
            turn.error
                .as_deref()
                .is_some_and(|error| error.contains("MAX_TURNS"))
        );

        let non_success = concat!(
            "{\"event\":\"result\",\"conversation_id\":\"conv-5\",",
            "\"result\":{\"status\":\"ERROR\",\"error\":\"quota exceeded\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, non_success, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("quota exceeded"));

        let wrong_key = concat!(
            "{\"type\":\"result\",\"conversation_id\":\"conv-6\",",
            "\"result\":{\"status\":\"SUCCESS\",\"response\":\"wrong\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, wrong_key, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert!(turn.replies.is_empty());

        let errored = concat!(
            "{\"event\":\"error\",\"conversation_id\":\"conv-7\",",
            "\"error\":{\"message\":\"crashed\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Agy, errored, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("crashed"));
    }

    #[test]
    fn opencode_requires_a_step_finish_and_fails_on_error_events() {
        let stream = concat!(
            "{\"type\":\"step_start\",\"sessionID\":\"ses_one\"}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_one\",",
            "\"part\":{\"type\":\"text\",\"text\":\"Looking.\"}}\n",
            "{\"type\":\"tool_use\",\"sessionID\":\"ses_one\",",
            "\"part\":{\"type\":\"tool\",\"tool\":\"bash\",",
            "\"state\":{\"status\":\"running\"}}}\n",
            "{\"type\":\"tool_use\",\"sessionID\":\"ses_one\",",
            "\"part\":{\"type\":\"tool\",\"tool\":\"bash\",",
            "\"state\":{\"status\":\"completed\"}}}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_one\",",
            "\"part\":{\"type\":\"text\",\"text\":\"Done.\"}}\n",
            "{\"type\":\"step_finish\",\"sessionID\":\"ses_one\"}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Opencode,
            stream,
            "opencode run --standalone --format json --auto -s ses_one \"do it\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("ses_one"));
        assert_eq!(turn.prompt.as_deref(), Some("do it"));
        assert_eq!(turn.replies, vec!["Looking.", "Done."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);

        let live = concat!(
            "{\"type\":\"step_start\",\"sessionID\":\"ses_two\"}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_two\",",
            "\"part\":{\"type\":\"text\",\"text\":\"Looking.\"}}\n",
            "{\"type\":\"tool_use\",\"sessionID\":\"ses_two\",",
            "\"part\":{\"type\":\"tool\",\"tool\":\"bash\",",
            "\"state\":{\"status\":\"running\"}}}",
        );
        let turn = parse_turn(CodingAgentKind::Opencode, live, None, true);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::RunningCommand));

        let failed = concat!(
            "{\"type\":\"step_start\",\"sessionID\":\"ses_three\"}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_three\",",
            "\"part\":{\"type\":\"text\",\"text\":\"Partial.\"}}\n",
            "{\"type\":\"step_finish\",\"sessionID\":\"ses_three\"}\n",
            "{\"type\":\"error\",\"sessionID\":\"ses_three\",",
            "\"error\":{\"name\":\"ProviderError\",\"message\":\"quota exceeded\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Opencode, failed, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("quota exceeded"));
        assert_eq!(turn.replies, vec!["Partial."]);

        // A finished stream whose exit code the Computer has not filled in
        // yet is still complete: `opencode` reports success through
        // `step_finish`, not through the exit status.
        let turn = parse_turn(CodingAgentKind::Opencode, stream, None, false);
        assert_eq!(turn.status, CodingTurnStatus::Completed);

        let unfinished = concat!(
            "{\"type\":\"step_start\",\"sessionID\":\"ses_four\"}\n",
            "{\"type\":\"text\",\"sessionID\":\"ses_four\",",
            "\"part\":{\"type\":\"text\",\"text\":\"Partial.\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Opencode, unfinished, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(
            turn.error.as_deref(),
            Some("The run ended without a completion event")
        );
    }

    #[test]
    fn claude_stream_json_dedupes_result_and_reports_is_error() {
        let stream = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"claude-1\"}\n",
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",",
            "\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me \"}}}\n",
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",",
            "\"delta\":{\"type\":\"text_delta\",\"text\":\"look.\"}}}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":[",
            "{\"type\":\"text\",\"text\":\"Let me look.\"}]}}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":[",
            "{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{}}]}}\n",
            "{\"type\":\"user\",\"message\":{\"content\":[",
            "{\"type\":\"tool_result\",\"content\":\"...\"}]}}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":[",
            "{\"type\":\"text\",\"text\":\"Fixed the bug.\"}]}}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,",
            "\"result\":\"Fixed the bug.\"}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Claude,
            stream,
            "claude --resume claude-1 -p --output-format stream-json --verbose \"fix it\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.agent_session_id.as_deref(), Some("claude-1"));
        assert_eq!(turn.prompt.as_deref(), Some("fix it"));
        assert_eq!(turn.replies, vec!["Let me look.", "Fixed the bug."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.live_status, None);
        assert_eq!(turn.error, None);

        let live = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"claude-2\"}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":[",
            "{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{}}]}}",
        );
        let turn = parse_turn(CodingAgentKind::Claude, live, None, true);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Reading));

        let failed = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"claude-3\"}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,",
            "\"result\":\"Error: not allowed\"}",
        );
        let turn = parse_turn(CodingAgentKind::Claude, failed, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("Error: not allowed"));
        assert!(turn.replies.is_empty());

        let stream_prompt = concat!(
            "{\"type\":\"user\",\"message\":{\"content\":[",
            "{\"type\":\"text\",\"text\":\"stream prompt\"}]}}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,",
            "\"result\":\"done\"}",
        );
        let turn = parse_turn_cmd(
            CodingAgentKind::Claude,
            stream_prompt,
            "claude -p \"command prompt\"",
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.prompt.as_deref(), Some("stream prompt"));
        assert_eq!(turn.replies, vec!["done"]);
    }

    #[test]
    fn ring_eviction_and_stderr_fallback_keep_human_text() {
        let stream = concat!(
            "{\"type\":\"text\",\"text\":\"stale first line\"}\n",
            "{\"type\":\"session\",\"sessionId\":\"session-ring\"}\n",
            "{\"type\":\"text\",\"text\":\"Recovered.\"}\n",
            "{\"type\":\"final\",\"sessionId\":\"session-ring\",",
            "\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_full(
            CodingAgentKind::Dsh,
            stream.as_bytes(),
            b"",
            "",
            "",
            Some(0),
            None,
            false,
            128,
        );
        assert_eq!(turn.replies, vec!["Recovered."]);
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-ring"));
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert!(turn.truncated);

        let malformed_first = concat!(
            "{\"type\":\"text\",\"text\":\"half",
            "\n{\"type\":\"final\",\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_full(
            CodingAgentKind::Dsh,
            malformed_first.as_bytes(),
            b"",
            "",
            "",
            Some(0),
            None,
            false,
            128,
        );
        assert!(turn.replies.is_empty());
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert!(turn.truncated);

        let from_stderr = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-stderr\"}\n",
            "{\"type\":\"text\",\"text\":\"from stderr\"}\n",
            "{\"type\":\"final\",\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_full(
            CodingAgentKind::Dsh,
            b"plain stdout without json\n",
            from_stderr.as_bytes(),
            "",
            "",
            Some(0),
            None,
            false,
            0,
        );
        assert_eq!(turn.replies, vec!["from stderr"]);
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-stderr"));
        assert_eq!(turn.status, CodingTurnStatus::Completed);

        let both = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session-both\"}\n",
            "{\"type\":\"text\",\"text\":\"from stdout\"}\n",
            "{\"type\":\"final\",\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_full(
            CodingAgentKind::Dsh,
            both.as_bytes(),
            b"{\"type\":\"text\",\"text\":\"from stderr\"}\n",
            "",
            "",
            Some(0),
            None,
            false,
            0,
        );
        assert_eq!(turn.replies, vec!["from stdout"]);
    }

    #[test]
    fn oversized_tool_results_never_crowd_out_the_conversation() {
        let huge = "x".repeat(70 * 1024);
        let stream = format!(
            concat!(
                "{{\"type\":\"session\",\"sessionId\":\"session-huge\"}}\n",
                "{{\"type\":\"text\",\"text\":\"Before.\"}}\n",
                "{{\"type\":\"tool_call\",\"tool\":\"read_file\"}}\n",
                "{{\"type\":\"tool_result\",\"tool\":\"read_file\",\"output\":\"{}\"}}\n",
                "{{\"type\":\"text\",\"text\":\"After.\"}}\n",
                "{{\"type\":\"final\",\"reason\":{{\"kind\":\"completed\"}}}}",
            ),
            huge
        );
        let turn = parse_turn(CodingAgentKind::Dsh, &stream, Some(0), false);
        assert_eq!(turn.replies, vec!["Before.", "After."]);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert!(turn.replies.iter().map(String::len).sum::<usize>() < 1024);
    }

    #[test]
    fn a_512_kib_ring_with_a_chopped_head_still_reads_the_human_lines() {
        let mut stream = String::from("ull line cut by the ring\n");
        stream.push_str("{\"type\":\"session\",\"sessionId\":\"session-512\"}\n");
        stream.push_str("{\"type\":\"text\",\"text\":\"Starting.\"}\n");
        let payload = "y".repeat(2048);
        for _ in 0..250 {
            stream.push_str("{\"type\":\"tool_call\",\"tool\":\"read_file\"}\n");
            stream.push_str("{\"type\":\"tool_result\",\"tool\":\"read_file\",\"output\":\"");
            stream.push_str(&payload);
            stream.push_str("\"}\n");
        }
        stream.push_str("{\"type\":\"text\",\"text\":\"Finished.\"}\n");
        stream.push_str("{\"type\":\"final\",\"sessionId\":\"session-512\",");
        stream.push_str("\"reason\":{\"kind\":\"completed\"}}");
        assert!(stream.len() > 512 * 1024);

        let turn = parse_full(
            CodingAgentKind::Dsh,
            stream.as_bytes(),
            b"",
            "dsh --json \"check it\"",
            "",
            Some(0),
            None,
            false,
            4096,
        );
        assert_eq!(turn.replies, vec!["Starting.", "Finished."]);
        assert_eq!(turn.agent_session_id.as_deref(), Some("session-512"));
        assert_eq!(turn.prompt.as_deref(), Some("check it"));
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert!(turn.truncated);
    }

    #[test]
    fn plain_text_output_still_yields_a_turn_from_exit_status() {
        let plain = "plain output without json\nmore lines\n";
        let turn = parse_turn_cmd(
            CodingAgentKind::Dsh,
            plain,
            "dsh --json \"fix it\"",
            "stdin prompt",
            Some(0),
            false,
        );
        assert!(turn.replies.is_empty());
        assert_eq!(turn.prompt.as_deref(), Some("fix it"));
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert_eq!(turn.error, None);
        assert_eq!(turn.live_status, None);

        let turn = parse_turn(CodingAgentKind::Dsh, plain, Some(3), false);
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert!(
            turn.error
                .as_deref()
                .is_some_and(|error| error.contains('3'))
        );
        assert_eq!(turn.prompt, None);

        let turn = parse_full(
            CodingAgentKind::Dsh,
            plain.as_bytes(),
            b"",
            "",
            "",
            None,
            Some(15),
            false,
            0,
        );
        assert_eq!(turn.status, CodingTurnStatus::Stopped);
        assert_eq!(turn.error, None);
        assert!(turn.replies.is_empty());

        let turn = parse_turn(CodingAgentKind::Opencode, plain, Some(0), false);
        assert_eq!(turn.status, CodingTurnStatus::Completed);
        assert!(turn.replies.is_empty());

        let turn = parse_turn(CodingAgentKind::Dsh, plain, None, true);
        assert_eq!(turn.status, CodingTurnStatus::Running);
        assert_eq!(turn.live_status, Some(CodingLiveStatus::Working));
        assert!(turn.unstructured_output);
        assert!(turn.replies.is_empty());

        let stderr_only = parse_full(
            CodingAgentKind::Dsh,
            b"",
            b"DeprecationWarning: experimental feature\n",
            "dsh --json",
            "",
            None,
            None,
            true,
            0,
        );
        assert_eq!(stderr_only.live_status, Some(CodingLiveStatus::Waiting));
        assert!(!stderr_only.unstructured_output);

        let crashed = parse_full(
            CodingAgentKind::Dsh,
            plain.as_bytes(),
            b"",
            "",
            "",
            None,
            Some(11),
            false,
            0,
        );
        assert_eq!(crashed.status, CodingTurnStatus::Failed);
        assert!(
            crashed
                .error
                .as_deref()
                .is_some_and(|error| error.contains("SIGSEGV"))
        );
    }

    #[test]
    fn protocol_failure_wins_over_a_stop_signal_and_unsafe_ids_are_dropped() {
        let errored = concat!(
            "{\"type\":\"session\",\"sessionId\":\"bad id\"}\n",
            "{\"type\":\"error\",\"message\":\"provider refused\"}",
        );
        let turn = parse_full(
            CodingAgentKind::Dsh,
            errored.as_bytes(),
            b"",
            "",
            "",
            Some(0),
            Some(15),
            false,
            0,
        );
        assert_eq!(turn.status, CodingTurnStatus::Failed);
        assert_eq!(turn.error.as_deref(), Some("provider refused"));
        assert_eq!(turn.agent_session_id, None);

        let cleaned = concat!(
            "{\"type\":\"session\",\"sessionId\":\"session.ok_1-2\"}\n",
            "{\"type\":\"final\",\"sessionId\":\"session.ok_1-2\",",
            "\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, cleaned, Some(0), false);
        assert_eq!(turn.agent_session_id.as_deref(), Some("session.ok_1-2"));
    }

    #[test]
    fn reply_budget_keeps_the_newest_paragraphs_and_marks_truncation() {
        let first = "A".repeat(10 * 1024);
        let second = "B".repeat(10 * 1024);
        let stream = format!(
            "{{\"type\":\"text\",\"text\":\"{first}\"}}\n\
             {{\"type\":\"text\",\"text\":\"{second}\"}}\n\
             {{\"type\":\"final\",\"reason\":{{\"kind\":\"completed\"}}}}"
        );
        let turn = parse_turn(CodingAgentKind::Dsh, &stream, Some(0), false);
        assert_eq!(turn.replies.len(), 1);
        assert_eq!(turn.replies[0], second);
        assert!(turn.truncated);

        let huge = "汉".repeat(7000);
        let stream = format!(
            "{{\"type\":\"text\",\"text\":\"old\"}}\n\
             {{\"type\":\"text\",\"text\":\"{huge}\"}}\n\
             {{\"type\":\"final\",\"reason\":{{\"kind\":\"completed\"}}}}"
        );
        let turn = parse_turn(CodingAgentKind::Dsh, &stream, Some(0), false);
        assert_eq!(turn.replies.len(), 1);
        assert_eq!(turn.replies[0].len(), 5461 * 3);
        assert!(turn.replies[0].len() <= MAX_REPLIES_BYTES);
        assert!(turn.replies[0].chars().all(|character| character == '汉'));
        assert!(turn.truncated);

        let deduped = concat!(
            "{\"type\":\"text\",\"text\":\"Same.\"}\n",
            "{\"type\":\"text\",\"text\":\"Same.\"}\n",
            "{\"type\":\"final\",\"reason\":{\"kind\":\"completed\"}}",
        );
        let turn = parse_turn(CodingAgentKind::Dsh, deduped, Some(0), false);
        assert_eq!(turn.replies, vec!["Same."]);
        assert!(!turn.truncated);
    }

    #[test]
    fn prompt_budget_truncates_command_and_stream_sources() {
        let long = "P".repeat(5000);
        let command = format!("dsh --json \"{long}\"");
        let turn = parse_turn_cmd(
            CodingAgentKind::Dsh,
            "{\"type\":\"final\",\"reason\":{\"kind\":\"completed\"}}",
            &command,
            "",
            Some(0),
            false,
        );
        assert_eq!(turn.prompt.as_deref().map(str::len), Some(MAX_PROMPT_BYTES));
        assert!(turn.truncated);

        let stdin_long = "S".repeat(5000);
        let turn = parse_turn_cmd(
            CodingAgentKind::Claude,
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}",
            "claude -p --output-format stream-json",
            &stdin_long,
            Some(0),
            false,
        );
        assert_eq!(turn.prompt.as_deref().map(str::len), Some(MAX_PROMPT_BYTES));
        assert!(turn.truncated);

        let stream_prompt = format!(
            "{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{long}\"}}]}}}}\n\
             {{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}"
        );
        let turn = parse_turn(CodingAgentKind::Claude, &stream_prompt, Some(0), false);
        assert_eq!(turn.prompt.as_deref().map(str::len), Some(MAX_PROMPT_BYTES));
        assert!(turn.truncated);
    }

    #[test]
    fn detects_the_six_agents_behind_common_wrappers() {
        use CodingAgentKind::{Agy, Claude, Codex, Dsh, Opencode, Pi};

        assert_eq!(
            detect_coding_agent_command(
                "env FOO=bar /usr/local/bin/dsh --profile headless --json \"fix\""
            ),
            Some(Dsh)
        );
        assert_eq!(
            detect_coding_agent_command("npx -y pi --mode json \"fix\""),
            Some(Pi)
        );
        assert_eq!(
            detect_coding_agent_command("pnpm exec /opt/bin/codex exec resume codex-one"),
            Some(Codex)
        );
        assert_eq!(
            detect_coding_agent_command(
                "cd /repo && env NODE_ENV=test claude --resume c1 -p \"fix\""
            ),
            Some(Claude)
        );
        assert_eq!(
            detect_coding_agent_command("C:\\tools\\agy.exe --resume conv -p \"fix\""),
            Some(Agy)
        );
        assert_eq!(
            detect_coding_agent_command(
                "/usr/bin/env -u HOME -i -- npx --yes opencode run \"fix\""
            ),
            Some(Opencode)
        );
        assert_eq!(
            detect_coding_agent_command("cd -P /tmp && claude --resume c2"),
            Some(Claude)
        );
        assert_eq!(
            detect_coding_agent_command("cd /tmp; pi --session p1"),
            Some(Pi)
        );
        assert_eq!(
            detect_coding_agent_command("PI.EXE --session-id pi-win"),
            Some(Pi)
        );
        assert_eq!(
            detect_coding_agent_command("claude.cmd --resume claude-win"),
            Some(Claude)
        );
        assert_eq!(
            detect_coding_agent_command("dsh --json \"fix\"\nclaude --resume second"),
            Some(Dsh)
        );
        assert_eq!(detect_coding_agent_command("cd /tmp"), None);
        assert_eq!(detect_coding_agent_command("cd -P /tmp/claude"), None);
        assert_eq!(detect_coding_agent_command("bun dev --port 4000"), None);
        assert_eq!(
            detect_coding_agent_command("cat <<'EOF'\nclaude --resume nope\nEOF"),
            None
        );
        assert_eq!(detect_coding_agent_command(""), None);
    }

    #[test]
    fn extracts_session_ids_with_the_frontend_rules() {
        use CodingAgentKind::{Agy, Claude, Codex, Dsh, Opencode, Pi};

        assert_eq!(
            extract_session_id_from_command(
                Dsh,
                "dsh --profile headless --session-id=session-abc --json \"fix\""
            )
            .as_deref(),
            Some("session-abc")
        );
        assert_eq!(
            extract_session_id_from_command(
                Pi,
                "npx pi -p --mode json --session-id session-pi --session ignored"
            )
            .as_deref(),
            Some("session-pi")
        );
        assert_eq!(
            extract_session_id_from_command(Pi, "pnpm exec pi --session=session-two").as_deref(),
            Some("session-two")
        );
        assert_eq!(
            extract_session_id_from_command(
                Pi,
                "pi --session session-first --session-id session-second"
            )
            .as_deref(),
            Some("session-first")
        );
        assert_eq!(
            extract_session_id_from_command(
                Codex,
                "pnpm exec /opt/bin/codex exec resume codex-one"
            )
            .as_deref(),
            Some("codex-one")
        );
        assert_eq!(
            extract_session_id_from_command(
                Codex,
                "codex -a never exec resume thread-1 --json \"follow\""
            )
            .as_deref(),
            Some("thread-1")
        );
        assert_eq!(
            extract_session_id_from_command(
                Codex,
                "codex --ask-for-approval=never --sandbox read-only --model gpt-5 -c x=y \
                 --profile p --cd /tmp --full-auto --dangerously-bypass-approvals-and-sandbox \
                 --oss --search resume thread-2"
            )
            .as_deref(),
            Some("thread-2")
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex -- resume thread-3"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex --bogus resume thread-4"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex -a never resume thread-5;rm"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex -a never;rm exec resume thread-6"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex -a \"never\" exec resume \"thread-7\"")
                .as_deref(),
            Some("thread-7")
        );
        assert_eq!(
            extract_session_id_from_command(Codex, "codex resume \"thread 8\""),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude --resume claude-123 -p \"follow\"")
                .as_deref(),
            Some("claude-123")
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude -r claude-short -p \"continue\"")
                .as_deref(),
            Some("claude-short")
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude --resume \"claude two\""),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude --resume \"claude-one\"").as_deref(),
            Some("claude-one")
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude -p --resume=example"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Claude, "claude --resume abc;rm"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(
                Agy,
                "env FOO=bar agy --resume conv-123 -p \"continue\""
            )
            .as_deref(),
            Some("conv-123")
        );
        assert_eq!(
            extract_session_id_from_command(Agy, "agy --conversation=conv-456").as_deref(),
            Some("conv-456")
        );
        assert_eq!(
            extract_session_id_from_command(
                Opencode,
                "cd /repo && opencode run --standalone --format json --auto -s ses_fix_auth \"task\""
            )
            .as_deref(),
            Some("ses_fix_auth")
        );
        assert_eq!(
            extract_session_id_from_command(Opencode, "opencode --session 'ses;rm -rf /'"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Dsh, "dsh --session-id \"$(rm -rf /)\""),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Dsh, "dsh --session-id -abc"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Dsh, "dsh --session-id -abc"),
            None
        );
        let max = "a".repeat(MAX_SESSION_ID_BYTES);
        assert_eq!(
            extract_session_id_from_command(Dsh, &format!("dsh --session-id {max}")).as_deref(),
            Some(max.as_str())
        );
        let too_long = "a".repeat(MAX_SESSION_ID_BYTES + 1);
        assert_eq!(
            extract_session_id_from_command(Dsh, &format!("dsh --session-id {too_long}")),
            None
        );
        assert_eq!(
            extract_session_id_from_command(Dsh, "dsh \"build\" && other --session-id wrong-123"),
            None
        );
        assert_eq!(
            extract_session_id_from_command(
                Dsh,
                "dsh --session-id good && other --session-id wrong"
            )
            .as_deref(),
            Some("good")
        );
        assert_eq!(
            extract_session_id_from_command(
                Dsh,
                "dsh --session-id session-ok --prompt \"truncated"
            )
            .as_deref(),
            Some("session-ok")
        );
        assert_eq!(
            extract_session_id_from_command(
                Dsh,
                "dsh --prompt \"fix \\\" --session-id fake-id \\\" bug\" --session-id real-id"
            )
            .as_deref(),
            Some("real-id")
        );
        assert_eq!(
            extract_session_id_from_command(Dsh, "dsh --prompt \"--session-id fake\""),
            None
        );
        assert_eq!(
            extract_session_id_from_command(
                Claude,
                "claude --resume first\nclaude --resume second"
            )
            .as_deref(),
            Some("first")
        );
    }

    #[test]
    fn extracts_heredoc_prompts_before_positional_arguments_and_stdin() {
        use CodingAgentKind::{Claude, Codex, Dsh, Pi};

        let command = concat!(
            "dsh --profile headless --json <<'EOF'\n",
            "Fix the bug.\n",
            "Run the tests.\n",
            "EOF",
        );
        assert_eq!(
            extract_prompt_from_command(Dsh, command, Some("stdin prompt")).as_deref(),
            Some("Fix the bug.\nRun the tests.")
        );

        let tabs = concat!(
            "pi --mode json <<-EOF\n",
            "\tline one\n",
            "\t\tline two\n",
            "\tEOF",
        );
        assert_eq!(
            extract_prompt_from_command(Pi, tabs, None).as_deref(),
            Some("line one\nline two")
        );

        let double_quoted = "claude -p <<\"EOF\"\ndo it\nEOF";
        assert_eq!(
            extract_prompt_from_command(Claude, double_quoted, None).as_deref(),
            Some("do it")
        );

        let bare = "codex exec <<EOF\nreview this\nEOF";
        assert_eq!(
            extract_prompt_from_command(Codex, bare, None).as_deref(),
            Some("review this")
        );

        let wins = "dsh --json \"positional\" <<'EOF'\nheredoc body\nEOF";
        assert_eq!(
            extract_prompt_from_command(Dsh, wins, Some("stdin")).as_deref(),
            Some("heredoc body")
        );

        let crlf = "dsh --json <<'EOF'\r\nfirst\r\nsecond\r\nEOF\r\n";
        assert_eq!(
            extract_prompt_from_command(Dsh, crlf, None).as_deref(),
            Some("first\nsecond")
        );

        let blank_lead = "\n  dsh --json <<'EOF'\nleading blank line\nEOF\n";
        assert_eq!(
            extract_prompt_from_command(Dsh, blank_lead, None).as_deref(),
            Some("leading blank line")
        );

        let unterminated = "dsh --json <<'EOF'\nno terminator";
        assert_eq!(extract_prompt_from_command(Dsh, unterminated, None), None);

        // A stdin redirection and its target are not the prompt.
        let with_stdin_redirect = "dsh --json < /tmp/prompt.txt";
        assert_eq!(
            extract_prompt_from_command(Dsh, with_stdin_redirect, None),
            None
        );
        assert_eq!(
            extract_prompt_from_command(Dsh, "dsh --json 2>/dev/null \"fix it\"", None).as_deref(),
            Some("fix it")
        );
        assert_eq!(
            extract_prompt_from_command(Dsh, "dsh --json \"<div> fix the markup\"", None)
                .as_deref(),
            Some("<div> fix the markup")
        );
    }

    #[test]
    fn extracts_positional_prompts_for_every_agent() {
        use CodingAgentKind::{Agy, Claude, Codex, Dsh, Opencode, Pi};

        assert_eq!(
            extract_prompt_from_command(
                Dsh,
                "dsh --profile headless --json --approval-policy never \"fix it\"",
                None
            )
            .as_deref(),
            Some("fix it")
        );
        assert_eq!(
            extract_prompt_from_command(
                Pi,
                "pi --session-id pi-fix-auth -p --mode json \"task\"",
                None
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(
            extract_prompt_from_command(
                Claude,
                "claude --resume claude-123 -p --output-format stream-json --verbose \"follow-up\"",
                None
            )
            .as_deref(),
            Some("follow-up")
        );
        assert_eq!(
            extract_prompt_from_command(
                Codex,
                "codex exec --json -s workspace-write \"task\"",
                None
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(
            extract_prompt_from_command(
                Codex,
                "codex -a never exec resume thread-1 --json \"follow-up\"",
                None
            )
            .as_deref(),
            Some("follow-up")
        );
        assert_eq!(
            extract_prompt_from_command(
                Agy,
                "agy -p \"task\" --output-format stream-json --mode accept-edits --no-server",
                None
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(
            extract_prompt_from_command(
                Agy,
                "agy --resume conv-123 -p \"follow-up\" --output-format json",
                None
            )
            .as_deref(),
            Some("follow-up")
        );
        assert_eq!(
            extract_prompt_from_command(
                Opencode,
                "opencode run --standalone --format json --auto -s ses_fix_auth \"task\"",
                None
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(
            extract_prompt_from_command(Claude, "claude -p -- --not-a-flag", None).as_deref(),
            Some("--not-a-flag")
        );
        assert_eq!(
            extract_prompt_from_command(Claude, "claude -p -", Some("from stdin")).as_deref(),
            Some("from stdin")
        );
    }

    #[test]
    fn refuses_ambiguous_unknown_flags_and_file_paths_as_prompts() {
        use CodingAgentKind::{Agy, Claude, Codex, Dsh, Opencode, Pi};

        for (kind, command) in [
            (Dsh, "dsh --mystery \"task\""),
            (Pi, "pi --mystery \"task\""),
            (Claude, "claude --mystery value \"task\""),
            (Codex, "codex --mystery \"task\""),
            (Agy, "agy --mystery \"task\""),
            (Opencode, "opencode run --mystery \"task\""),
        ] {
            assert_eq!(
                extract_prompt_from_command(kind, command, None),
                None,
                "{command}"
            );
        }

        for (kind, command) in [
            (Dsh, "dsh --json /tmp/prompt.md"),
            (Dsh, "dsh --json ./prompt.md"),
            (Claude, "claude -p ../notes.txt"),
            (Agy, "agy --resume conv -p ~/notes"),
            (Codex, "codex exec \"C:\\\\repo\\\\notes.md\""),
            (Codex, "codex exec \"C:/repo/notes.md\""),
            (
                Opencode,
                "opencode run --format json \"C:\\\\repo\\\\notes.md\"",
            ),
            (Pi, "pi --mode json src/lib.rs\\\\x"),
        ] {
            assert_eq!(
                extract_prompt_from_command(kind, command, None),
                None,
                "{command}"
            );
        }

        assert_eq!(
            extract_prompt_from_command(Claude, "claude -p \"fix C:\\\\repo bug\"", None)
                .as_deref(),
            Some("fix C:\\repo bug")
        );
        assert_eq!(
            extract_prompt_from_command(Codex, "codex exec review \"task\"", None),
            None
        );
        assert_eq!(
            extract_prompt_from_command(Codex, "codex review", None),
            None
        );
        assert_eq!(
            extract_prompt_from_command(
                Opencode,
                "opencode auth list --standalone --format json",
                None
            ),
            None
        );
        assert_eq!(
            extract_prompt_from_command(
                Opencode,
                "opencode session list --standalone --format json",
                None
            ),
            None
        );
        assert_eq!(
            extract_prompt_from_command(Opencode, "opencode --session ses_123", None),
            None
        );
        assert_eq!(
            extract_prompt_from_command(
                Claude,
                "claude -p --output-format stream-json --verbose",
                Some("Fix it\nPlease")
            )
            .as_deref(),
            Some("Fix it\nPlease")
        );
        assert_eq!(
            extract_prompt_from_command(Dsh, "dsh --json", Some("  \n\t ")),
            None
        );
        assert_eq!(
            extract_prompt_from_command(Claude, "claude -p", Some("fix\u{0} it\u{7}\r\nnow"))
                .as_deref(),
            Some("fix it\nnow")
        );
        let long = "Q".repeat(5000);
        let extracted = extract_prompt_from_command(
            Claude,
            &format!("claude -p --output-format stream-json \"{long}\""),
            None,
        )
        .expect("long prompt");
        assert_eq!(extracted.len(), MAX_PROMPT_BYTES);
    }

    /// Pins every fixed failure sentence this parser writes.
    ///
    /// The client answers these sentences in the reader's language, so a
    /// renamed sentence would silently fall back to English there. This list is
    /// the authority the client copies from: changing a sentence fails here
    /// first.
    /// One fixed failure sentence and the stream that produces it.
    struct FixedFailure<'a> {
        sentence: &'a str,
        kind: CodingAgentKind,
        stdout: &'a str,
        exit_code: Option<i32>,
        signal: Option<i32>,
        /// `None` names a failure; a finished turn may still report a refused
        /// action, which is a failure of that action rather than of the run.
        status: Option<CodingTurnStatus>,
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn every_fixed_failure_sentence_is_produced_exactly_as_the_client_expects() {
        let mut cases: Vec<FixedFailure<'_>> = vec![
            FixedFailure {
                sentence: "The run ended without a completion event",
                kind: CodingAgentKind::Dsh,
                stdout: "{\"type\":\"text\",\"text\":\"hi\"}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The run reported an error",
                kind: CodingAgentKind::Dsh,
                stdout: "{\"type\":\"error\"}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The run ended with reason \"cancelled\"",
                kind: CodingAgentKind::Dsh,
                stdout: "{\"type\":\"final\",\"reason\":{\"kind\":\"cancelled\"}}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The run ended without a reason",
                kind: CodingAgentKind::Dsh,
                stdout: "{\"type\":\"final\"}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The agent stopped with reason \"error\"",
                kind: CodingAgentKind::Pi,
                stdout: concat!(
                    "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",",
                    "\"content\":\"partial\",\"stopReason\":\"error\"}}"
                ),
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The agent did not report a successful status",
                kind: CodingAgentKind::Agy,
                stdout: "{\"event\":\"result\",\"result\":{\"response\":\"partial\"}}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The agent ended with status \"ERROR\"",
                kind: CodingAgentKind::Agy,
                stdout: "{\"event\":\"result\",\"result\":{\"status\":\"ERROR\"}}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The agent stopped: print_timeout",
                kind: CodingAgentKind::Agy,
                stdout: concat!(
                    "{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",",
                    "\"finished_reason\":\"print_timeout\"}}"
                ),
                exit_code: Some(0),
                signal: None,
                status: None,
            },
            FixedFailure {
                // A denied action fails that action, not the run.
                sentence: "The agent was denied permission for an action",
                kind: CodingAgentKind::Agy,
                stdout: concat!(
                    "{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",",
                    "\"denied_actions\":[{\"unknown\":1}]}}"
                ),
                exit_code: Some(0),
                signal: None,
                status: Some(CodingTurnStatus::Completed),
            },
            FixedFailure {
                sentence: "The process exited with code 3",
                kind: CodingAgentKind::Opencode,
                stdout: "{\"type\":\"step_start\",\"sessionID\":\"ses_one\"}",
                exit_code: Some(3),
                signal: None,
                status: None,
            },
            FixedFailure {
                sentence: "The process was terminated by SIGSEGV",
                kind: CodingAgentKind::Opencode,
                stdout: "{\"type\":\"step_start\",\"sessionID\":\"ses_one\"}",
                exit_code: None,
                signal: Some(11),
                status: None,
            },
            FixedFailure {
                // A message of only control characters survives the parser's
                // non-empty check and is then cleaned away, so the generic
                // sentence is the one a reader gets.
                sentence: "The run failed",
                kind: CodingAgentKind::Dsh,
                stdout: "{\"type\":\"error\",\"message\":\"\\u0000\"}",
                exit_code: Some(0),
                signal: None,
                status: None,
            },
        ];
        // Five parsers write this same sentence from six places (`codex`
        // writes it for both `turn.failed` and a top-level `error`), so every
        // copy is pinned: one that drifts alone would otherwise stay green on
        // both sides. `dsh` writes its own "run" variant, pinned above.
        for (kind, stdout) in [
            (CodingAgentKind::Pi, "{\"type\":\"error\"}"),
            (CodingAgentKind::Codex, "{\"type\":\"error\"}"),
            (
                CodingAgentKind::Codex,
                "{\"type\":\"turn.failed\",\"error\":{}}",
            ),
            (CodingAgentKind::Claude, "{\"type\":\"error\"}"),
            (CodingAgentKind::Opencode, "{\"type\":\"error\"}"),
            (CodingAgentKind::Agy, "{\"event\":\"error\"}"),
        ] {
            cases.push(FixedFailure {
                sentence: "The agent reported an error",
                kind,
                stdout,
                exit_code: Some(0),
                signal: None,
                status: None,
            });
        }
        for case in cases {
            let turn = parse_full(
                case.kind,
                case.stdout.as_bytes(),
                b"",
                "",
                "",
                case.exit_code,
                case.signal,
                false,
                0,
            );
            assert_eq!(
                turn.status,
                case.status.unwrap_or(CodingTurnStatus::Failed),
                "{:?} names its own status",
                case.sentence
            );
            assert_eq!(
                turn.error.as_deref(),
                Some(case.sentence),
                "{}",
                case.stdout
            );
        }
    }

    #[test]
    fn extracts_quoted_subshell_heredoc_and_skips_unexpanded_shell_prompts() {
        // Inline heredoc inside double-quoted `$(cat <<'EOF' ...)` extracts the real prompt.
        let quoted_heredoc = "agy --resume conv-1 -p \"$(cat <<'EOF'\nReview the push plan\nand list gaps.\nEOF\n)\" --output-format stream-json";
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, quoted_heredoc, None).as_deref(),
            Some("Review the push plan\nand list gaps.")
        );

        // Plain double-quoted or single-quoted `<<EOF` stays literal text, not a heredoc.
        let plain_quoted = "agy -p \"Explain <<EOF syntax\" --output-format stream-json";
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, plain_quoted, None).as_deref(),
            Some("Explain <<EOF syntax")
        );
        let after_closed_subshell =
            "agy -p \"$(echo hi) literal <<EOF\" --output-format stream-json\nnot a body\nEOF";
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, after_closed_subshell, None)
                .as_deref(),
            Some("$(echo hi) literal <<EOF")
        );
        let single_quoted = "agy -p '$(cat <<EOF\nnot expanded\nEOF\n)'";
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, single_quoted, None),
            None
        );

        // Unexpanded shell substitutions / variables are withheld instead of showing raw syntax.
        for raw in [
            "agy --conversation c1 -p \"$(cat /data/prompts/review.md)\" --output-format stream-json",
            "agy -p \"$(< /tmp/prompt.md)\"",
            "claude -p \"`cat /tmp/prompt.md`\" --output-format stream-json",
            "agy -p \"$PROMPT\"",
            "agy -p \"${PROMPT_TEXT}\"",
        ] {
            let kind = detect_coding_agent_command(raw).expect("recognized coding agent");
            assert_eq!(
                extract_prompt_from_command(kind, raw, None),
                None,
                "unexpanded shell expression should not become a prompt bubble: {raw}"
            );
        }

        // Mixed human prose that merely mentions shell variables or subshells is kept.
        for (raw, expected) in [
            (
                "agy -p \"Check $(foo) and $HOME handling in shell.rs\"",
                "Check $(foo) and $HOME handling in shell.rs",
            ),
            ("agy -p \"$(foo) and $(bar)\"", "$(foo) and $(bar)"),
        ] {
            assert_eq!(
                extract_prompt_from_command(CodingAgentKind::Agy, raw, None).as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn shell_c_wrappers_and_preludes_resolve_coding_agents() {
        let cases = [
            (
                "bash -c 'dsh --profile headless --session-id ses_123 \"fix the build\"'",
                CodingAgentKind::Dsh,
                Some("ses_123"),
                Some("fix the build"),
            ),
            (
                "cd /data/workspaces/wt && bash -c 'dsh --profile headless --session-id s-42 \"ship PR\"'",
                CodingAgentKind::Dsh,
                Some("s-42"),
                Some("ship PR"),
            ),
            (
                "sh -lc 'set -o pipefail; export FOO=1; agy --conversation conv-9 -p \"review diff\"'",
                CodingAgentKind::Agy,
                Some("conv-9"),
                Some("review diff"),
            ),
            (
                "bash -euo pipefail -c 'set -e\n# prelude\ncodex exec resume r-7 \"check tests\"'",
                CodingAgentKind::Codex,
                Some("r-7"),
                Some("check tests"),
            ),
            (
                "bash -c -- 'dsh --session-id s-dash \"after double dash\"'",
                CodingAgentKind::Dsh,
                Some("s-dash"),
                Some("after double dash"),
            ),
            (
                "bash -co pipefail 'dsh --session-id s-co \"combined co flag\"'",
                CodingAgentKind::Dsh,
                Some("s-co"),
                Some("combined co flag"),
            ),
            (
                "bash +o posix -c 'dsh --session-id s-plus \"plus option\"'",
                CodingAgentKind::Dsh,
                Some("s-plus"),
                Some("plus option"),
            ),
            (
                "   \t\nbash -c 'dsh --session-id s-multi \"line 1\nline 2\"'",
                CodingAgentKind::Dsh,
                Some("s-multi"),
                Some("line 1\nline 2"),
            ),
        ];
        for (command, expected_kind, expected_session, expected_prompt) in cases {
            assert_eq!(
                detect_coding_agent_command(command),
                Some(expected_kind),
                "expected {expected_kind:?} for: {command}"
            );
            if let Some(session) = expected_session {
                assert_eq!(
                    extract_session_id_from_command(expected_kind, command).as_deref(),
                    Some(session),
                    "expected session id for: {command}"
                );
            }
            if let Some(prompt) = expected_prompt {
                assert_eq!(
                    extract_prompt_from_command(expected_kind, command, None).as_deref(),
                    Some(prompt),
                    "expected prompt for: {command}"
                );
            }
        }

        // Plain shell commands that merely mention an agent name as an argument stay unrecognized.
        for non_agent in [
            "bash -c 'echo dsh'",
            "sh -c 'ps aux | grep dsh'",
            "bash -c 'set -e'",
            "cd /tmp",
        ] {
            assert_eq!(
                detect_coding_agent_command(non_agent),
                None,
                "should not match non-agent command: {non_agent}"
            );
        }
    }

    #[test]
    fn shell_c_combined_o_flags_consume_option_names_and_reject_separators() {
        for (command, expected_session, expected_prompt) in [
            (
                "bash -oc pipefail 'dsh --session-id s-oc \"oc flag\"'",
                "s-oc",
                "oc flag",
            ),
            (
                "sh -eoc pipefail 'dsh --session-id s-eoc \"eoc flag\"'",
                "s-eoc",
                "eoc flag",
            ),
            (
                "bash -oo pipefail errexit -c 'dsh --session-id s-oo \"oo flag\"'",
                "s-oo",
                "oo flag",
            ),
        ] {
            assert_eq!(
                detect_coding_agent_command(command),
                Some(CodingAgentKind::Dsh),
                "expected Dsh for: {command}"
            );
            assert_eq!(
                extract_session_id_from_command(CodingAgentKind::Dsh, command).as_deref(),
                Some(expected_session),
                "expected session id for: {command}"
            );
            assert_eq!(
                extract_prompt_from_command(CodingAgentKind::Dsh, command, None).as_deref(),
                Some(expected_prompt),
                "expected prompt for: {command}"
            );
        }

        for invalid in [
            "bash -oc && dsh --session-id s-bad \"invalid\"",
            "bash -o && dsh --session-id s-bad2 \"invalid\"",
        ] {
            assert_eq!(
                detect_coding_agent_command(invalid),
                None,
                "should not unwrap invalid option syntax: {invalid}"
            );
        }
    }

    #[test]
    fn logical_command_lines_handle_comments_escapes_continuations_and_windows_paths() {
        // A `#` comment with an apostrophe must not swallow the next line as a single-quoted string.
        let commented = "bash -c \"set -e # don't quote\ndsh --session-id s-cmt ok\"";
        assert_eq!(
            detect_coding_agent_command(commented),
            Some(CodingAgentKind::Dsh)
        );
        assert_eq!(
            extract_session_id_from_command(CodingAgentKind::Dsh, commented).as_deref(),
            Some("s-cmt")
        );

        // Unquoted backslash continuations (LF and CRLF) keep one logical command without emitting `\`.
        for (command, expected_session, expected_prompt) in [
            (
                "bash -c 'dsh \\\n  --session-id s-lf \"continued lf\"'",
                "s-lf",
                "continued lf",
            ),
            (
                "bash -c 'dsh \\\r\n  --session-id s-crlf \"continued crlf\"'",
                "s-crlf",
                "continued crlf",
            ),
        ] {
            assert_eq!(
                detect_coding_agent_command(command),
                Some(CodingAgentKind::Dsh),
                "expected Dsh for: {command}"
            );
            assert_eq!(
                extract_session_id_from_command(CodingAgentKind::Dsh, command).as_deref(),
                Some(expected_session),
            );
            assert_eq!(
                extract_prompt_from_command(CodingAgentKind::Dsh, command, None).as_deref(),
                Some(expected_prompt),
            );
        }

        // Escaped quotes outside quotes do not enter quote mode, while `\\` before `"` does.
        assert_eq!(
            logical_command_lines("set -e # can't\nexport X=\\'1\ndsh --session-id s-esc"),
            vec!["set -e # can't", "export X=\\'1", "dsh --session-id s-esc"]
        );
        assert_eq!(
            logical_command_lines("echo \\\\ \"line1\nline2\"\ndsh"),
            vec!["echo \\\\ \"line1\nline2\"", "dsh"]
        );

        // Windows paths with backslashes remain intact.
        let win = r#"C:\tools\agy.exe --resume r-win -p "check build""#;
        assert_eq!(detect_coding_agent_command(win), Some(CodingAgentKind::Agy));
        assert_eq!(
            extract_session_id_from_command(CodingAgentKind::Agy, win).as_deref(),
            Some("r-win")
        );
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, win, None).as_deref(),
            Some("check build")
        );
    }

    #[test]
    fn dsh_tracks_concurrent_call_ids_status_thinking_and_activity_count() {
        // Real `dsh --json` emits `session`, `status`, `thinking`, `tool_call`
        // (with `callId`), and `tool_result` (with `callId`), often before any
        // `text` reply arrives. Concurrent tools must clear by `callId`, and
        // once activity has been observed, the turn must never revert to Waiting.
        let concurrent = concat!(
            "{\"type\":\"session\",\"sessionId\":\"sess-42\"}\n",
            "{\"type\":\"status\",\"phase\":\"turn_start\",\"turn\":1}\n",
            "{\"type\":\"status\",\"phase\":\"step_start\",\"turn\":1,\"step\":1}\n",
            "{\"type\":\"thinking\",\"text\":\"Planning edits\"}\n",
            "{\"type\":\"tool_call\",\"callId\":\"c1\",\"tool\":\"read_file\",\"input\":{}}\n",
            "{\"type\":\"tool_call\",\"callId\":\"c2\",\"tool\":\"edit_file\",\"input\":{}}\n",
            "{\"type\":\"tool_result\",\"callId\":\"c1\",\"status\":\"ok\",\"result\":\"...\"}\n",
        );
        let mid = parse_turn(CodingAgentKind::Dsh, concurrent, None, true);
        assert_eq!(mid.live_status, Some(CodingLiveStatus::Editing));
        assert_eq!(mid.activity_count, 2);
        assert!(!mid.unstructured_output);

        // Finishing the second tool still keeps the turn in Working (never Waiting).
        let between_steps = format!(
            "{concurrent}{{\"type\":\"tool_result\",\"callId\":\"c2\",\"status\":\"ok\",\"result\":\"...\"}}\n{{\"type\":\"status\",\"phase\":\"step_end\",\"turn\":1,\"step\":1}}\n"
        );
        let idle_step = parse_turn(CodingAgentKind::Dsh, &between_steps, None, true);
        assert_eq!(idle_step.live_status, Some(CodingLiveStatus::Working));
        assert_eq!(idle_step.activity_count, 2);

        // Pure thinking before any tool call also reports Working, not Waiting.
        let thinking_only = concat!(
            "{\"type\":\"session\",\"sessionId\":\"sess-42\"}\n",
            "{\"type\":\"thinking\",\"text\":\"Reviewing architecture\"}\n",
        );
        let thinking = parse_turn(CodingAgentKind::Dsh, thinking_only, None, true);
        assert_eq!(thinking.live_status, Some(CodingLiveStatus::Working));
        assert_eq!(thinking.activity_count, 0);

        // Once finished, transient live fields clear.
        let finished = format!(
            "{between_steps}{{\"type\":\"final\",\"sessionId\":\"sess-42\",\"reason\":{{\"kind\":\"completed\"}},\"text\":\"Done.\"}}\n"
        );
        let done = parse_turn(CodingAgentKind::Dsh, &finished, Some(0), false);
        assert_eq!(done.status, CodingTurnStatus::Completed);
        assert_eq!(done.live_status, None);
        assert_eq!(done.activity_count, 0);
        assert!(!done.unstructured_output);
    }

    #[test]
    fn extracts_multiline_prelude_heredoc_and_safe_prompt_source_basenames() {
        let prelude_heredoc = "unset DEEPSEEK_API_KEY\nexport FOO=1\ndsh --profile headless --json <<'EOF'\nImplement Group simplification.\nEOF\n";
        assert_eq!(
            detect_coding_agent_command(prelude_heredoc),
            Some(CodingAgentKind::Dsh)
        );
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Dsh, prelude_heredoc, None).as_deref(),
            Some("Implement Group simplification.")
        );
        let heredoc_turn =
            parse_turn_cmd(CodingAgentKind::Dsh, "", prelude_heredoc, "", None, true);
        assert_eq!(
            heredoc_turn.prompt.as_deref(),
            Some("Implement Group simplification.")
        );
        assert_eq!(heredoc_turn.prompt_source, None);

        // File-fed invocations expose only the safe basename when no inline
        // prompt text is present.
        for (command, expected_source) in [
            (
                "cat /Users/alice/private/handoff.md | dsh --profile headless --json",
                "handoff.md",
            ),
            (
                "dsh --profile headless --json < /tmp/work/spec-v2.md",
                "spec-v2.md",
            ),
            (
                "dsh --profile headless --json \"$(cat ./docs/brief.txt)\"",
                "brief.txt",
            ),
            (
                "unset DEEPSEEK_API_KEY\ncat /var/tmp/prompt.md | dsh --json",
                "prompt.md",
            ),
        ] {
            assert_eq!(
                detect_coding_agent_command(command),
                Some(CodingAgentKind::Dsh),
                "expected Dsh for: {command}"
            );
            let turn = parse_turn_cmd(CodingAgentKind::Dsh, "", command, "", None, true);
            assert_eq!(turn.prompt, None, "no raw shell syntax for: {command}");
            assert_eq!(
                turn.prompt_source.as_deref(),
                Some(expected_source),
                "expected basename for: {command}"
            );
        }

        // `/dev/null`, Windows `\\.\NUL`, non-stdin fds (`3<`), and unsafe
        // metacharacters never become a prompt source.
        for ignored in [
            "dsh --json < /dev/null",
            r"dsh --json < \\.\NUL",
            "dsh --json 3< /tmp/extra.cfg",
            "dsh --json < /tmp/bad$(whoami).md",
        ] {
            assert_eq!(
                extract_prompt_source_from_command(CodingAgentKind::Dsh, ignored),
                None,
                "expected None for: {ignored}"
            );
        }
    }

    #[test]
    fn agy_accepts_the_dangerously_skip_permissions_switch() {
        let command = concat!(
            "agy --resume conv-synthetic --dangerously-skip-permissions ",
            "-p \"summarize the render pipeline\" --output-format stream-json"
        );
        assert_eq!(
            extract_prompt_from_command(CodingAgentKind::Agy, command, None).as_deref(),
            Some("summarize the render pipeline")
        );
        assert_eq!(
            extract_session_id_from_command(CodingAgentKind::Agy, command).as_deref(),
            Some("conv-synthetic")
        );
        let file_command = "agy --conversation conv-synthetic --dangerously-skip-permissions -p \"$(cat $WS/task.txt)\"";
        assert_eq!(
            extract_prompt_source_from_command(CodingAgentKind::Agy, file_command).as_deref(),
            Some("task.txt")
        );
    }

    #[test]
    fn sanitize_turn_prompt_clears_unexpanded_shell_expressions_and_keeps_natural_text() {
        let mut turn = CodingConversationTurn {
            prompt: Some("$(cat $WS/brief.txt)".to_owned()),
            ..CodingConversationTurn::default()
        };
        assert!(sanitize_turn_prompt(
            CodingAgentKind::Agy,
            &mut turn,
            "agy --resume conv-1 --dangerously-skip-permissions -p \"$(cat $WS/brief.txt)\""
        ));
        assert_eq!(turn.prompt, None);
        assert_eq!(turn.prompt_source.as_deref(), Some("brief.txt"));

        let mut stdin_turn = CodingConversationTurn {
            prompt: Some("`cat /tmp/spec.md`".to_owned()),
            ..CodingConversationTurn::default()
        };
        assert!(sanitize_turn_prompt(
            CodingAgentKind::Dsh,
            &mut stdin_turn,
            "dsh --profile headless --json < /tmp/spec.md"
        ));
        assert_eq!(stdin_turn.prompt, None);
        assert_eq!(stdin_turn.prompt_source.as_deref(), Some("spec.md"));

        for (command, prompt) in [
            (
                "agy --resume conv-1 -p \"$(cat <<'EOF'\nReview the plan\nEOF\n)\"",
                "Review the plan",
            ),
            (
                "claude -p --output-format stream-json \"Explain $(cat x) in prose\"",
                "Explain $(cat x) in prose",
            ),
            ("dsh --json \"${PROMPT}\"", "Fix `fn main`"),
        ] {
            let mut turn = CodingConversationTurn {
                prompt: Some(prompt.to_owned()),
                prompt_source: Some("kept.md".to_owned()),
                ..CodingConversationTurn::default()
            };
            assert!(!sanitize_turn_prompt(
                detect_coding_agent_command(command).expect("a coding agent"),
                &mut turn,
                command
            ));
            assert_eq!(turn.prompt.as_deref(), Some(prompt));
            assert_eq!(turn.prompt_source.as_deref(), Some("kept.md"));
        }

        let mut blank = CodingConversationTurn {
            prompt: Some("  ".to_owned()),
            ..CodingConversationTurn::default()
        };
        assert!(sanitize_turn_prompt(
            CodingAgentKind::Claude,
            &mut blank,
            "claude -p --output-format stream-json"
        ));
        assert_eq!(blank.prompt, None);
        assert_eq!(blank.prompt_source, None);
    }

    #[test]
    fn command_redirects_output_recognizes_files_but_not_descriptor_duplication() {
        for command in [
            "agy --resume conv-1 -p \"task\" > /tmp/agy.log 2>&1",
            "dsh --json \"task\" >> out.log",
            "codex exec --json \"task\" >*.log 2>&1",
            "opencode run --format json --auto -s ses_1 \"task\" &> run.log",
            "opencode run --format json --auto -s ses_1 \"task\" &>> run.log",
            "claude -p --output-format stream-json \"task\" 1>out.log",
            "claude -p --output-format stream-json \"task\" 1>>out.log",
            "cd /repo && agy --resume conv-1 -p \"task\" > log 2>&1",
            "sh -c 'agy --resume conv-1 -p \"task\" > /tmp/agy.log'",
            "sh -c 'agy --resume conv-1 -p \"task\"' > /tmp/agy.log",
        ] {
            assert!(command_redirects_output(command), "{command}");
        }
        for command in [
            "agy --resume conv-1 -p \"task\"",
            "agy --resume conv-1 -p \"task\" 2>&1",
            "claude -p --output-format stream-json \"task\" 2>err.log",
            "claude -p --output-format stream-json \"task\" 2>>err.log",
            "claude -p --output-format stream-json \"task\" 2>err.log 2>&1",
            "dsh --json \"task\" < /tmp/task.txt",
            "claude -p \"the output > should stay in prose\"",
            "agy --resume conv-1 -p \"$(cat <<'EOF'\nwrite output > result.txt\nEOF\n)\"",
            "echo hi > /tmp/a && agy --resume conv-1 -p \"task\"",
            "agy --resume conv-1 -p \"task\" ; echo done > /tmp/a",
            "echo hi > /tmp/a",
            "sh -c 'echo hi > /tmp/a; agy --resume conv-1 -p \"task\"'",
            "sh -c 'echo prep' > /tmp/prep.log && agy --resume conv-1 -p \"task\"",
        ] {
            assert!(!command_redirects_output(command), "{command}");
        }
    }

    #[test]
    fn command_masks_exit_code_recognizes_trailing_shell_chains() {
        for command in [
            "agy --resume conv-1 -p \"task\" ; echo \"EXIT=$?\"",
            "agy --resume conv-1 -p \"task\"; echo EXIT=$?",
            "dsh --json \"task\" || true",
            "claude -p --output-format stream-json \"task\" | tee run.log",
            "codex exec --json \"task\" &",
            "sh -c 'agy --resume conv-1 -p \"task\"; printf \"%s\\n\" $?'",
            "agy --resume conv-1 -p \"task\"\necho done",
        ] {
            assert!(command_masks_exit_code(command), "{command}");
        }
        for command in [
            "agy --resume conv-1 -p \"task\"",
            "agy --resume conv-1 -p \"task\" 2>&1",
            "agy --resume conv-1 -p \"task\" > /tmp/agy.log 2>&1",
            "cd /repo && agy --resume conv-1 -p \"task\"",
            "agy --resume conv-1 -p \"task\" && echo done",
            "dsh --json \"use ; echo EXIT=$? inside the prompt\"",
            "agy --resume conv-1 -p \"$(cat <<'EOF'\ntask; echo EXIT=$?\nEOF\n)\"",
            "echo before; other --flag value",
        ] {
            assert!(!command_masks_exit_code(command), "{command}");
        }
    }
}
