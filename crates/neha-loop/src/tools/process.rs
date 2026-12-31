//! The managed process tools: the bounds a session start, read, and
//! write must fit, the schemas that state them, and the calls they
//! parse into.

use serde::Deserialize;
use serde_json::json;

use neha::computer::MAX_COMMAND_BYTES;
use neha::tool::{PROCESS_LIST, PROCESS_READ, PROCESS_START, PROCESS_STOP, PROCESS_WRITE};

use crate::model::ToolSpec;

use super::{EmptyArguments, MAX_PATH_BYTES, ShellTarget};

/// Every managed process tool, in the order they are offered.
pub const PROCESS_NAMES: &[&str] = &[
    PROCESS_START,
    PROCESS_READ,
    PROCESS_WRITE,
    PROCESS_STOP,
    PROCESS_LIST,
];
/// The longest one managed session start may wait for initial output, in milliseconds.
pub const MAX_PROCESS_START_WAIT_MS: u64 = 30_000;
/// The longest one managed session read may wait, in milliseconds.
pub const MAX_PROCESS_WAIT_MS: u64 = 300_000;
/// The longest one persistent background `process_read` may wait, in milliseconds.
///
/// Background processes outlive the Run and wake the Bot asynchronously via
/// `notify_on_exit` or `watch_idle_secs`, so reads stay short instead of
/// holding the conversation lane open.
pub const MAX_BACKGROUND_PROCESS_WAIT_MS: u64 = 15_000;
/// The most text one managed session write may deliver.
pub const MAX_PROCESS_INPUT_BYTES: usize = 16 * 1024;
/// The longest session id a managed process tool accepts.
pub const MAX_PROCESS_SESSION_BYTES: usize = 128;
/// The longest label a background process may carry, in characters.
pub const MAX_PROCESS_LABEL_CHARS: usize = 64;
/// The shortest silence a one-shot watch may wait for, in seconds.
pub const MIN_PROCESS_WATCH_IDLE_SECS: u32 = 5;
/// The longest silence a one-shot watch may wait for, in seconds.
pub const MAX_PROCESS_WATCH_IDLE_SECS: u32 = 300;
/// The shortest upper bound one-shot watch may carry, in seconds.
pub const MIN_PROCESS_WATCH_MAX_SECS: u32 = 10;
/// The longest upper bound one-shot watch may carry, in seconds.
pub const MAX_PROCESS_WATCH_MAX_SECS: u32 = 1_800;
/// The default upper bound of a one-shot watch, in seconds.
pub const DEFAULT_PROCESS_WATCH_MAX_SECS: u32 = 600;

/// Returns the managed process tool schemas.
///
/// The Model needs to tell these from `shell`: a managed session outlives its
/// answer, keeps running, and is read and steered later. The descriptions say
/// what the bounds are, so a refused call names a fix the Model can make.
pub(super) fn process_specs(shell: ShellTarget) -> Vec<ToolSpec> {
    let start_description = match shell {
        ShellTarget::Posix => {
            "Start a process; ends with Run unless background. Pass cwd instead of cd; keep \
             command foreground (no &/nohup, wrapper, or log redirect; exiting ends its tree) and \
             stream stdout/stderr. With background + notify_on_exit, reply briefly and end your turn."
        }
        ShellTarget::PowerShell => {
            "Start a PowerShell process; ends with Run unless background. Pass cwd instead of cd; \
             keep command foreground (no backgrounding, wrapper, or log redirect; exiting ends its \
             tree) and stream stdout/stderr. With background + notify_on_exit, reply briefly and \
             end your turn."
        }
        ShellTarget::Mixed => {
            "Start a process in target shell; ends with Run unless background. Pass cwd instead \
             of cd; keep command foreground (no &/nohup, wrapper, or log redirect; exiting ends its \
             tree) and stream stdout/stderr. With background + notify_on_exit, reply briefly and \
             end your turn."
        }
    };
    let start_command_description = match shell {
        ShellTarget::Posix => "Command.",
        ShellTarget::PowerShell => "PowerShell command.",
        ShellTarget::Mixed => "Shell command.",
    };
    vec![
        ToolSpec {
            name: PROCESS_START.to_owned(),
            description: start_description.to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "label": {
                        "type": "string",
                        "description": "Provide this first as a brief plain-language phrase in the user's current language describing the task (before command). Shown live on the user's progress bar, process list, and approval cards; never include a raw command or secret."
                    },
                    "command": {"type": "string", "description": start_command_description},
                    "cwd": {"type": "string", "description": "Working dir."},
                    "pty": {
                        "type": "boolean",
                        "description": "Use PTY."
                    },
                    "wait_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_START_WAIT_MS,
                        "description": "Wait ms. Default 1000."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Outlive this Run."
                    },
                    "notify_on_exit": {
                        "type": "boolean",
                        "description": "Wake on exit. Default true."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": MIN_PROCESS_WATCH_IDLE_SECS,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Wake after silence."
                    },
                    "watch_max_secs": {
                        "type": "integer",
                        "minimum": MIN_PROCESS_WATCH_MAX_SECS,
                        "maximum": MAX_PROCESS_WATCH_MAX_SECS,
                        "description": "Max silence. Default 600."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_READ.to_owned(),
            description: format!(
                "Read (up to {} ms; background <= {} ms, no wait_for_exit); `screen` \
                 renders terminal.",
                MAX_PROCESS_WAIT_MS, MAX_BACKGROUND_PROCESS_WAIT_MS
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session id."},
                    "stdout_cursor": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Cursor from prior read; omit to continue."
                    },
                    "stderr_cursor": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Cursor from prior read; omit to continue."
                    },
                    "wait_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WAIT_MS,
                        "description": "Max wait ms. Default 1000."
                    },
                    "wait_for_exit": {
                        "type": "boolean",
                        "description": "Wait for exit."
                    },
                    "view": {
                        "type": "string",
                        "enum": ["stream", "screen", "conversation"],
                        "description": "`screen` terminal; `conversation` reads the agent's turn."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Silence wake; 0 cancels."
                    }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_WRITE.to_owned(),
            description: "Write text or signal (interrupt = Ctrl-C, eof closes input).".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session id."},
                    "input": {
                        "type": "string",
                        "maxLength": MAX_PROCESS_INPUT_BYTES,
                        "description": "Text."
                    },
                    "signal": {
                        "type": "string",
                        "enum": ["interrupt", "eof"],
                        "description": "Signal."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Silence wake; 0 cancels."
                    }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_STOP.to_owned(),
            description: "Stop a session and its tree.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session id."}
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_LIST.to_owned(),
            description: "List Run and background sessions, plus background process capacity."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ]
}

/// Parses the arguments of a `process_start` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessStartArguments {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    pty: bool,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    background: Option<bool>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    notify_on_exit: Option<bool>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
    #[serde(default)]
    watch_max_secs: Option<u32>,
}

/// Parses the arguments of a `process_read` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessReadArguments {
    session_id: String,
    #[serde(default)]
    stdout_cursor: Option<u64>,
    #[serde(default)]
    stderr_cursor: Option<u64>,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    wait_for_exit: bool,
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
}

/// Parses the arguments of a `process_write` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessWriteArguments {
    session_id: String,
    #[serde(default)]
    input: Option<String>,
    #[serde(default)]
    signal: Option<neha::computer::ProcessSignal>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
}

/// Parses the arguments of a `process_stop` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessStopArguments {
    session_id: String,
}

/// Turns one managed process tool's arguments into the call it asks for.
///
/// Bounds are checked here, on the step that made the call, so a malformed
/// request never reaches a Computer: a wait over the cap is clamped to it, and
/// a write either delivers text or one signal.
pub(super) fn process_call(
    name: &str,
    arguments: &str,
) -> Result<neha::computer::ProcessCall, String> {
    let session = |session_id: String| check_process_session(&session_id);
    match name {
        PROCESS_START => {
            let arguments: ProcessStartArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.command.trim().is_empty() {
                return Err("process_start needs a command".to_owned());
            }
            if arguments.command.len() > MAX_COMMAND_BYTES {
                return Err(format!(
                    "the command is larger than {MAX_COMMAND_BYTES} bytes"
                ));
            }
            let cwd = match arguments.cwd {
                Some(cwd) => {
                    if cwd.trim().is_empty() {
                        return Err("process_start cwd must not be empty".to_owned());
                    }
                    if cwd.len() > MAX_PATH_BYTES {
                        return Err(format!("cwd is larger than {MAX_PATH_BYTES} bytes"));
                    }
                    if cwd.contains('\0') {
                        return Err("cwd must not contain NUL bytes".to_owned());
                    }
                    Some(cwd)
                }
                None => None,
            };
            let label = clean_process_label(arguments.label);
            let wants_background_hook = arguments.watch_idle_secs.is_some()
                || arguments.watch_max_secs.is_some()
                || arguments.notify_on_exit == Some(true);
            // A watch or an exit notice belongs to a background session. When
            // the caller omitted `background`, infer `true` instead of forcing
            // a retry; an explicit `background: false` contradiction still
            // fails clearly.
            let background = match arguments.background {
                Some(false) if wants_background_hook => {
                    return Err(
                        "a silence watch or notify_on_exit belongs to a background process_start; set background to true or drop them"
                            .to_owned(),
                    );
                }
                Some(explicit) => explicit,
                None => wants_background_hook,
            };
            // Zero disarms an armed watch on a read or a write; a start has
            // none, so the schema's lower bound is enforced rather than
            // clamped into a watch the caller did not ask for.
            let watch = arguments
                .watch_idle_secs
                .map(process_start_watch_idle)
                .transpose()?;
            let watch_max = match (watch, arguments.watch_max_secs) {
                (Some(_), Some(secs)) => {
                    Some(secs.clamp(MIN_PROCESS_WATCH_MAX_SECS, MAX_PROCESS_WATCH_MAX_SECS))
                }
                (Some(_), None) => Some(DEFAULT_PROCESS_WATCH_MAX_SECS),
                // An upper bound without a window would silently do nothing.
                (None, Some(_)) => {
                    return Err("process_start watch_max_secs needs watch_idle_secs".to_owned());
                }
                (None, None) => None,
            };
            Ok(neha::computer::ProcessCall::Start {
                command: arguments.command,
                cwd,
                pty: arguments.pty,
                wait_ms: arguments
                    .wait_ms
                    .unwrap_or(1_000)
                    .min(MAX_PROCESS_START_WAIT_MS),
                background,
                label,
                notify_on_exit: background && arguments.notify_on_exit.unwrap_or(true),
                watch_idle_secs: watch,
                watch_max_secs: watch_max,
            })
        }
        PROCESS_READ => {
            let arguments: ProcessReadArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            let view = parse_process_read_view(arguments.view.as_deref())?;
            if view != neha::computer::ProcessReadView::Stream
                && (arguments.stdout_cursor.unwrap_or(0) != 0
                    || arguments.stderr_cursor.unwrap_or(0) != 0
                    || arguments.wait_for_exit)
            {
                let view_name = if view == neha::computer::ProcessReadView::Conversation {
                    "conversation"
                } else {
                    "screen"
                };
                return Err(format!(
                    "process_read with view `{view_name}` names no cursors and does not wait for exit; \
                     use the stream view to read output by cursor"
                ));
            }
            let watch = arguments.watch_idle_secs.map(process_watch_idle);
            Ok(neha::computer::ProcessCall::Read {
                session: arguments.session_id,
                stdout_cursor: arguments.stdout_cursor,
                stderr_cursor: arguments.stderr_cursor,
                wait_ms: arguments
                    .wait_ms
                    .unwrap_or(if watch.is_some() { 0 } else { 1_000 })
                    .min(MAX_PROCESS_WAIT_MS),
                wait_for_exit: arguments.wait_for_exit,
                view,
                watch_idle_secs: watch,
                watch_max_secs: None,
            })
        }
        PROCESS_WRITE => {
            let arguments: ProcessWriteArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            // Zero disarms a watch; any positive request is held to the same
            // window a start can arm, so a re-arm never quietly widens it.
            let watch = arguments.watch_idle_secs.map(process_watch_idle);
            match (arguments.input, arguments.signal) {
                (Some(input), None) => {
                    if input.len() > MAX_PROCESS_INPUT_BYTES {
                        return Err(format!(
                            "one process_write delivers at most {MAX_PROCESS_INPUT_BYTES} bytes"
                        ));
                    }
                    Ok(neha::computer::ProcessCall::Write {
                        session: arguments.session_id,
                        input: Some(input),
                        signal: None,
                        watch_idle_secs: watch,
                        watch_max_secs: None,
                    })
                }
                (None, Some(signal)) => Ok(neha::computer::ProcessCall::Write {
                    session: arguments.session_id,
                    input: None,
                    signal: Some(signal),
                    watch_idle_secs: watch,
                    watch_max_secs: None,
                }),
                _ => Err(
                    "process_write delivers either `input` or one `signal`, not both or neither"
                        .to_owned(),
                ),
            }
        }
        PROCESS_STOP => {
            let arguments: ProcessStopArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            Ok(neha::computer::ProcessCall::Stop {
                session: arguments.session_id,
            })
        }
        PROCESS_LIST => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(neha::computer::ProcessCall::List)
        }
        _ => Err(format!("{name} is not a managed process tool")),
    }
}

/// Holds one requested watch window to its allowed range.
///
/// Zero is the explicit disarm on a read or a write, so it passes through;
/// every positive value is clamped into the one window a start can arm, which
/// keeps a re-arm from quietly widening what the tool documents.
fn process_watch_idle(secs: u32) -> u32 {
    if secs == 0 {
        0
    } else {
        secs.clamp(MIN_PROCESS_WATCH_IDLE_SECS, MAX_PROCESS_WATCH_IDLE_SECS)
    }
}

/// Holds one start's watch window to the schema's exact bounds.
///
/// A start arms the first watch rather than replacing one, so `0` has no
/// meaning to spend here: the tool refuses it instead of quietly starting a
/// process with no watch the caller asked for.
fn process_start_watch_idle(secs: u32) -> Result<u32, String> {
    if (MIN_PROCESS_WATCH_IDLE_SECS..=MAX_PROCESS_WATCH_IDLE_SECS).contains(&secs) {
        Ok(secs)
    } else {
        Err(format!(
            "process_start watch_idle_secs is {MIN_PROCESS_WATCH_IDLE_SECS}..={MAX_PROCESS_WATCH_IDLE_SECS}, not {secs}"
        ))
    }
}

fn parse_process_read_view(view: Option<&str>) -> Result<neha::computer::ProcessReadView, String> {
    match view.map(str::trim) {
        None | Some("" | "stream") => Ok(neha::computer::ProcessReadView::Stream),
        Some("screen") => Ok(neha::computer::ProcessReadView::Screen),
        Some("conversation") => Ok(neha::computer::ProcessReadView::Conversation),
        Some(other) => Err(format!(
            "process_read view is `stream`, `screen`, or `conversation`, not `{other}`"
        )),
    }
}

/// Cleans the label a background process shows the User.
///
/// A label is display text, so control and bidi formatting characters are
/// removed instead of escaped: a String may not smuggle a direction change
/// into the User's process list. An empty result means "no label", and the
/// Space falls back to the command summary.
fn clean_process_label(label: Option<String>) -> Option<String> {
    let label = label?;
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
        .take(MAX_PROCESS_LABEL_CHARS)
        .collect();
    Some(cleaned).filter(|cleaned| !cleaned.is_empty())
}

/// Refuses a session id a Computer could not name.
fn check_process_session(session: &str) -> Result<(), String> {
    if session.trim().is_empty() {
        return Err("the call names no session".to_owned());
    }
    if session.len() > MAX_PROCESS_SESSION_BYTES {
        return Err(format!(
            "a session id is at most {MAX_PROCESS_SESSION_BYTES} bytes"
        ));
    }
    Ok(())
}
