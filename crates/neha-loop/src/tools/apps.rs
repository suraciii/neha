//! The Local Computer's application-control tools:
//! `app_windows`, `app_observe`, and `app_act`.

use super::{Action, AppBatch, AppStep, MAX_TYPE_CHARS, ScreenCommand, SpaceCall, ToolSpec};
use neha::computer::{AppAction, AppModifier, AppMouseButton, AppSelectionType, ScrollDirection};
use neha::tool::{APP_ACT, APP_OBSERVE, APP_TYPE_SECRET, APP_WINDOWS};
use serde_json::{Map, Value, json};

/// These names are a distinct consent family from Hosted pointer input.
pub use neha::tool::APP_NAMES as NAMES;

/// The seven application tools a daemon older than channel version 22 still
/// understands. The Space offers these instead of the new three so an upgraded
/// Space keeps an un-upgraded Local Computer's application control working.
pub const LEGACY_NAMES: [&str; 7] = [
    APP_WINDOWS,
    "app_snapshot",
    "app_click",
    "app_type",
    APP_TYPE_SECRET,
    "app_set_value",
    "app_scroll",
];

/// The most actions one `app_act` call runs.
pub const MAX_APP_ACTIONS: usize = 24;
/// The longest app/window reference one call names.
const MAX_REF_BYTES: usize = 512;
/// The longest window id one call names.
const MAX_WINDOW_BYTES: usize = 128;
/// The longest fuzzy query one call names.
const MAX_QUERY_CHARS: usize = 200;
/// The largest element traversal limit an observation may request.
const MAX_OBSERVE_ELEMENTS: u32 = 5000;
/// The largest coordinate or millisecond wait in one action.
const MAX_COORDINATE: u32 = 1_000_000;
/// The longest `wait` action waits.
const MAX_WAIT_MS: u64 = 25_000;
/// The largest serialized `perform_action` argument.
const MAX_ACTION_ARGUMENT_BYTES: usize = 4096;

fn string(max_length: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max_length})
}

fn nonempty_text() -> Value {
    json!({"type":"string","maxLength":MAX_TYPE_CHARS})
}

fn modifiers_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": 8,
        "items": {
            "type": "string",
            "enum": ["command", "control", "ctrl", "option", "alt", "shift", "win", "fn"]
        }
    })
}

pub(super) fn specs() -> Vec<ToolSpec> {
    let action_properties = json!({
        "kind": {
            "type": "string",
            "enum": [
                "click", "double_click", "right_click", "hover", "drag", "scroll", "type",
                "type_secret", "set_value", "select_text", "key", "paste", "invoke",
                "perform_action", "show", "activate", "wait"
            ]
        },
        "target": string(MAX_REF_BYTES),
        "x": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "y": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "relative": {"type": "boolean"},
        "button": {"type": "string", "enum": ["left", "right", "middle"]},
        "count": {"type": "integer", "minimum": 1, "maximum": 2},
        "modifiers": modifiers_schema(),
        "from_x": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "from_y": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "to_x": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "to_y": {"type": "integer", "minimum": 0, "maximum": MAX_COORDINATE},
        "delta_x": {"type": "integer", "minimum": -10, "maximum": 10},
        "delta_y": {"type": "integer", "minimum": -10, "maximum": 10},
        "text": nonempty_text(),
        "prefix": {"type": "string", "maxLength": MAX_TYPE_CHARS},
        "suffix": {"type": "string", "maxLength": MAX_TYPE_CHARS},
        "selection_type": {"type": "string", "enum": ["text", "cursor_before", "cursor_after"]},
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
        "value": {"type": "string", "maxLength": MAX_TYPE_CHARS},
        "key": {"type": "string", "minLength": 1, "maxLength": 64},
        "action": {"type": "string", "minLength": 1, "maxLength": 128},
        "argument": {},
        "ms": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_MS}
    });
    let actions = json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_APP_ACTIONS,
        "items": {
            "type": "object",
            "properties": action_properties,
            "required": ["kind"],
            "additionalProperties": false
        }
    });
    let observe_parameters = json!({
        "type": "object",
        "properties": {
            "app": string(MAX_REF_BYTES),
            "window": string(MAX_WINDOW_BYTES),
            "query": string(MAX_QUERY_CHARS),
            "show_diff": {"type": "boolean"},
            "include_menus": {"type": "boolean"},
            "screenshot": {"type": "boolean"},
            "max_elements": {"type": "integer", "minimum": 1, "maximum": MAX_OBSERVE_ELEMENTS}
        },
        "additionalProperties": false
    });
    let windows_parameters = json!({
        "type": "object",
        "properties": {
            "query": string(MAX_QUERY_CHARS),
        },
        "additionalProperties": false
    });
    let act_parameters = json!({
        "type": "object",
        "properties": {
            "app": string(MAX_REF_BYTES),
            "window": string(MAX_WINDOW_BYTES),
            "observe": {"type": "boolean"},
            "actions": actions
        },
        "required": ["actions"],
        "additionalProperties": false
    });
    vec![
        ToolSpec {
            name: APP_WINDOWS.to_owned(),
            description: "List application windows available on the owner's Local Computer as JSON records with app, window_id, title, app name, bundle id, pid, visibility, and bounds. Pass the returned app and window to app_observe and app_act. Optional query filters by app, window, title, pid, or bundle id.".to_owned(),
            parameters: windows_parameters,
        },
        ToolSpec {
            name: APP_OBSERVE.to_owned(),
            description: "Observe one application or window through its accessibility tree. Pass app and/or window from app_windows. Element refs look like @obs-1:e5 and stay valid until the next app_observe for that app/window. Use query to keep matching lines with ancestor context, show_diff for changes since the previous observation, include_menus for menu items, and screenshot: true to attach a single-window JPEG of the same call (pixels in that image are absolute coordinates; relative coordinates use 0-999). Read the computer-use guide before acting.".to_owned(),
            parameters: observe_parameters,
        },
        ToolSpec {
            name: APP_ACT.to_owned(),
            description: "Run 1 to 24 accessibility or input actions in order on a Local application. Stops at the first failure and reports how many actions completed. Pass app/window from app_windows; element actions name an @obs-N:e<id> target from app_observe. Set observe: true to return fresh app_observe text after every action succeeds. Prefer element actions over coordinates; absolute pixel coordinates need the latest app_observe screenshot, while relative: true maps 0-999 to the window. Read the computer-use guide for disruption levels and error recovery.".to_owned(),
            parameters: act_parameters,
        },
    ]
}

/// The schemas offered when the connected Local Computer speaks a channel
/// older than `APP_OBSERVE_VERSION`.
///
/// These are the pre-version-22 shapes verbatim: the old daemon has no
/// `app_observe`/`app_act`, and its `app_windows` takes neither a query nor
/// any other field. Offering the new names to it would either be refused or
/// turn into an unknown command.
pub(super) fn legacy_specs() -> Vec<ToolSpec> {
    let string = || json!({"type":"string","minLength":1,"maxLength":512});
    let text = || json!({"type":"string","maxLength":MAX_TYPE_CHARS});
    let entry = || json!({"type":"string","minLength":1,"maxLength":neha::vault::MAX_NAME_BYTES});
    let field =
        || json!({"type":"string","minLength":1,"maxLength":neha::vault::MAX_FIELD_KEY_BYTES});
    [
        (
            LEGACY_NAMES[0],
            "List application windows available on the owner's Local Computer.",
            json!({}),
            vec![],
        ),
        (
            LEGACY_NAMES[1],
            "Read one window ID from app_windows. Use the qualified refs in this accessibility tree for subsequent actions.",
            json!({"window":string()}),
            vec!["window"],
        ),
        (
            LEGACY_NAMES[2],
            "Click a control from your latest app_snapshot without moving the pointer.",
            json!({"target":string()}),
            vec!["target"],
        ),
        (
            LEGACY_NAMES[3],
            "Type text into a control from your latest app_snapshot.",
            json!({"target":string(),"text":text()}),
            vec!["target", "text"],
        ),
        (
            LEGACY_NAMES[4],
            "Blindly type a Vault secret field into a control from your latest app_snapshot without reading the secret value.",
            json!({"target":string(),"entry":entry(),"field":field()}),
            vec!["target", "entry"],
        ),
        (
            LEGACY_NAMES[5],
            "Replace the value of a control from your latest app_snapshot.",
            json!({"target":string(),"value":text()}),
            vec!["target", "value"],
        ),
        (
            LEGACY_NAMES[6],
            "Scroll a control from your latest app_snapshot. Some platforms cannot scroll in the background.",
            json!({"target":string(),"direction":{"type":"string","enum":["up","down","left","right"]},"amount":{"type":"integer","minimum":1,"maximum":10}}),
            vec!["target", "direction", "amount"],
        ),
    ]
    .into_iter()
    .map(|(name, description, properties, required)| ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }),
    })
    .collect()
}

fn arguments_map(arguments: &str) -> Result<Map<String, Value>, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("arguments must be a JSON object".to_owned()),
    }
}

fn check_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = map.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unexpected field {key:?}"));
    }
    Ok(())
}

fn take_ref(map: &mut Map<String, Value>, key: &str, max: usize) -> Result<Option<String>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text))
            if !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control) =>
        {
            Ok(Some(text))
        }
        Some(_) => Err(format!("invalid {key}")),
    }
}

fn take_query(map: &mut Map<String, Value>) -> Result<Option<String>, String> {
    match map.remove("query") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > MAX_QUERY_CHARS
                || trimmed.contains('\0')
            {
                return Err(format!(
                    "query must be 1 to {MAX_QUERY_CHARS} characters of visible text"
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
        Some(_) => Err("query must be a string".to_owned()),
    }
}

fn take_bool(map: &mut Map<String, Value>, key: &str) -> Result<bool, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(value),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn take_u32(map: &mut Map<String, Value>, key: &str) -> Result<Option<u32>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} must be a non-negative integer")),
        Some(_) => Err(format!("{key} must be a non-negative integer")),
    }
}

fn take_u64(map: &mut Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a non-negative integer")),
        Some(_) => Err(format!("{key} must be a non-negative integer")),
    }
}

fn take_i32(map: &mut Map<String, Value>, key: &str) -> Result<Option<i32>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

fn take_text(
    map: &mut Map<String, Value>,
    key: &str,
    allow_empty: bool,
) -> Result<Option<String>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            if (!allow_empty && text.is_empty()) || text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!(
                    "{key} must be at most {MAX_TYPE_CHARS} characters and not empty"
                ));
            }
            Ok(Some(text))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn parse_modifiers(map: &mut Map<String, Value>) -> Result<Vec<AppModifier>, String> {
    match map.remove("modifiers") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > 8 {
                return Err("at most 8 modifiers are accepted".to_owned());
            }
            items
                .iter()
                .map(|item| match item.as_str() {
                    Some("command") => Ok(AppModifier::Command),
                    Some("control") => Ok(AppModifier::Control),
                    Some("ctrl") => Ok(AppModifier::Ctrl),
                    Some("option") => Ok(AppModifier::Option),
                    Some("alt") => Ok(AppModifier::Alt),
                    Some("shift") => Ok(AppModifier::Shift),
                    Some("win") => Ok(AppModifier::Win),
                    Some("fn") => Ok(AppModifier::Fn),
                    _ => Err(
                        "a modifier must be command, control, ctrl, option, alt, shift, win, or fn"
                            .to_owned(),
                    ),
                })
                .collect()
        }
        Some(_) => Err("modifiers must be an array".to_owned()),
    }
}

fn parse_button(map: &mut Map<String, Value>) -> Result<Option<AppMouseButton>, String> {
    match map.remove("button") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(button)) => match button.as_str() {
            "left" => Ok(Some(AppMouseButton::Left)),
            "right" => Ok(Some(AppMouseButton::Right)),
            "middle" => Ok(Some(AppMouseButton::Middle)),
            _ => Err("button must be left, right, or middle".to_owned()),
        },
        Some(_) => Err("button must be left, right, or middle".to_owned()),
    }
}

fn parse_count(map: &mut Map<String, Value>) -> Result<Option<u8>, String> {
    match map.remove("count") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(value @ 1..=2) => Ok(Some(value as u8)),
            _ => Err("count must be 1 or 2".to_owned()),
        },
        Some(_) => Err("count must be 1 or 2".to_owned()),
    }
}

fn parse_point(
    map: &mut Map<String, Value>,
    x_key: &str,
    y_key: &str,
    relative: bool,
) -> Result<(u32, u32), String> {
    let (Some(x), Some(y)) = (take_u32(map, x_key)?, take_u32(map, y_key)?) else {
        return Err(format!("needs {x_key} and {y_key}"));
    };
    if x > MAX_COORDINATE || y > MAX_COORDINATE {
        return Err(format!("{x_key} and {y_key} are too large"));
    }
    if relative && (x > 999 || y > 999) {
        return Err(format!(
            "relative {x_key} and {y_key} must be integers from 0 to 999"
        ));
    }
    Ok((x, y))
}

fn parse_action_step(value: &Value) -> Result<AppStep, String> {
    let Some(object) = value.as_object() else {
        return Err("an action must be an object".to_owned());
    };
    let mut map = object.clone();
    let kind = match map.remove("kind") {
        Some(Value::String(kind)) => kind,
        _ => return Err("an action needs a kind".to_owned()),
    };
    let step = match kind.as_str() {
        "click" | "double_click" | "right_click" => {
            check_keys(
                &map,
                &[
                    "target",
                    "x",
                    "y",
                    "relative",
                    "button",
                    "count",
                    "modifiers",
                ],
            )?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?;
            let relative = take_bool(&mut map, "relative")?;
            let button = parse_button(&mut map)?;
            let count = parse_count(&mut map)?;
            let modifiers = parse_modifiers(&mut map)?;
            let (x, y) = match &target {
                Some(_) => {
                    if map.contains_key("x") || map.contains_key("y") {
                        return Err(format!("kind {kind:?} takes either target or x and y"));
                    }
                    (None, None)
                }
                None => {
                    let (x, y) = parse_point(&mut map, "x", "y", relative)?;
                    (Some(x), Some(y))
                }
            };
            let (button, count) = match kind.as_str() {
                "click" => (button.unwrap_or(AppMouseButton::Left), count.unwrap_or(1)),
                "double_click" => {
                    if button.is_some_and(|button| button != AppMouseButton::Left)
                        || count.is_some_and(|count| count != 2)
                    {
                        return Err("double_click is a left double click".to_owned());
                    }
                    (AppMouseButton::Left, 2)
                }
                _ => {
                    if button.is_some_and(|button| button != AppMouseButton::Right)
                        || count.is_some_and(|count| count != 1)
                    {
                        return Err("right_click is a single right click".to_owned());
                    }
                    (AppMouseButton::Right, 1)
                }
            };
            AppStep::Command(AppAction::Click {
                target,
                x,
                y,
                relative,
                button,
                count,
                modifiers,
            })
        }
        "hover" => {
            check_keys(&map, &["target", "x", "y", "relative"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?;
            let relative = take_bool(&mut map, "relative")?;
            let (x, y) = match &target {
                Some(_) => {
                    if map.contains_key("x") || map.contains_key("y") {
                        return Err("kind \"hover\" takes either target or x and y".to_owned());
                    }
                    (None, None)
                }
                None => {
                    let (x, y) = parse_point(&mut map, "x", "y", relative)?;
                    (Some(x), Some(y))
                }
            };
            AppStep::Command(AppAction::Hover {
                target,
                x,
                y,
                relative,
            })
        }
        "drag" => {
            check_keys(
                &map,
                &[
                    "from_x",
                    "from_y",
                    "to_x",
                    "to_y",
                    "relative",
                    "button",
                    "modifiers",
                ],
            )?;
            let relative = take_bool(&mut map, "relative")?;
            let button = parse_button(&mut map)?.unwrap_or(AppMouseButton::Left);
            let modifiers = parse_modifiers(&mut map)?;
            let (from_x, from_y) = parse_point(&mut map, "from_x", "from_y", relative)?;
            let (to_x, to_y) = parse_point(&mut map, "to_x", "to_y", relative)?;
            AppStep::Command(AppAction::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
                relative,
                button,
                modifiers,
            })
        }
        "scroll" => {
            check_keys(
                &map,
                &["target", "x", "y", "relative", "delta_x", "delta_y"],
            )?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?;
            let relative = take_bool(&mut map, "relative")?;
            let delta_x = take_i32(&mut map, "delta_x")?.unwrap_or(0);
            let delta_y = take_i32(&mut map, "delta_y")?.unwrap_or(0);
            if !(-10..=10).contains(&delta_x) || !(-10..=10).contains(&delta_y) {
                return Err("scroll delta_x and delta_y must be integers from -10 to 10".to_owned());
            }
            if delta_x == 0 && delta_y == 0 {
                return Err("scroll needs a non-zero delta_x or delta_y".to_owned());
            }
            let (x, y) = match &target {
                Some(_) => {
                    if map.contains_key("x") || map.contains_key("y") {
                        return Err("kind \"scroll\" takes either target or x and y".to_owned());
                    }
                    if relative {
                        return Err(
                            "scroll target scrolls an element; relative applies to x and y"
                                .to_owned(),
                        );
                    }
                    (None, None)
                }
                None => {
                    let (x, y) = parse_point(&mut map, "x", "y", relative)?;
                    (Some(x), Some(y))
                }
            };
            AppStep::Command(AppAction::Scroll {
                target,
                x,
                y,
                relative,
                delta_x,
                delta_y,
            })
        }
        "type" => {
            check_keys(&map, &["target", "text"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?;
            let text = take_text(&mut map, "text", true)?.ok_or("type needs text")?;
            AppStep::Command(AppAction::Type { target, text })
        }
        "type_secret" => {
            check_keys(&map, &["target", "entry", "field"])?;
            let Some(target) = take_ref(&mut map, "target", MAX_REF_BYTES)? else {
                return Err("type_secret needs target".to_owned());
            };
            let entry = match map.remove("entry") {
                Some(Value::String(entry))
                    if !entry.trim().is_empty() && entry.len() <= neha::vault::MAX_NAME_BYTES =>
                {
                    entry
                }
                _ => return Err("type_secret needs a Vault entry".to_owned()),
            };
            let field = match map.remove("field") {
                None | Some(Value::Null) => None,
                Some(Value::String(field))
                    if !field.trim().is_empty()
                        && field.len() <= neha::vault::MAX_FIELD_KEY_BYTES =>
                {
                    Some(field)
                }
                _ => return Err("type_secret field is invalid".to_owned()),
            };
            AppStep::TypeSecret {
                target,
                entry,
                field,
            }
        }
        "set_value" => {
            check_keys(&map, &["target", "value"])?;
            let target =
                take_ref(&mut map, "target", MAX_REF_BYTES)?.ok_or("set_value needs target")?;
            let value = take_text(&mut map, "value", true)?.ok_or("set_value needs value")?;
            AppStep::Command(AppAction::SetValue { target, value })
        }
        "select_text" => {
            check_keys(
                &map,
                &["target", "text", "prefix", "suffix", "selection_type"],
            )?;
            let target =
                take_ref(&mut map, "target", MAX_REF_BYTES)?.ok_or("select_text needs target")?;
            let text = take_text(&mut map, "text", false)?.ok_or("select_text needs text")?;
            let prefix = take_text(&mut map, "prefix", true)?;
            let suffix = take_text(&mut map, "suffix", true)?;
            let selection_type = match map.remove("selection_type") {
                None | Some(Value::Null) => AppSelectionType::Text,
                Some(Value::String(value)) => match value.as_str() {
                    "text" => AppSelectionType::Text,
                    "cursor_before" => AppSelectionType::CursorBefore,
                    "cursor_after" => AppSelectionType::CursorAfter,
                    _ => {
                        return Err(
                            "selection_type must be text, cursor_before, or cursor_after"
                                .to_owned(),
                        );
                    }
                },
                Some(_) => {
                    return Err(
                        "selection_type must be text, cursor_before, or cursor_after".to_owned(),
                    );
                }
            };
            AppStep::Command(AppAction::SelectText {
                target,
                text,
                prefix,
                suffix,
                selection_type,
            })
        }
        "key" => {
            check_keys(&map, &["key", "modifiers"])?;
            let key = match map.remove("key") {
                Some(Value::String(key))
                    if !key.is_empty() && key.len() <= 64 && !key.chars().any(char::is_control) =>
                {
                    key
                }
                _ => return Err("key needs a non-empty key name of at most 64 bytes".to_owned()),
            };
            let modifiers = parse_modifiers(&mut map)?;
            AppStep::Command(AppAction::Key { key, modifiers })
        }
        "paste" => {
            check_keys(&map, &["target", "text"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?;
            let text = take_text(&mut map, "text", true)?.ok_or("paste needs text")?;
            AppStep::Command(AppAction::Paste { target, text })
        }
        "invoke" => {
            check_keys(&map, &["target"])?;
            let target =
                take_ref(&mut map, "target", MAX_REF_BYTES)?.ok_or("invoke needs target")?;
            AppStep::Command(AppAction::Invoke { target })
        }
        "perform_action" => {
            check_keys(&map, &["target", "action", "argument"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?
                .ok_or("perform_action needs target")?;
            let action = match map.remove("action") {
                Some(Value::String(action))
                    if !action.is_empty()
                        && action.len() <= 128
                        && !action.chars().any(char::is_control) =>
                {
                    action
                }
                _ => {
                    return Err(
                        "perform_action needs an action name of at most 128 bytes".to_owned()
                    );
                }
            };
            let argument = match map.remove("argument") {
                None | Some(Value::Null) => None,
                Some(argument) => {
                    let encoded = serde_json::to_string(&argument)
                        .map_err(|_| "perform_action argument is invalid JSON".to_owned())?;
                    if encoded.len() > MAX_ACTION_ARGUMENT_BYTES {
                        return Err("perform_action argument is too large".to_owned());
                    }
                    Some(encoded)
                }
            };
            AppStep::Command(AppAction::PerformAction {
                target,
                action,
                argument,
            })
        }
        "show" => {
            check_keys(&map, &[])?;
            AppStep::Command(AppAction::Show)
        }
        "activate" => {
            check_keys(&map, &[])?;
            AppStep::Command(AppAction::Activate)
        }
        "wait" => {
            check_keys(&map, &["ms"])?;
            let ms = take_u64(&mut map, "ms")?.ok_or("wait needs ms")?;
            if !(1..=MAX_WAIT_MS).contains(&ms) {
                return Err(format!("wait ms must be 1 to {MAX_WAIT_MS}"));
            }
            AppStep::Command(AppAction::Wait { ms })
        }
        _ => return Err(format!("unknown action kind {kind:?}")),
    };
    if !map.is_empty() {
        let field = map.keys().next().cloned().unwrap_or_default();
        return Err(format!("unexpected field {field:?}"));
    }
    Ok(step)
}

/// Parses one `app_act` call into the ordered Space calls it makes.
pub(super) fn app_batch(arguments: &str) -> Result<AppBatch, String> {
    let mut map = arguments_map(arguments)?;
    check_keys(&map, &["app", "window", "actions", "observe"])?;
    let app = take_ref(&mut map, "app", MAX_REF_BYTES)?;
    let window = take_ref(&mut map, "window", MAX_WINDOW_BYTES)?;
    let observe = take_bool(&mut map, "observe")?;
    let actions = match map.remove("actions") {
        Some(Value::Array(actions)) => actions,
        Some(_) => return Err("actions must be an array".to_owned()),
        None => return Err("app_act needs actions".to_owned()),
    };
    if actions.is_empty() || actions.len() > MAX_APP_ACTIONS {
        return Err(format!(
            "actions must hold between 1 and {MAX_APP_ACTIONS} entries"
        ));
    }
    let mut steps = Vec::with_capacity(actions.len());
    for (index, action) in actions.iter().enumerate() {
        steps
            .push(parse_action_step(action).map_err(|error| format!("actions[{index}]: {error}"))?);
    }
    Ok(AppBatch {
        app,
        window,
        steps,
        observe,
    })
}

/// Parses one application call into a Computer action.
///
/// The current names (`app_windows`, `app_observe`) and the legacy
/// per-action names (`app_snapshot`, `app_click`, ...) are all accepted here:
/// which family the Model sees is decided by the daemon's channel version at
/// Run start, while a recorded call still resumes through this same parser.
pub(super) fn action(name: &str, arguments: &str) -> Result<Action, String> {
    let mut map = arguments_map(arguments)?;
    let command = match name {
        APP_WINDOWS => {
            check_keys(&map, &["query"])?;
            let query = take_query(&mut map)?;
            ScreenCommand::AppWindows { query }
        }
        APP_OBSERVE => {
            check_keys(
                &map,
                &[
                    "app",
                    "window",
                    "query",
                    "show_diff",
                    "include_menus",
                    "screenshot",
                    "max_elements",
                ],
            )?;
            let app = take_ref(&mut map, "app", MAX_REF_BYTES)?;
            let window = take_ref(&mut map, "window", MAX_WINDOW_BYTES)?;
            if app.is_none() && window.is_none() {
                return Err("app_observe needs app or window from app_windows".to_owned());
            }
            let query = take_query(&mut map)?;
            let show_diff = take_bool(&mut map, "show_diff")?;
            let include_menus = take_bool(&mut map, "include_menus")?;
            let screenshot = take_bool(&mut map, "screenshot")?;
            let max_elements = take_u32(&mut map, "max_elements")?;
            if let Some(limit) = max_elements
                && !(1..=MAX_OBSERVE_ELEMENTS).contains(&limit)
            {
                return Err(format!(
                    "max_elements must be between 1 and {MAX_OBSERVE_ELEMENTS}"
                ));
            }
            ScreenCommand::AppObserve {
                app,
                window,
                query,
                show_diff,
                include_menus,
                screenshot,
                max_elements,
            }
        }
        APP_ACT => {
            return Err("app_act is a Space call, not a Computer action".to_owned());
        }
        "app_snapshot" => {
            check_keys(&map, &["window"])?;
            let window = take_ref(&mut map, "window", MAX_REF_BYTES)?
                .ok_or_else(|| "invalid window".to_owned())?;
            ScreenCommand::AppSnapshot { window }
        }
        "app_click" => {
            check_keys(&map, &["target"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?
                .ok_or_else(|| "invalid target".to_owned())?;
            ScreenCommand::AppClick { target }
        }
        "app_type" => {
            check_keys(&map, &["target", "text"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?
                .ok_or_else(|| "invalid target".to_owned())?;
            let text =
                take_text(&mut map, "text", true)?.ok_or_else(|| "invalid text".to_owned())?;
            ScreenCommand::AppType { target, text }
        }
        APP_TYPE_SECRET => {
            return Err("app_type_secret is a Space call, not a Computer action".to_owned());
        }
        "app_set_value" => {
            check_keys(&map, &["target", "value"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?
                .ok_or_else(|| "invalid target".to_owned())?;
            let value =
                take_text(&mut map, "value", true)?.ok_or_else(|| "invalid value".to_owned())?;
            ScreenCommand::AppSetValue { target, value }
        }
        "app_scroll" => {
            check_keys(&map, &["target", "direction", "amount"])?;
            let target = take_ref(&mut map, "target", MAX_REF_BYTES)?
                .ok_or_else(|| "invalid target".to_owned())?;
            let direction = match map.remove("direction") {
                Some(Value::String(direction)) => {
                    serde_json::from_value::<ScrollDirection>(Value::String(direction))
                        .map_err(|_| "invalid direction".to_owned())?
                }
                _ => return Err("invalid direction".to_owned()),
            };
            let amount = take_u32(&mut map, "amount")?
                .filter(|amount| (1..=10).contains(amount))
                .ok_or_else(|| "invalid scroll amount".to_owned())? as u8;
            ScreenCommand::AppScroll {
                target,
                direction,
                amount,
            }
        }
        _ => return Err("unknown application tool".into()),
    };
    if !map.is_empty() {
        return Err("unexpected application tool arguments".into());
    }
    Ok(Action::Screen { command })
}

/// Parses the retired `app_type_secret` call shape so historical records and
/// replayed prompts still resolve to the same Space call.
pub(super) fn secret_call(arguments: &str) -> Result<SpaceCall, String> {
    let mut args = arguments_map(arguments)?;
    let target =
        take_ref(&mut args, "target", MAX_REF_BYTES)?.ok_or_else(|| "invalid target".to_owned())?;
    let entry = match args.remove("entry") {
        Some(Value::String(entry))
            if !entry.trim().is_empty() && entry.len() <= neha::vault::MAX_NAME_BYTES =>
        {
            entry
        }
        _ => return Err("invalid entry".into()),
    };
    let field = match args.remove("field") {
        None | Some(Value::Null) => None,
        Some(Value::String(field))
            if !field.trim().is_empty() && field.len() <= neha::vault::MAX_FIELD_KEY_BYTES =>
        {
            Some(field)
        }
        _ => return Err("invalid field".into()),
    };
    if !args.is_empty() {
        return Err("unexpected application tool arguments".into());
    }
    Ok(SpaceCall::AppTypeSecret {
        target,
        entry,
        field,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_application_tools_have_bounded_schemas() {
        let specs = specs();
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, [APP_WINDOWS, APP_OBSERVE, APP_ACT]);
        let observe = &specs[1].parameters;
        assert_eq!(observe["properties"]["max_elements"]["maximum"], 5000);
        assert_eq!(observe["properties"]["query"]["maxLength"], 200);
        let act = &specs[2].parameters;
        assert_eq!(act["properties"]["actions"]["minItems"], 1);
        assert_eq!(act["properties"]["actions"]["maxItems"], 24);
        assert_eq!(
            act["properties"]["actions"]["items"]["additionalProperties"],
            false
        );
        assert_eq!(act["additionalProperties"], false);
    }

    #[test]
    fn app_observe_parses_refs_query_and_bounds() {
        let parsed = action(
            APP_OBSERVE,
            r#"{"app":"app-1","window":"123","query":"Save","show_diff":true,"include_menus":true,"screenshot":true,"max_elements":100}"#,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            Action::Screen {
                command: ScreenCommand::AppObserve {
                    query: Some(query),
                    show_diff: true,
                    include_menus: true,
                    screenshot: true,
                    max_elements: Some(100),
                    ..
                }
            } if query == "Save"
        ));
        for bad in [
            r#"{}"#,
            r#"{"app":""}"#,
            r#"{"app":"a","extra":1}"#,
            r#"{"window":"w","query":"   "}"#,
            r#"{"app":"a","max_elements":0}"#,
            r#"{"app":"a","max_elements":5001}"#,
            r#"{"app":"a","screenshot":"yes"}"#,
        ] {
            assert!(action(APP_OBSERVE, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn app_act_parses_the_whole_action_family_and_refuses_bad_boundaries() {
        let batch = app_batch(
            r#"{
                "app":"app-1","window":"123","observe":true,
                "actions":[
                    {"kind":"click","target":"@obs-1:e2"},
                    {"kind":"double_click","target":"@obs-1:e3"},
                    {"kind":"right_click","x":10,"y":20},
                    {"kind":"hover","target":"@obs-1:e4"},
                    {"kind":"drag","from_x":0,"from_y":0,"to_x":999,"to_y":999,"relative":true},
                    {"kind":"scroll","x":5,"y":5,"delta_x":-2,"delta_y":3,"relative":true},
                    {"kind":"type","text":"hello"},
                    {"kind":"type_secret","target":"@obs-1:e5","entry":"login","field":"password"},
                    {"kind":"set_value","target":"@obs-1:e5","value":"x"},
                    {"kind":"select_text","target":"@obs-1:e5","text":"hello","prefix":"a","selection_type":"cursor_after"},
                    {"kind":"key","key":"s","modifiers":["command"]},
                    {"kind":"paste","target":"@obs-1:e5","text":"pasted"},
                    {"kind":"invoke","target":"@obs-1:e5"},
                    {"kind":"perform_action","target":"@obs-1:e5","action":"AXPress","argument":{"count":1}},
                    {"kind":"show"},
                    {"kind":"activate"},
                    {"kind":"wait","ms":25000},
                    {"kind":"scroll","target":"@obs-1:e5","delta_y":2}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(batch.steps.len(), 18);
        assert!(matches!(
            batch.steps.last(),
            Some(AppStep::Command(AppAction::Scroll {
                target: Some(target),
                x: None,
                y: None,
                delta_x: 0,
                delta_y: 2,
                ..
            })) if target == "@obs-1:e5"
        ));
        assert!(batch.observe);
        assert!(batch.steps[7].is_type_secret());
        assert!(!batch.steps.iter().all(AppStep::is_input));
        // Wait is the only non-input step.
        assert!(!AppStep::Command(AppAction::Wait { ms: 1 }).is_input());

        for bad in [
            r#"{"actions":[]}"#,
            r#"{"actions":[{"kind":"wait","ms":1}],"extra":true}"#,
            r#"{"actions":[{"kind":"click","target":"@obs-1:e1","x":1,"y":2}]}"#,
            r#"{"actions":[{"kind":"click","x":1}]}"#,
            r#"{"actions":[{"kind":"click","x":1000,"y":1,"relative":true}]}"#,
            r#"{"actions":[{"kind":"drag","from_x":0,"from_y":0,"to_x":1,"to_y":1,"surprise":1}]}"#,
            r#"{"actions":[{"kind":"scroll","x":1,"y":2,"delta_x":0,"delta_y":0}]}"#,
            r#"{"actions":[{"kind":"scroll","x":1,"y":2,"delta_x":11}]}"#,
            r#"{"actions":[{"kind":"scroll","target":"@obs-1:e1","x":1,"y":2,"delta_y":1}]}"#,
            r#"{"actions":[{"kind":"scroll","target":"@obs-1:e1","relative":true,"delta_y":1}]}"#,
            r#"{"actions":[{"kind":"type","text":"x","target":""}]}"#,
            r#"{"actions":[{"kind":"type_secret","entry":"e"}]}"#,
            r#"{"actions":[{"kind":"type_secret","target":"@obs-1:e1","entry":""}]}"#,
            r#"{"actions":[{"kind":"key","key":""}]}"#,
            r#"{"actions":[{"kind":"wait","ms":25001}]}"#,
            r#"{"actions":[{"kind":"perform_action","action":"AXPress"}]}"#,
            r#"{"actions":[{"kind":"show","target":"x"}]}"#,
            r#"{"actions":[{"kind":"jump"}]}"#,
        ] {
            assert!(app_batch(bad).is_err(), "{bad}");
        }
        let too_many = (0..25)
            .map(|_| r#"{"kind":"wait","ms":1}"#)
            .collect::<Vec<_>>()
            .join(",");
        assert!(app_batch(&format!(r#"{{"actions":[{too_many}]}}"#)).is_err());
        // 24 steps is accepted.
        let allowed = (0..24)
            .map(|_| r#"{"kind":"wait","ms":1}"#)
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            app_batch(&format!(r#"{{"actions":[{allowed}]}}"#))
                .unwrap()
                .steps
                .len(),
            24
        );
    }

    #[test]
    fn the_loop_routes_app_act_through_the_space_and_app_observe_to_the_computer() {
        let parsed = crate::tools::parse(
            "app_act",
            r#"{"app":"app-1","actions":[{"kind":"type_secret","target":"@obs-1:e4","entry":"login","field":"password"}]}"#,
        )
        .unwrap();
        let crate::tools::Call::Space(super::SpaceCall::AppAct(batch)) = parsed else {
            panic!("app_act parses as a Space call");
        };
        assert_eq!(batch.app.as_deref(), Some("app-1"));
        assert!(matches!(
            batch.steps.as_slice(),
            [super::AppStep::TypeSecret { target, entry, field }]
                if target == "@obs-1:e4" && entry == "login" && field.as_deref() == Some("password")
        ));
        let observe =
            crate::tools::parse("app_observe", r#"{"window":"w1","screenshot":true}"#).unwrap();
        assert!(matches!(
            observe,
            crate::tools::Call::Computer(Action::Screen {
                command: ScreenCommand::AppObserve {
                    window: Some(window),
                    screenshot: true,
                    ..
                }
            }) if window == "w1"
        ));
        let windows = crate::tools::parse("app_windows", r#"{"query":"notes"}"#).unwrap();
        assert!(matches!(
            windows,
            crate::tools::Call::Computer(Action::Screen {
                command: ScreenCommand::AppWindows { query: Some(query) }
            }) if query == "notes"
        ));
        // The legacy names are not aliases of the current three: they keep
        // their old call shapes for a daemon older than version 22 and for
        // historical record replay.
        let legacy = [
            ("app_snapshot", r#"{"window":"w1"}"#, "snapshot"),
            ("app_click", r#"{"target":"@snap:e1"}"#, "click"),
            ("app_type", r#"{"target":"@snap:e1","text":"hi"}"#, "type"),
            (
                "app_set_value",
                r#"{"target":"@snap:e1","value":"v"}"#,
                "set_value",
            ),
            (
                "app_scroll",
                r#"{"target":"@snap:e1","direction":"down","amount":2}"#,
                "scroll",
            ),
        ];
        for (name, arguments, _kind) in legacy {
            let parsed = crate::tools::parse(name, arguments)
                .unwrap_or_else(|error| panic!("{name} still parses for an old daemon: {error}"));
            assert!(
                matches!(parsed, crate::tools::Call::Computer(Action::Screen { command }) if command.is_app()),
                "{name} routes to an application Computer action"
            );
        }
        let secret = crate::tools::parse(
            "app_type_secret",
            r#"{"target":"@snap:e1","entry":"login"}"#,
        )
        .unwrap();
        assert!(matches!(
            secret,
            crate::tools::Call::Space(super::SpaceCall::AppTypeSecret { entry, .. })
                if entry == "login"
        ));
        for name in LEGACY_NAMES {
            assert!(crate::tools::is_builtin(name), "{name} is a built-in name");
        }
        assert!(neha::tool::is_screen("app_click"));
        assert!(neha::tool::is_app_tool("app_click"));
        assert!(neha::tool::is_app_read("app_snapshot"));
        assert!(!neha::tool::is_app_read("app_click"));
    }

    #[test]
    fn the_legacy_application_tools_keep_their_pre_version_22_schemas() {
        let specs = legacy_specs();
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "app_windows",
                "app_snapshot",
                "app_click",
                "app_type",
                "app_type_secret",
                "app_set_value",
                "app_scroll"
            ]
        );
        assert_eq!(specs[0].parameters["properties"], json!({}));
        assert_eq!(specs[1].parameters["required"], json!(["window"]));
        assert_eq!(specs[2].parameters["required"], json!(["target"]));
        assert_eq!(specs[3].parameters["required"], json!(["target", "text"]));
        assert_eq!(specs[4].parameters["required"], json!(["target", "entry"]));
        assert_eq!(specs[5].parameters["required"], json!(["target", "value"]));
        assert_eq!(
            specs[6].parameters["required"],
            json!(["target", "direction", "amount"])
        );
        for spec in &specs {
            assert_eq!(spec.parameters["additionalProperties"], false);
        }
    }

    #[test]
    fn app_windows_query_is_trimmed_and_bounded() {
        assert!(matches!(
            action(APP_WINDOWS, r#"{"query":"  notes  "}"#).unwrap(),
            Action::Screen {
                command: ScreenCommand::AppWindows { query: Some(query) }
            } if query == "notes"
        ));
        assert!(action(APP_WINDOWS, r#"{"query":"   "}"#).is_err());
        let long_query = format!(r#"{{"query":"{}"}}"#, "x".repeat(201));
        assert!(action(APP_WINDOWS, &long_query).is_err());
        assert!(action(APP_WINDOWS, r#"{"extra":1}"#).is_err());
    }
}
