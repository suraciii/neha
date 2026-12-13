//! The Local Computer's window and accessibility-ref tools.
use super::{Action, MAX_TYPE_CHARS, ScreenCommand, SpaceCall, ToolSpec};
use serde_json::{Value, json};

/// The built-in tool that blindly types a Vault secret into a Local app control.
pub const TYPE_SECRET: &str = "app_type_secret";

/// These names are a distinct consent family from Hosted pointer input.
pub const NAMES: [&str; 7] = [
    "app_windows",
    "app_snapshot",
    "app_click",
    "app_type",
    TYPE_SECRET,
    "app_set_value",
    "app_scroll",
];

pub(super) fn specs() -> Vec<ToolSpec> {
    let string = || json!({"type":"string","minLength":1,"maxLength":512});
    let text = || json!({"type":"string","maxLength":MAX_TYPE_CHARS});
    let entry = || json!({"type":"string","minLength":1,"maxLength":neha::vault::MAX_NAME_BYTES});
    let field =
        || json!({"type":"string","minLength":1,"maxLength":neha::vault::MAX_FIELD_KEY_BYTES});
    [
        (NAMES[0], "List application windows available on the owner's Local Computer.", json!({}), vec![]),
        (NAMES[1], "Read one window ID from app_windows. Use the qualified refs in this accessibility tree for subsequent actions.", json!({"window":string()}), vec!["window"]),
        (NAMES[2], "Click a control from your latest app_snapshot without moving the pointer.", json!({"target":string()}), vec!["target"]),
        (NAMES[3], "Type text into a control from your latest app_snapshot.", json!({"target":string(),"text":text()}), vec!["target", "text"]),
        (NAMES[4], "Blindly type a Vault secret field into a control from your latest app_snapshot without reading the secret value.", json!({"target":string(),"entry":entry(),"field":field()}), vec!["target", "entry"]),
        (NAMES[5], "Replace the value of a control from your latest app_snapshot.", json!({"target":string(),"value":text()}), vec!["target", "value"]),
        (NAMES[6], "Scroll a control from your latest app_snapshot. Some platforms cannot scroll in the background.", json!({"target":string(),"direction":{"type":"string","enum":["up","down","left","right"]},"amount":{"type":"integer","minimum":1,"maximum":10}}), vec!["target", "direction", "amount"]),
    ].into_iter().map(|(name, description, properties, required)| {
        ToolSpec { name: name.into(), description: description.into(), parameters: json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}) }
    }).collect()
}

pub(super) fn secret_call(arguments: &str) -> Result<SpaceCall, String> {
    let mut args = serde_json::from_str::<serde_json::Map<String, Value>>(arguments)
        .map_err(|e| e.to_string())?;
    let target = match args.remove("target") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= 512 => s,
        _ => return Err("invalid target".into()),
    };
    let entry = match args.remove("entry") {
        Some(Value::String(s))
            if !s.trim().is_empty() && s.len() <= neha::vault::MAX_NAME_BYTES =>
        {
            s
        }
        _ => return Err("invalid entry".into()),
    };
    let field = match args.remove("field") {
        None | Some(Value::Null) => None,
        Some(Value::String(s))
            if !s.trim().is_empty() && s.len() <= neha::vault::MAX_FIELD_KEY_BYTES =>
        {
            Some(s)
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

pub(super) fn action(name: &str, arguments: &str) -> Result<Action, String> {
    let mut args = serde_json::from_str::<serde_json::Map<String, Value>>(arguments)
        .map_err(|e| e.to_string())?;
    let string =
        |args: &mut serde_json::Map<String, Value>, key: &str, text: bool| match args.remove(key) {
            Some(Value::String(s))
                if (text && s.chars().count() <= MAX_TYPE_CHARS)
                    || (!text && !s.is_empty() && s.len() <= 512) =>
            {
                Ok(s)
            }
            _ => Err(format!("invalid {key}")),
        };
    let command = match name {
        "app_windows" => ScreenCommand::AppWindows,
        "app_snapshot" => ScreenCommand::AppSnapshot {
            window: string(&mut args, "window", false)?,
        },
        "app_click" => ScreenCommand::AppClick {
            target: string(&mut args, "target", false)?,
        },
        "app_type" => ScreenCommand::AppType {
            target: string(&mut args, "target", false)?,
            text: string(&mut args, "text", true)?,
        },
        TYPE_SECRET => return Err("app_type_secret is a Space call, not a Computer action".into()),
        "app_set_value" => ScreenCommand::AppSetValue {
            target: string(&mut args, "target", false)?,
            value: string(&mut args, "value", true)?,
        },
        "app_scroll" => ScreenCommand::AppScroll {
            target: string(&mut args, "target", false)?,
            direction: serde_json::from_value(args.remove("direction").unwrap_or_default())
                .map_err(|_| "invalid direction")?,
            amount: args
                .remove("amount")
                .and_then(|n| n.as_u64())
                .filter(|n| (1..=10).contains(n))
                .ok_or("invalid scroll amount")? as u8,
        },
        _ => return Err("unknown application tool".into()),
    };
    if !args.is_empty() {
        return Err("unexpected application tool arguments".into());
    }
    Ok(Action::Screen { command })
}
