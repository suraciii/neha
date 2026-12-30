//! The Hosted browser semantic tools and their strict argument parsing.
//!
//! `browser_navigate` and `browser_snapshot` are Computer actions; `browser_act`
//! is a Space call because a `fill_secret` step resolves a Vault entry before
//! the Computer receives it. Every argument is bounded and validated here,
//! before an action reaches the Space or the Computer.

use neha::computer::{
    Action, BrowserAction, MAX_BROWSER_KEY_BYTES, MAX_BROWSER_PATH_BYTES, MAX_BROWSER_QUERY_BYTES,
    MAX_BROWSER_SELECT_CHARS, MAX_BROWSER_TABS, MAX_BROWSER_URL_BYTES, MAX_TYPE_CHARS,
    ScreenCommand, ScrollDirection, valid_browser_ref, validate_browser_url,
};
use serde_json::{Map, Value, json};

use super::ToolSpec;

/// The most actions one `browser_act` call runs.
pub const MAX_BROWSER_ACTIONS: usize = 24;

/// The longest `@eN` ref a browser action accepts.
const MAX_BROWSER_TARGET_BYTES: usize = 16;

/// One step inside a `browser_act` batch.
///
/// Ordinary actions map straight to a [`neha::computer::BrowserAction`];
/// `FillSecret` names a Vault entry and optional field key so the Space
/// resolves and fills the secret without ever recording plaintext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserStep {
    /// A plain browser action.
    Action(neha::computer::BrowserAction),
    /// Blindly fill one secret field of a permitted Vault entry.
    FillSecret {
        /// The control ref from the latest browser snapshot.
        target: String,
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
}

impl BrowserStep {
    /// Whether this step sends input or changes the page.
    #[must_use]
    pub fn is_input(&self) -> bool {
        true
    }

    /// The readable action kind, as a stopped batch reports it.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Action(neha::computer::BrowserAction::Click { .. }) => "click",
            Self::Action(neha::computer::BrowserAction::Fill { .. }) => "fill",
            Self::Action(neha::computer::BrowserAction::Type { .. }) => "type",
            Self::Action(neha::computer::BrowserAction::Select { .. }) => "select",
            Self::Action(neha::computer::BrowserAction::Press { .. }) => "press",
            Self::Action(neha::computer::BrowserAction::Scroll { .. }) => "scroll",
            Self::Action(neha::computer::BrowserAction::Upload { .. }) => "upload",
            Self::Action(neha::computer::BrowserAction::FillSecret { .. }) => "fill_secret",
            Self::Action(neha::computer::BrowserAction::SwitchTab { .. }) => "switch_tab",
            Self::Action(neha::computer::BrowserAction::Back) => "back",
            Self::FillSecret { .. } => "fill_secret",
        }
    }
}

/// The browser actions one `browser_act` call runs, in order.
///
/// The Space resolves every secret step before it runs and records the whole
/// batch as one Action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserBatch {
    /// The steps, in the order the Model wrote them.
    pub actions: Vec<BrowserStep>,
}

/// Returns the Hosted browser schemas.
pub(super) fn specs() -> Vec<ToolSpec> {
    let target = || {
        json!({
            "type": "string",
            "pattern": "^@e[0-9]{1,6}$",
            "maxLength": MAX_BROWSER_TARGET_BYTES,
            "description": "A control ref from the latest browser_snapshot, such as @e12."
        })
    };
    vec![
        ToolSpec {
            name: neha::tool::BROWSER_NAVIGATE.to_owned(),
            description: "Open an http:// or https:// URL in the Bot's visible Hosted browser. \
                          Waits briefly for the page to load and returns the final URL and title; \
                          call browser_snapshot next to read the controls."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "minLength": 8,
                        "maxLength": MAX_BROWSER_URL_BYTES,
                        "description": "An http:// or https:// URL. Other schemes are refused."
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: neha::tool::BROWSER_SNAPSHOT.to_owned(),
            description:
                "Read a compact semantic snapshot of the Hosted browser page: URL, title, \
                          tabs, and visible controls with @eN refs, roles, names, values, \
                          placeholders, and state. Optional query filters controls or text; refs \
                          last only until the next snapshot or page change."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_BROWSER_QUERY_BYTES,
                        "description": "Optional case-insensitive filter for controls or page text."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: neha::tool::BROWSER_ACT.to_owned(),
            description: "Run 1-24 ordered browser actions using @eN refs from the latest \
                          browser_snapshot. Requires a snapshot; refs go stale after page changes. \
                          Stops at the first failure. fill_secret fills a Vault secret on HTTPS \
                          pages (or approved non-card HTTP pages) without returning it."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "summary": super::summary_schema(),
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_BROWSER_ACTIONS,
                        "description": "Ordered browser actions. Each action names only the fields its kind uses.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {
                                    "type": "string",
                                    "enum": [
                                        "click", "fill", "type", "select", "press",
                                        "scroll", "upload", "fill_secret", "switch_tab", "back"
                                    ]
                                },
                                "target": target(),
                                "text": {
                                    "type": "string",
                                    "maxLength": MAX_TYPE_CHARS,
                                    "description": "Text for fill or type."
                                },
                                "value": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_BROWSER_SELECT_CHARS,
                                    "description": "Option value for select."
                                },
                                "key": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_BROWSER_KEY_BYTES,
                                    "description": "Key or chord for press, such as Enter or ctrl+a."
                                },
                                "direction": {
                                    "type": "string",
                                    "enum": ["up", "down", "left", "right"],
                                    "description": "Wheel direction for scroll."
                                },
                                "amount": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": 10,
                                    "description": "Wheel steps for scroll (default 1)."
                                },
                                "path": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_BROWSER_PATH_BYTES,
                                    "description": "Workspace file path for upload."
                                },
                                "entry": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_NAME_BYTES,
                                    "description": "Vault entry name for fill_secret."
                                },
                                "field": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_FIELD_KEY_BYTES,
                                    "description": "Optional secret field key for fill_secret."
                                },
                                "index": {
                                    "type": "integer",
                                    "minimum": 0,
                                    "maximum": MAX_BROWSER_TABS - 1,
                                    "description": "Zero-based tab index from browser_snapshot."
                                }
                            },
                            "required": ["kind"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["actions"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Parses a `browser_navigate` call into a Computer action.
pub(super) fn navigate_action(arguments: &str) -> Result<Action, String> {
    let mut fields = object(arguments)?;
    let url = take_string(&mut fields, "url")?;
    reject_extra(fields)?;
    let url = validate_browser_url(&url)?;
    Ok(Action::Screen {
        command: ScreenCommand::BrowserNavigate { url },
    })
}

/// Parses a `browser_snapshot` call into a Computer action.
pub(super) fn snapshot_action(arguments: &str) -> Result<Action, String> {
    let mut fields = object(arguments)?;
    let query = match fields.remove("query") {
        None | Some(Value::Null) => None,
        Some(Value::String(query)) => {
            let query = query.trim().to_owned();
            if query.is_empty() {
                return Err("browser_snapshot query is empty".to_owned());
            }
            if query.len() > MAX_BROWSER_QUERY_BYTES {
                return Err(format!(
                    "a browser_snapshot query is at most {MAX_BROWSER_QUERY_BYTES} bytes"
                ));
            }
            Some(query)
        }
        Some(_) => return Err("browser_snapshot query must be a string".to_owned()),
    };
    reject_extra(fields)?;
    Ok(Action::Screen {
        command: ScreenCommand::BrowserSnapshot { query },
    })
}

/// Parses a `browser_act` call into its ordered Space-side batch.
pub(super) fn batch(arguments: &str) -> Result<BrowserBatch, String> {
    let mut fields = object(arguments)?;
    let actions = match fields.remove("actions") {
        Some(Value::Array(actions)) => actions,
        Some(_) => return Err("browser_act actions must be an array".to_owned()),
        None => return Err("browser_act needs actions".to_owned()),
    };
    take_summary(&mut fields)?;
    reject_extra(fields)?;
    let total = actions.len();
    if total == 0 {
        return Err("a browser_act call needs at least one action".to_owned());
    }
    if total > MAX_BROWSER_ACTIONS {
        return Err(format!(
            "a browser_act call runs at most {MAX_BROWSER_ACTIONS} actions, not {total}"
        ));
    }
    let mut steps = Vec::with_capacity(total);
    for (index, action) in actions.into_iter().enumerate() {
        let action = action
            .as_object()
            .ok_or_else(|| format!("actions[{index}]: an action must be an object"))?
            .clone();
        steps.push(step(index, action)?);
    }
    Ok(BrowserBatch { actions: steps })
}

/// Turns one `browser_act` action into the step the Space runs.
fn step(index: usize, mut fields: Map<String, Value>) -> Result<BrowserStep, String> {
    let kind = match fields.remove("kind") {
        Some(Value::String(kind)) => kind,
        Some(_) => return Err(format!("actions[{index}]: kind must be a string")),
        None => return Err(format!("actions[{index}]: an action needs kind")),
    };
    let name = kind.as_str();
    let action = match name {
        "click" => {
            let target = take_target(&mut fields, index)?;
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Click { target }
        }
        "fill" => {
            let target = take_target(&mut fields, index)?;
            let text = take_text(&mut fields, index, "fill")?;
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Fill { target, text }
        }
        "type" => {
            let target = match fields.remove("target") {
                None | Some(Value::Null) => None,
                Some(Value::String(target)) => Some(checked_target(index, target)?),
                Some(_) => return Err(format!("actions[{index}]: target must be a string")),
            };
            let text = take_text(&mut fields, index, "type")?;
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Type { target, text }
        }
        "select" => {
            let target = take_target(&mut fields, index)?;
            let value = take_bounded_string(&mut fields, index, "value", MAX_BROWSER_SELECT_CHARS)?;
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Select { target, value }
        }
        "press" => {
            let key = take_bounded_string(&mut fields, index, "key", MAX_BROWSER_KEY_BYTES)?;
            if key.chars().any(char::is_whitespace) {
                return Err(format!("actions[{index}]: key must not contain whitespace"));
            }
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Press {
                key: key.to_owned(),
            }
        }
        "scroll" => {
            let target = match fields.remove("target") {
                None | Some(Value::Null) => None,
                Some(Value::String(target)) => Some(checked_target(index, target)?),
                Some(_) => return Err(format!("actions[{index}]: target must be a string")),
            };
            let direction: ScrollDirection = serde_json::from_value(
                fields
                    .remove("direction")
                    .ok_or_else(|| format!("actions[{index}]: kind \"scroll\" needs direction"))?,
            )
            .map_err(|_| format!("actions[{index}]: direction must be up, down, left, or right"))?;
            let amount = match fields.remove("amount") {
                None | Some(Value::Null) => 1,
                Some(value) => match value.as_u64() {
                    Some(amount @ 1..=10) => amount as u8,
                    _ => return Err(format!("actions[{index}]: amount must be 1 through 10")),
                },
            };
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Scroll {
                direction,
                amount,
                target,
            }
        }
        "upload" => {
            let target = take_target(&mut fields, index)?;
            let path = take_bounded_string(&mut fields, index, "path", MAX_BROWSER_PATH_BYTES)?;
            if path.chars().any(char::is_control) {
                return Err(format!(
                    "actions[{index}]: path contains a control character"
                ));
            }
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Upload { target, path }
        }
        "fill_secret" => {
            let target = take_target(&mut fields, index)?;
            let entry =
                take_bounded_string(&mut fields, index, "entry", neha::vault::MAX_NAME_BYTES)?;
            if entry.trim().is_empty() {
                return Err(format!("actions[{index}]: entry is empty"));
            }
            let field = match fields.remove("field") {
                None | Some(Value::Null) => None,
                Some(Value::String(field)) => {
                    if field.trim().is_empty() || field.len() > neha::vault::MAX_FIELD_KEY_BYTES {
                        return Err(format!("actions[{index}]: invalid field"));
                    }
                    Some(field)
                }
                Some(_) => return Err(format!("actions[{index}]: field must be a string")),
            };
            reject_extra(fields).map_err(|error| at(index, error))?;
            return Ok(BrowserStep::FillSecret {
                target,
                entry,
                field,
            });
        }
        "switch_tab" => {
            let tab_index = match fields.remove("index") {
                Some(Value::Number(number)) => number
                    .as_u64()
                    .filter(|value| *value < MAX_BROWSER_TABS as u64)
                    .ok_or_else(|| {
                        format!(
                            "actions[{index}]: tab index must be 0 through {}",
                            MAX_BROWSER_TABS - 1
                        )
                    })? as u32,
                Some(_) => return Err(format!("actions[{index}]: index must be an integer")),
                None => return Err(format!("actions[{index}]: kind \"switch_tab\" needs index")),
            };
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::SwitchTab { index: tab_index }
        }
        "back" => {
            reject_extra(fields).map_err(|error| at(index, error))?;
            BrowserAction::Back
        }
        other => {
            return Err(format!(
                "actions[{index}]: unknown browser action kind {other:?}"
            ));
        }
    };
    Ok(BrowserStep::Action(action))
}

/// Prefixes one parse error with the action entry it belongs to.
fn at(index: usize, error: String) -> String {
    format!("actions[{index}]: {error}")
}

/// Parses one top-level arguments object.
fn object(arguments: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(arguments).map_err(|error| error.to_string())? {
        Value::Object(fields) => Ok(fields),
        _ => Err("browser tool arguments must be an object".to_owned()),
    }
}

/// Refuses any top-level field a browser tool does not declare.
fn reject_extra(fields: Map<String, Value>) -> Result<(), String> {
    match fields.keys().next() {
        Some(key) => Err(format!("unexpected field {key:?}: {}", extra_hint(key))),
        None => Ok(()),
    }
}

fn extra_hint(_key: &str) -> &'static str {
    "a browser action accepts only the fields its kind uses"
}

/// Takes one required non-empty string field.
fn take_string(fields: &mut Map<String, Value>, key: &str) -> Result<String, String> {
    match fields.remove(key) {
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("browser tool needs {key}")),
    }
}

/// Accepts and drops the optional live-progress `summary` argument.
///
/// The schema bounds its length; parsing only refuses a non-string value.
fn take_summary(fields: &mut Map<String, Value>) -> Result<(), String> {
    match fields.remove("summary") {
        None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
        Some(_) => Err("summary must be a string".to_owned()),
    }
}

/// Takes one required bounded string field, refusing empty and overlong values.
fn take_bounded_string(
    fields: &mut Map<String, Value>,
    index: usize,
    key: &str,
    max_bytes: usize,
) -> Result<String, String> {
    let value = match fields.remove(key) {
        Some(Value::String(value)) => value,
        Some(_) => return Err(format!("actions[{index}]: {key} must be a string")),
        None => return Err(format!("actions[{index}]: action needs {key}")),
    };
    if value.is_empty() {
        return Err(format!("actions[{index}]: {key} is empty"));
    }
    if value.len() > max_bytes {
        return Err(format!(
            "actions[{index}]: {key} is larger than {max_bytes} bytes"
        ));
    }
    Ok(value)
}

/// Takes one required target ref and validates it.
fn take_target(fields: &mut Map<String, Value>, index: usize) -> Result<String, String> {
    match fields.remove("target") {
        Some(Value::String(target)) => checked_target(index, target),
        Some(_) => Err(format!("actions[{index}]: target must be a string")),
        None => Err(format!("actions[{index}]: action needs target")),
    }
}

/// Validates one `@eN` ref.
fn checked_target(index: usize, target: String) -> Result<String, String> {
    if target.len() > MAX_BROWSER_TARGET_BYTES || !valid_browser_ref(&target) {
        return Err(format!(
            "actions[{index}]: target must be a control ref from browser_snapshot, such as @e1"
        ));
    }
    Ok(target)
}

/// Takes the required bounded text for `fill` or `type`.
fn take_text(fields: &mut Map<String, Value>, index: usize, kind: &str) -> Result<String, String> {
    let text = match fields.remove("text") {
        Some(Value::String(text)) => text,
        Some(_) => return Err(format!("actions[{index}]: text must be a string")),
        None => return Err(format!("actions[{index}]: kind {kind:?} needs text")),
    };
    if text.chars().count() > MAX_TYPE_CHARS {
        return Err(format!(
            "actions[{index}]: the text is longer than {MAX_TYPE_CHARS} characters"
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{Call, SpaceCall, parse};

    fn parse_ok(arguments: Value) -> Call {
        parse("browser_act", &arguments.to_string()).expect("a valid browser_act call")
    }

    #[test]
    fn the_browser_schemas_declare_strict_bounded_tools() {
        let specs = specs();
        assert_eq!(specs.len(), 3);
        let act = &specs[2];
        assert_eq!(act.name, "browser_act");
        let actions = &act.parameters["properties"]["actions"];
        assert_eq!(actions["minItems"], 1);
        assert_eq!(actions["maxItems"], MAX_BROWSER_ACTIONS);
        assert_eq!(actions["items"]["additionalProperties"], false);
        assert_eq!(
            actions["items"]["properties"]["kind"]["enum"],
            json!([
                "click",
                "fill",
                "type",
                "select",
                "press",
                "scroll",
                "upload",
                "fill_secret",
                "switch_tab",
                "back"
            ])
        );
        let navigate = &specs[0];
        assert_eq!(navigate.name, "browser_navigate");
        assert_eq!(navigate.parameters["required"], json!(["url"]));
        assert_eq!(navigate.parameters["additionalProperties"], false);
        let snapshot = &specs[1];
        assert_eq!(snapshot.name, "browser_snapshot");
        assert_eq!(
            snapshot.parameters["properties"]["query"]["maxLength"],
            MAX_BROWSER_QUERY_BYTES
        );
    }

    #[test]
    fn browser_navigate_only_opens_http_and_https_urls() {
        assert_eq!(
            parse("browser_navigate", r#"{"url":"https://example.com/a?b=1"}"#).unwrap(),
            Call::Computer(Action::Screen {
                command: ScreenCommand::BrowserNavigate {
                    url: "https://example.com/a?b=1".to_owned(),
                },
            })
        );
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "about:blank",
            "chrome://settings",
            "//example.com",
            "http:///no-host",
            "https://",
            "http://exa mple.com",
        ] {
            let error = parse("browser_navigate", &json!({ "url": url }).to_string())
                .expect_err("a refused URL");
            assert!(!error.is_empty(), "{url} was accepted without a reason");
        }
        assert!(
            parse(
                "browser_navigate",
                r#"{"url":"https://example.com","extra":1}"#
            )
            .is_err()
        );
    }

    #[test]
    fn browser_snapshot_parses_an_optional_bounded_query() {
        assert_eq!(
            parse("browser_snapshot", "{}").unwrap(),
            Call::Computer(Action::Screen {
                command: ScreenCommand::BrowserSnapshot { query: None },
            })
        );
        assert_eq!(
            parse("browser_snapshot", r#"{"query":" Sign in "}"#).unwrap(),
            Call::Computer(Action::Screen {
                command: ScreenCommand::BrowserSnapshot {
                    query: Some("Sign in".to_owned()),
                },
            })
        );
        assert!(parse("browser_snapshot", r#"{"query":""}"#).is_err());
        assert!(
            parse(
                "browser_snapshot",
                &json!({"query": "x".repeat(MAX_BROWSER_QUERY_BYTES + 1)}).to_string()
            )
            .is_err()
        );
        assert!(parse("browser_snapshot", r#"{"query":"x","extra":true}"#).is_err());
    }

    #[test]
    fn browser_act_batches_every_action_and_resolves_secrets_in_the_space() {
        let Call::Space(SpaceCall::BrowserAct(batch)) = parse_ok(json!({"actions": [
            {"kind": "click", "target": "@e1"},
            {"kind": "fill", "target": "@e2", "text": "ada@example.com"},
            {"kind": "type", "target": "@e3", "text": "hello"},
            {"kind": "type", "text": "tail"},
            {"kind": "select", "target": "@e4", "value": "us"},
            {"kind": "press", "key": "Enter"},
            {"kind": "scroll", "direction": "down", "amount": 3},
            {"kind": "scroll", "direction": "right", "target": "@e5"},
            {"kind": "upload", "target": "@e6", "path": "notes/a.txt"},
            {"kind": "fill_secret", "target": "@e7", "entry": "amazon-login", "field": "password"},
            {"kind": "switch_tab", "index": 1},
            {"kind": "back"}
        ]})) else {
            panic!("browser_act is a Space call");
        };
        assert_eq!(batch.actions.len(), 12);
        assert!(matches!(
            &batch.actions[9],
            BrowserStep::FillSecret { target, entry, field }
                if target == "@e7" && entry == "amazon-login" && field.as_deref() == Some("password")
        ));
        assert!(matches!(
            &batch.actions[7],
            BrowserStep::Action(BrowserAction::Scroll {
                direction: ScrollDirection::Right,
                amount: 1,
                target: Some(target),
            }) if target == "@e5"
        ));
        assert!(matches!(
            &batch.actions[11],
            BrowserStep::Action(BrowserAction::Back)
        ));
    }

    #[test]
    fn browser_act_refuses_bad_shapes_bounds_and_extra_fields() {
        let error = |arguments: Value| {
            parse("browser_act", &arguments.to_string()).expect_err("a refused browser_act")
        };
        assert!(error(json!({"actions": []})).contains("at least one"));
        let too_many = (0..=MAX_BROWSER_ACTIONS)
            .map(|_| json!({"kind": "back"}))
            .collect::<Vec<_>>();
        assert!(error(json!({"actions": too_many})).contains("at most 24"));

        for (action, expected) in [
            (json!({"kind": "click"}), "needs target"),
            (json!({"kind": "click", "target": "button"}), "control ref"),
            (json!({"kind": "fill", "target": "@e1"}), "needs text"),
            (
                json!({"kind": "fill", "target": "@e1", "text": "x".repeat(MAX_TYPE_CHARS + 1)}),
                "longer than",
            ),
            (
                json!({"kind": "select", "target": "@e1", "value": ""}),
                "is empty",
            ),
            (json!({"kind": "press", "key": "ctrl a"}), "whitespace"),
            (
                json!({"kind": "scroll", "direction": "diagonal"}),
                "direction",
            ),
            (
                json!({"kind": "scroll", "direction": "down", "amount": 11}),
                "amount",
            ),
            (
                json!({"kind": "scroll", "direction": "down", "amount": 0}),
                "amount",
            ),
            (
                json!({"kind": "upload", "target": "@e1", "path": ""}),
                "is empty",
            ),
            (
                json!({"kind": "fill_secret", "target": "@e1", "entry": "  "}),
                "entry is empty",
            ),
            (
                json!({"kind": "switch_tab", "index": MAX_BROWSER_TABS}),
                "tab index",
            ),
            (json!({"kind": "back", "target": "@e1"}), "unexpected field"),
            (
                json!({"kind": "click", "target": "@e1", "sneaky": true}),
                "unexpected field",
            ),
            (json!({"kind": "jump"}), "unknown browser action kind"),
            (json!({"target": "@e1"}), "needs kind"),
        ] {
            let message = error(json!({"actions": [{"kind": "back"}, action]}));
            assert!(
                message.starts_with("actions[1]:") && message.contains(expected),
                "{action}: {message}"
            );
        }
        for top in [
            json!({}),
            json!({"actions": [{"kind": "back"}], "observe": true}),
            json!({"actions": "back"}),
        ] {
            assert!(!error(top).is_empty());
        }
    }
}
