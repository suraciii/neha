//! The Bot template curation tools.
//!
//! `bot_template_inspect` reads the whitelisted source of a Bot's shareable
//! configuration: its own fields, the owner-scope Guidelines, the enabled
//! custom skills (body, references, scripts), the enabled plugins, and the
//! counts of what stays out. It never reads notes, other memories, chat
//! history, Files, Pages, Computer data, or the Vault.
//!
//! `bot_template_stage` takes the curated `BotTemplate` JSON the Bot assembled
//! from that source. The Space validates and scans it, stores the canonical
//! `.neha-bot` bytes under their digest, and stages a `bot_template` Card in
//! the same append as the tool result. A hard-blocked credential is refused
//! with the paths to rewrite; soft warnings are allowed and surfaced on the
//! Card for the User to review.
//!
//! Both tools are offered only to a non-Primary Bot's owner in an attended,
//! untainted 1:1 Chat Run; the offer and the execution gate live in the
//! Space runtime, not here.

pub use neha::tool::{BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE};
use serde_json::{Value, json};

use super::ToolSpec;

/// The most excluded entries one `bot_template_stage` call may report.
const MAX_EXCLUDED_COUNT: u32 = 10_000;

/// The longest description a built-in schema keeps, matching the other
/// on-demand tools.
const MAX_DESCRIPTION_CHARS: usize = 300;

/// Returns the schema of the built-in `bot_template_inspect` tool.
#[must_use]
pub fn bot_template_inspect_spec() -> ToolSpec {
    let description = "Read this Bot's template source: name, description, picture, \
                       instructions, owner-scope guidelines, enabled custom skills with \
                       references and scripts, enabled plugins, and excluded counts. \
                       Read-only; never returns notes, chat history, Files, Vault, or \
                       Computer data.";
    debug_assert!(description.chars().count() <= MAX_DESCRIPTION_CHARS);
    ToolSpec {
        name: BOT_TEMPLATE_INSPECT.to_owned(),
        description: description.to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
    }
}

/// Returns the schema of the built-in `bot_template_stage` tool.
#[must_use]
pub fn bot_template_stage_spec() -> ToolSpec {
    let description = "Validate, scan, and stage a curated Bot template draft Card. \
                       Pass the full BotTemplate v1 JSON object in `template` and the \
                       `excluded_notes` and `excluded_plugins` counts; a hard-blocked \
                       credential returns the paths to rewrite.";
    debug_assert!(description.chars().count() <= MAX_DESCRIPTION_CHARS);
    ToolSpec {
        name: BOT_TEMPLATE_STAGE.to_owned(),
        description: description.to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "template": {
                    "type": "object",
                    "description": "The BotTemplate v1 JSON object: format, version, name, description, and optional picture, instructions, guidelines, starter_prompts, skills, recommended_plugins, and setup_notes. Omit optional fields that are null."
                },
                "excluded_notes": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_EXCLUDED_COUNT,
                    "description": "How many active note entries were left out; default 0."
                },
                "excluded_plugins": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_EXCLUDED_COUNT,
                    "description": "How many installed Space plugins were not included; default 0."
                }
            },
            "required": ["template"],
            "additionalProperties": false
        }),
    }
}

/// Both Bot template tools, in the order they are offered.
#[must_use]
pub fn bot_template_specs() -> [ToolSpec; 2] {
    [bot_template_inspect_spec(), bot_template_stage_spec()]
}

/// What one Bot template tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotTemplateToolCall {
    /// Read the whitelisted template source.
    Inspect,
    /// Stage one curated template draft.
    Stage {
        /// The `BotTemplate` object the Bot assembled.
        template: Value,
        /// How many note entries stayed out of the template.
        excluded_notes: u32,
        /// How many installed Space plugins stayed out of the template.
        excluded_plugins: u32,
    },
}

/// Parses and validates the arguments of one Bot template tool call.
///
/// Both tools take one strict JSON object; `bot_template_inspect` takes no
/// fields and `bot_template_stage` takes only its declared fields. Refusals
/// never echo raw argument keys or values so a malformed call cannot leak a
/// secret into the refused-call record.
///
/// # Errors
///
/// Returns the message the Model reads when the name is not a Bot template
/// tool or the arguments are not the exact object the tool takes.
pub fn parse_bot_template_tool(name: &str, arguments: &str) -> Result<BotTemplateToolCall, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| "bot template tool arguments must be valid JSON".to_owned())?;
    let object = value
        .as_object()
        .ok_or_else(|| "bot template tool arguments must be a JSON object".to_owned())?;
    match name {
        BOT_TEMPLATE_INSPECT => {
            if !object.is_empty() {
                return Err("bot_template_inspect takes no arguments".to_owned());
            }
            Ok(BotTemplateToolCall::Inspect)
        }
        BOT_TEMPLATE_STAGE => {
            if object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "template" | "excluded_notes" | "excluded_plugins"
                )
            }) {
                return Err(
                    "bot_template_stage takes only template, excluded_notes, and excluded_plugins"
                        .to_owned(),
                );
            }
            let template = object
                .get("template")
                .ok_or_else(|| "bot_template_stage needs a template object".to_owned())?;
            if !template.is_object() {
                return Err("bot_template_stage template must be a JSON object".to_owned());
            }
            let count = |key: &str| -> Result<u32, String> {
                let Some(value) = object.get(key) else {
                    return Ok(0);
                };
                let Some(count) = value.as_u64() else {
                    return Err(format!(
                        "bot_template_stage {key} must be an integer from 0 to {MAX_EXCLUDED_COUNT}"
                    ));
                };
                u32::try_from(count)
                    .ok()
                    .filter(|count| *count <= MAX_EXCLUDED_COUNT)
                    .ok_or_else(|| {
                        format!(
                            "bot_template_stage {key} must be an integer from 0 to {MAX_EXCLUDED_COUNT}"
                        )
                    })
            };
            Ok(BotTemplateToolCall::Stage {
                template: template.clone(),
                excluded_notes: count("excluded_notes")?,
                excluded_plugins: count("excluded_plugins")?,
            })
        }
        _ => Err(format!("unknown bot template tool {name:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::is_builtin;
    use super::*;

    #[test]
    fn the_specs_are_strict_compact_and_bounded() {
        let inspect = bot_template_inspect_spec();
        assert_eq!(inspect.name, BOT_TEMPLATE_INSPECT);
        assert_eq!(inspect.parameters["type"], "object");
        assert_eq!(inspect.parameters["additionalProperties"], false);
        assert!(
            inspect.parameters["properties"]
                .as_object()
                .is_some_and(serde_json::Map::is_empty),
            "inspect takes no arguments: {}",
            inspect.parameters
        );
        let stage = bot_template_stage_spec();
        assert_eq!(stage.name, BOT_TEMPLATE_STAGE);
        assert_eq!(stage.parameters["type"], "object");
        assert_eq!(stage.parameters["additionalProperties"], false);
        assert_eq!(stage.parameters["required"], json!(["template"]));
        assert_eq!(stage.parameters["properties"]["template"]["type"], "object");
        assert_eq!(
            stage.parameters["properties"]["excluded_notes"]["maximum"],
            json!(MAX_EXCLUDED_COUNT)
        );
        assert_eq!(
            stage.parameters["properties"]["excluded_plugins"]["minimum"],
            json!(0)
        );
        for spec in bot_template_specs() {
            assert!(is_builtin(&spec.name), "{} is a built-in", spec.name);
            assert!(
                spec.description.chars().count() <= MAX_DESCRIPTION_CHARS,
                "{} description is {} chars",
                spec.name,
                spec.description.chars().count()
            );
            assert!(
                !serde_json::to_string(&spec).unwrap().contains("$ref"),
                "{} stays free of $ref",
                spec.name
            );
        }
    }

    #[test]
    fn parse_accepts_the_declared_shapes_and_defaults_counts() {
        assert_eq!(
            parse_bot_template_tool(BOT_TEMPLATE_INSPECT, "{}").unwrap(),
            BotTemplateToolCall::Inspect
        );
        let template = json!({"format": "neha-bot-template", "version": 1});
        assert_eq!(
            parse_bot_template_tool(
                BOT_TEMPLATE_STAGE,
                &json!({"template": template}).to_string()
            )
            .unwrap(),
            BotTemplateToolCall::Stage {
                template: template.clone(),
                excluded_notes: 0,
                excluded_plugins: 0,
            }
        );
        assert_eq!(
            parse_bot_template_tool(
                BOT_TEMPLATE_STAGE,
                &json!({"template": template, "excluded_notes": 12, "excluded_plugins": 9})
                    .to_string()
            )
            .unwrap(),
            BotTemplateToolCall::Stage {
                template,
                excluded_notes: 12,
                excluded_plugins: 9,
            }
        );
    }

    #[test]
    fn parse_refuses_bad_shapes_without_echoing_payloads() {
        let secret = "sk-live-do-not-echo-999";
        assert!(parse_bot_template_tool(BOT_TEMPLATE_INSPECT, r#"{"extra":1}"#).is_err());
        assert!(parse_bot_template_tool(BOT_TEMPLATE_INSPECT, "null").is_err());
        assert!(parse_bot_template_tool(BOT_TEMPLATE_INSPECT, "not json").is_err());
        for bad in [
            json!({}),
            json!({"template": []}),
            json!({"template": "text"}),
            json!({"template": null}),
            json!({"template": {}, "excluded_notes": -1}),
            json!({"template": {}, "excluded_notes": 1.5}),
            json!({"template": {}, "excluded_notes": "3"}),
            json!({"template": {}, "excluded_notes": null}),
            json!({"template": {}, "excluded_plugins": 10_001}),
            json!({"template": {}, "template_extra": {"note": secret}}),
        ] {
            let error = parse_bot_template_tool(BOT_TEMPLATE_STAGE, &bad.to_string())
                .expect_err("a malformed stage call is refused");
            assert!(
                !error.contains(secret),
                "a refusal never echoes the payload: {error}"
            );
        }
        for raw in [
            format!(r#"{{"template":{{"note":"{secret}"}},"{secret}":1}}"#),
            format!(r#"{{"template":"{secret}"}}"#),
            format!(r#"{{"{secret}":true}}"#),
            secret.to_owned(),
        ] {
            let error = parse_bot_template_tool(BOT_TEMPLATE_STAGE, &raw)
                .expect_err("a malformed stage call is refused");
            assert!(
                !error.contains(secret),
                "a refusal never echoes the payload: {error}"
            );
        }
        assert!(parse_bot_template_tool("other", "{}").is_err());
    }
}
