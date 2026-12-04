//! The Local Computer's window and accessibility-ref tools.
use super::{Action, MAX_TYPE_CHARS, ScreenCommand, ToolSpec};
use serde_json::{Value, json};

/// These names are a distinct consent family from Hosted pointer input.
pub const NAMES: [&str; 6] = [
    "app_windows",
    "app_snapshot",
    "app_click",
    "app_type",
    "app_set_value",
    "app_scroll",
];

pub(super) fn specs() -> Vec<ToolSpec> {
    let string = || json!({"type":"string","minLength":1,"maxLength":512});
    let text = || json!({"type":"string","maxLength":MAX_TYPE_CHARS});
    [
        (NAMES[0], "List application windows available on the owner's Local Computer.", json!({})),
        (NAMES[1], "Read one window ID from app_windows. Use the qualified refs in this accessibility tree for subsequent actions.", json!({"window":string()})),
        (NAMES[2], "Click a control from your latest app_snapshot without moving the pointer.", json!({"target":string()})),
        (NAMES[3], "Type text into a control from your latest app_snapshot.", json!({"target":string(),"text":text()})),
        (NAMES[4], "Replace the value of a control from your latest app_snapshot.", json!({"target":string(),"value":text()})),
        (NAMES[5], "Scroll a control from your latest app_snapshot. Some platforms cannot scroll in the background.", json!({"target":string(),"direction":{"type":"string","enum":["up","down","left","right"]},"amount":{"type":"integer","minimum":1,"maximum":10}})),
    ].into_iter().map(|(name, description, properties)| {
        let required: Vec<_> = properties.as_object().unwrap().keys().collect();
        ToolSpec { name: name.into(), description: description.into(), parameters: json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}) }
    }).collect()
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
