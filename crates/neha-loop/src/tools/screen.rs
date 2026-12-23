//! The screen tools: the ordered action batch one `screen_act` call
//! runs, its bounded schema, and the steps each action parses into.

use serde::Deserialize;
use serde_json::json;

use neha::computer::{Pointer, ScreenCommand, ScrollDirection};
use neha::tool::{SCREEN_ACT, SCREENSHOT};

use crate::model::ToolSpec;

use super::{MAX_TYPE_CHARS, MAX_WAIT_MS, summary_schema};

/// The most actions one `screen_act` call runs.
pub(super) const MAX_SCREEN_ACTIONS: usize = 24;

/// The most wheel steps one `screen_act` scroll action makes.
///
/// Matches the driver's own cap, so the bound the Model reads is the bound
/// the Computer applies.
const MAX_SCROLL_AMOUNT: u32 = 10;

/// The longest a `key` tool call's chord may be, in bytes.
const MAX_KEY_CHARS: usize = 64;

/// Returns the screen tools, which a run offers when its Bot may work its
/// screen.
///
/// A screenshot is the picture the Model reads. `screen_act` runs an ordered
/// batch of pointer, keyboard, and wait actions in one Action, and takes a
/// fresh picture at its end unless the call asks it not to. A click, a move,
/// or a drag names a coordinate in the picture the last screenshot returned,
/// because that is the picture the Model saw. The Computer maps it back to the
/// display's pixels.
#[must_use]
pub fn screen_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: SCREENSHOT.to_owned(),
            description: "Take a picture of the Bot's screen. The picture is this tool's result, \
                          and every click or move names a coordinate in it."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SCREEN_ACT.to_owned(),
            description: "Run one or more screen actions in order. Coordinates refer to the last \
                          screenshot's picture. Returns a fresh screenshot after the last action \
                          unless observe is false."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "summary": summary_schema(),
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_SCREEN_ACTIONS,
                        "description": "Ordered screen actions to run in sequence. Batch predictable steps (e.g. click, type, key); stop before anything you must inspect.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {
                                    "type": "string",
                                    "enum": [
                                        "left_click", "double_click", "triple_click", "right_click",
                                        "mouse_move", "left_click_drag", "left_mouse_down",
                                        "left_mouse_up", "type", "type_secret", "key", "scroll",
                                        "cursor_position", "wait"
                                    ]
                                },
                                "x": {"type": "integer", "minimum": 0},
                                "y": {"type": "integer", "minimum": 0},
                                "start_x": {"type": "integer", "minimum": 0},
                                "start_y": {"type": "integer", "minimum": 0},
                                "end_x": {"type": "integer", "minimum": 0},
                                "end_y": {"type": "integer", "minimum": 0},
                                "text": {"type": "string", "maxLength": MAX_TYPE_CHARS},
                                "entry": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_NAME_BYTES,
                                    "description": "Vault entry name for `type_secret`."
                                },
                                "field": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_FIELD_KEY_BYTES,
                                    "description": "Optional secret field key for `type_secret`; defaults to the entry's sole secret field."
                                },
                                "keys": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_KEY_CHARS
                                },
                                "direction": {
                                    "type": "string",
                                    "enum": ["up", "down", "left", "right"],
                                    "description": "The wheel direction. A Hosted screen scrolls vertically and horizontally."
                                },
                                "amount": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": MAX_SCROLL_AMOUNT
                                },
                                "ms": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": MAX_WAIT_MS
                                }
                            },
                            "required": ["kind"],
                            "additionalProperties": false
                        }
                    },
                    "observe": {
                        "type": "boolean",
                        "description": "Capture and return a fresh screenshot after the last action (default true)."
                    }
                },
                "required": ["actions"],
                "additionalProperties": false
            }),
        },
    ]
}

/// One step inside a `screen_act` batch.
///
/// Ordinary actions map straight to a [`ScreenCommand`]; `TypeSecret` names a
/// Vault entry and optional field key so the Space resolves and types the
/// unsealed secret without ever recording plaintext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenStep {
    /// A plain screen command.
    Command(ScreenCommand),
    /// Blindly type one secret field of a permitted Vault entry.
    TypeSecret {
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
}

impl ScreenStep {
    /// Whether this step sends keyboard or pointer input.
    #[must_use]
    pub fn is_input(&self) -> bool {
        match self {
            Self::Command(command) => command.is_input(),
            Self::TypeSecret { .. } => true,
        }
    }
}

/// The screen actions one `screen_act` call runs, in order.
///
/// The Space runs them one at a time against the Bot's screen and records the
/// whole batch as one Action. A batch that asks for a trailing picture leaves
/// one screenshot to run after the last action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenBatch {
    /// The actions, in the order the Model wrote them.
    pub commands: Vec<ScreenStep>,
    /// Whether the Space takes a fresh picture after the last action.
    pub observe: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenActArguments {
    actions: Vec<serde_json::Value>,
    observe: Option<bool>,
    /// Optional live-progress intent phrase; accepted and dropped before the
    /// batch reaches the Space.
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenActionArguments {
    kind: ScreenKind,
    x: Option<u32>,
    y: Option<u32>,
    start_x: Option<u32>,
    start_y: Option<u32>,
    end_x: Option<u32>,
    end_y: Option<u32>,
    text: Option<String>,
    entry: Option<String>,
    field: Option<String>,
    keys: Option<String>,
    direction: Option<ScrollDirection>,
    amount: Option<u32>,
    ms: Option<u64>,
}

/// One kind of action a `screen_act` batch runs.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScreenKind {
    LeftClick,
    DoubleClick,
    TripleClick,
    RightClick,
    MouseMove,
    LeftClickDrag,
    LeftMouseDown,
    LeftMouseUp,
    Type,
    TypeSecret,
    Key,
    Scroll,
    CursorPosition,
    Wait,
}

impl ScreenKind {
    /// The kind's wire name, as the schema and a refusal spell it.
    fn name(self) -> &'static str {
        match self {
            Self::LeftClick => "left_click",
            Self::DoubleClick => "double_click",
            Self::TripleClick => "triple_click",
            Self::RightClick => "right_click",
            Self::MouseMove => "mouse_move",
            Self::LeftClickDrag => "left_click_drag",
            Self::LeftMouseDown => "left_mouse_down",
            Self::LeftMouseUp => "left_mouse_up",
            Self::Type => "type",
            Self::TypeSecret => "type_secret",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::CursorPosition => "cursor_position",
            Self::Wait => "wait",
        }
    }
}

/// Parses one `screen_act` call into the actions it runs in order.
///
/// Every action names its kind, and the fields that kind needs are checked
/// here: a refusal names the `actions[i]` entry the Model must fix.
pub(super) fn screen_batch(arguments: &str) -> Result<ScreenBatch, String> {
    let arguments: ScreenActArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // `summary` only describes the call for live progress.
    let _ = arguments.summary;
    let total = arguments.actions.len();
    if total == 0 {
        return Err("a screen_act call needs at least one action".to_owned());
    }
    if total > MAX_SCREEN_ACTIONS {
        return Err(format!(
            "a screen_act call runs at most {MAX_SCREEN_ACTIONS} actions, not {total}"
        ));
    }
    let mut commands = Vec::with_capacity(total);
    for (index, action) in arguments.actions.iter().enumerate() {
        let action: ScreenActionArguments = serde_json::from_value(action.clone())
            .map_err(|error| format!("actions[{index}]: {error}"))?;
        commands.push(screen_step(index, action)?);
    }

    Ok(ScreenBatch {
        commands,
        observe: arguments.observe.unwrap_or(true),
    })
}

/// Turns one action of a `screen_act` batch into the step it runs.
fn screen_step(index: usize, action: ScreenActionArguments) -> Result<ScreenStep, String> {
    let ScreenActionArguments {
        kind,
        x,
        y,
        start_x,
        start_y,
        end_x,
        end_y,
        text,
        entry,
        field,
        keys,
        direction,
        amount,
        ms,
    } = action;
    let name = kind.name();
    if matches!(kind, ScreenKind::TypeSecret) {
        let Some(entry) = entry else {
            return Err(format!("actions[{index}]: kind {name:?} needs entry"));
        };
        if entry.trim().is_empty() || entry.len() > neha::vault::MAX_NAME_BYTES {
            return Err(format!("actions[{index}]: invalid entry"));
        }
        if let Some(field) = &field
            && (field.trim().is_empty() || field.len() > neha::vault::MAX_FIELD_KEY_BYTES)
        {
            return Err(format!("actions[{index}]: invalid field"));
        }
        return Ok(ScreenStep::TypeSecret { entry, field });
    }
    let command = match kind {
        ScreenKind::LeftClick
        | ScreenKind::DoubleClick
        | ScreenKind::TripleClick
        | ScreenKind::RightClick
        | ScreenKind::MouseMove
        | ScreenKind::LeftMouseDown => {
            let (Some(x), Some(y)) = (x, y) else {
                return Err(format!("actions[{index}]: kind {name:?} needs x and y"));
            };
            ScreenCommand::Pointer {
                pointer: match kind {
                    ScreenKind::LeftClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 1,
                    },
                    ScreenKind::DoubleClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 2,
                    },
                    ScreenKind::TripleClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 3,
                    },
                    ScreenKind::RightClick => Pointer::Click {
                        x,
                        y,
                        button: 3,
                        count: 1,
                    },
                    ScreenKind::MouseMove => Pointer::Move { x, y },
                    _ => Pointer::Press { x, y, button: 1 },
                },
            }
        }
        ScreenKind::LeftClickDrag => {
            let (Some(start_x), Some(start_y), Some(end_x), Some(end_y)) =
                (start_x, start_y, end_x, end_y)
            else {
                return Err(format!(
                    "actions[{index}]: kind {name:?} needs start_x, start_y, end_x, and end_y"
                ));
            };
            ScreenCommand::Pointer {
                pointer: Pointer::Drag {
                    from: (start_x, start_y),
                    to: (end_x, end_y),
                },
            }
        }
        ScreenKind::LeftMouseUp => ScreenCommand::Pointer {
            pointer: Pointer::Release { button: 1 },
        },
        ScreenKind::Type => {
            let Some(text) = text else {
                return Err(format!("actions[{index}]: kind {name:?} needs text"));
            };
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!(
                    "actions[{index}]: the text is longer than {MAX_TYPE_CHARS} characters"
                ));
            }
            ScreenCommand::Type { text }
        }
        ScreenKind::Key => {
            let Some(keys) = keys else {
                return Err(format!("actions[{index}]: kind {name:?} needs keys"));
            };
            if keys.trim().is_empty() {
                return Err(format!("actions[{index}]: the key chord is empty"));
            }
            if keys.len() > MAX_KEY_CHARS {
                return Err(format!(
                    "actions[{index}]: the chord is longer than {MAX_KEY_CHARS} bytes"
                ));
            }
            ScreenCommand::Key { keys }
        }
        ScreenKind::Scroll => {
            let (Some(x), Some(y)) = (x, y) else {
                return Err(format!("actions[{index}]: kind {name:?} needs x and y"));
            };
            let Some(direction) = direction else {
                return Err(format!("actions[{index}]: kind {name:?} needs direction"));
            };
            let amount = amount.unwrap_or(1);
            if !(1..=MAX_SCROLL_AMOUNT).contains(&amount) {
                return Err(format!(
                    "actions[{index}]: the amount is between 1 and {MAX_SCROLL_AMOUNT}"
                ));
            }
            let (delta, dx) = match direction {
                ScrollDirection::Down => (amount as i32, 0),
                ScrollDirection::Up => (-(amount as i32), 0),
                ScrollDirection::Right => (0, amount as i32),
                ScrollDirection::Left => (0, -(amount as i32)),
            };
            ScreenCommand::Pointer {
                pointer: Pointer::Scroll { x, y, delta, dx },
            }
        }
        ScreenKind::CursorPosition => ScreenCommand::CursorPosition,
        ScreenKind::TypeSecret => unreachable!("handled before command match"),
        ScreenKind::Wait => {
            let Some(ms) = ms else {
                return Err(format!("actions[{index}]: kind {name:?} needs ms"));
            };
            if ms == 0 || ms > MAX_WAIT_MS {
                return Err(format!(
                    "actions[{index}]: the wait is between 1 and {MAX_WAIT_MS} ms"
                ));
            }
            ScreenCommand::Wait { ms }
        }
    };

    Ok(ScreenStep::Command(command))
}
