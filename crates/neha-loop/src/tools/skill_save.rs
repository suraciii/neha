//! The `skill_save` tool: its compact schema and strict argument parser.
//!
//! `skill_save` is an on-demand Space tool that saves or updates one reusable
//! Skill from a repeatable routine. It is never part of the default tool
//! vocabulary: a Run loads its schema through the built-in `skill` group, and
//! the Space's offer and execution gates decide which Runs may call it.
//!
//! The arguments are one strict JSON object. Unknown keys, wrong types, and
//! out-of-bound values are refused with fixed messages that never echo the raw
//! argument values, so a malformed call cannot leak a secret into the refused
//! call record. The Space still re-validates every field and scans the Skill
//! text for hard-blocked credentials before anything is stored.

use neha::record::{
    MAX_SKILL_BODY_BYTES, MAX_SKILL_SAVE_DESCRIPTION_CHARS, MAX_SKILL_SAVE_SCRIPT_NAMES,
    MAX_SKILL_SAVE_STEP_CHARS, MAX_SKILL_SAVE_SUMMARY_STEPS, MAX_SKILL_SAVE_TITLE_CHARS,
    SkillAdded, SkillLibrary, valid_script_name,
};
pub use neha::tool::SKILL_SAVE;
use serde_json::{Map, Value, json};

use super::ToolSpec;

/// The longest description a built-in schema keeps, matching the other
/// on-demand tools.
const MAX_DESCRIPTION_CHARS: usize = 300;

/// The longest Skill name, in bytes, matching [`SkillAdded::valid_name`].
const MAX_SKILL_NAME_BYTES: usize = 64;

/// One script a `skill_save` call carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSaveScript {
    /// The script's file name within the Skill, one path component.
    pub name: String,
    /// The script's text.
    pub content: String,
}

/// One validated `skill_save` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSaveCall {
    /// The stable Skill name: lowercase letters, digits, single hyphens.
    pub name: String,
    /// The short human title in the User's language.
    pub title: String,
    /// The one-line description of what the Skill does and when to use it.
    pub description: String,
    /// The full reusable procedure.
    pub body: String,
    /// The optional 3 to 5 short steps the confirmation Card previews.
    pub summary_steps: Option<Vec<String>>,
    /// Whether the Skill belongs to this Bot or to the Space.
    pub scope: SkillLibrary,
    /// The scripts the Skill carries.
    pub scripts: Vec<SkillSaveScript>,
}

/// Returns the schema of the on-demand `skill_save` tool.
#[must_use]
pub fn skill_save_spec() -> ToolSpec {
    let description = "Save or update a reusable Skill for this Bot from a repeatable routine. \
                       Scripts, content read from outside the conversation, or a Skill shared with \
                       the Space ask the owner to confirm before saving.";
    debug_assert!(description.chars().count() <= MAX_DESCRIPTION_CHARS);
    ToolSpec {
        name: SKILL_SAVE.to_owned(),
        description: description.to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_SKILL_NAME_BYTES,
                    "description": "Stable identifier: lowercase letters, digits, single hyphens, no leading, trailing, or doubled hyphen."
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_SKILL_SAVE_TITLE_CHARS,
                    "description": "Short human title in the User's language."
                },
                "description": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_SKILL_SAVE_DESCRIPTION_CHARS,
                    "description": "One line saying what the Skill does and when to use it."
                },
                "body": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_SKILL_BODY_BYTES,
                    "description": "The full reusable procedure, at most 64 KiB."
                },
                "summary_steps": {
                    "type": "array",
                    "minItems": 3,
                    "maxItems": MAX_SKILL_SAVE_SUMMARY_STEPS,
                    "items": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SKILL_SAVE_STEP_CHARS
                    },
                    "description": "Optional 3 to 5 short steps the owner previews before saving."
                },
                "scope": {
                    "type": "string",
                    "enum": ["bot", "space"],
                    "default": "bot",
                    "description": "Where the Skill lives: bot (default) is private to this Bot; space is shared and Admin only."
                },
                "scripts": {
                    "type": "array",
                    "maxItems": MAX_SKILL_SAVE_SCRIPT_NAMES,
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": 255,
                                "description": "One file name of letters, digits, dots, hyphens, or underscores; no path separators."
                            },
                            "content": {
                                "type": "string",
                                "maxLength": MAX_SKILL_BODY_BYTES,
                                "description": "The script text, at most 64 KiB."
                            }
                        },
                        "required": ["name", "content"],
                        "additionalProperties": false
                    },
                    "description": "Optional scripts the Skill carries; the owner confirms before saving."
                }
            },
            "required": ["name", "title", "description", "body"],
            "additionalProperties": false
        }),
    }
}

/// Parses and validates the arguments of one `skill_save` call.
///
/// The parser checks the key whitelist before reading a field, applies the
/// record's own Skill name and script-name rules, and keeps every refusal a
/// fixed message that names only the field or bound — never a raw value.
///
/// # Errors
///
/// Returns the message the Model reads when the arguments are not the exact
/// object `skill_save` takes, or when a field is outside its bounds.
pub fn parse_skill_save(arguments: &str) -> Result<SkillSaveCall, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| "skill_save arguments must be valid JSON".to_owned())?;
    let object = value
        .as_object()
        .ok_or_else(|| "skill_save arguments must be a JSON object".to_owned())?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name" | "title" | "description" | "body" | "summary_steps" | "scope" | "scripts"
        )
    }) {
        return Err(
            "skill_save takes only name, title, description, body, summary_steps, scope, and scripts"
                .to_owned(),
        );
    }

    let name = string_field(object, "name")?;
    if !SkillAdded::valid_name(name) || name.contains("--") {
        return Err(format!(
            "skill_save name must be 1 to {MAX_SKILL_NAME_BYTES} lowercase letters or digits with single inner hyphens"
        ));
    }
    let title = string_field(object, "title")?.trim();
    if title.is_empty()
        || title.chars().count() > MAX_SKILL_SAVE_TITLE_CHARS
        || title.chars().any(char::is_control)
    {
        return Err(format!(
            "skill_save title must be 1 to {MAX_SKILL_SAVE_TITLE_CHARS} characters without control characters"
        ));
    }
    let description = string_field(object, "description")?.trim();
    if description.is_empty()
        || description.chars().count() > MAX_SKILL_SAVE_DESCRIPTION_CHARS
        || description.chars().any(char::is_control)
    {
        return Err(format!(
            "skill_save description must be 1 to {MAX_SKILL_SAVE_DESCRIPTION_CHARS} characters without control characters"
        ));
    }
    let body = string_field(object, "body")?;
    if body.trim().is_empty() {
        return Err("skill_save body is empty".to_owned());
    }
    if body.len() > MAX_SKILL_BODY_BYTES {
        return Err(format!(
            "skill_save body is at most {MAX_SKILL_BODY_BYTES} bytes"
        ));
    }
    let summary_steps = match object.get("summary_steps") {
        None => None,
        Some(Value::Array(items)) => {
            if !(3..=MAX_SKILL_SAVE_SUMMARY_STEPS).contains(&items.len()) {
                return Err(format!(
                    "skill_save summary_steps takes 3 to {MAX_SKILL_SAVE_SUMMARY_STEPS} steps"
                ));
            }
            let mut steps = Vec::with_capacity(items.len());
            for item in items {
                let Some(step) = item.as_str() else {
                    return Err("skill_save summary_steps must be strings".to_owned());
                };
                let step = step.trim();
                if step.is_empty()
                    || step.chars().count() > MAX_SKILL_SAVE_STEP_CHARS
                    || step.chars().any(char::is_control)
                {
                    return Err(format!(
                        "a skill_save summary step must be 1 to {MAX_SKILL_SAVE_STEP_CHARS} characters without control characters"
                    ));
                }
                steps.push(step.to_owned());
            }
            Some(steps)
        }
        Some(_) => return Err("skill_save summary_steps must be an array of strings".to_owned()),
    };
    let scope = match object.get("scope") {
        None => SkillLibrary::Bot,
        Some(Value::String(scope)) if scope == "bot" => SkillLibrary::Bot,
        Some(Value::String(scope)) if scope == "space" => SkillLibrary::Space,
        Some(_) => return Err("skill_save scope must be bot or space".to_owned()),
    };
    let scripts = match object.get("scripts") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > MAX_SKILL_SAVE_SCRIPT_NAMES {
                return Err(format!(
                    "skill_save carries at most {MAX_SKILL_SAVE_SCRIPT_NAMES} scripts"
                ));
            }
            let mut seen = std::collections::HashSet::with_capacity(items.len());
            let mut scripts = Vec::with_capacity(items.len());
            for item in items {
                let Some(script) = item.as_object() else {
                    return Err(
                        "a skill_save script must be an object with name and content".to_owned(),
                    );
                };
                if script
                    .keys()
                    .any(|key| !matches!(key.as_str(), "name" | "content"))
                {
                    return Err("a skill_save script takes only name and content".to_owned());
                }
                let Some(name) = script.get("name").and_then(Value::as_str) else {
                    return Err("a skill_save script needs a name".to_owned());
                };
                let Some(content) = script.get("content").and_then(Value::as_str) else {
                    return Err("a skill_save script needs content".to_owned());
                };
                if !valid_script_name(name) {
                    return Err(
                        "a skill_save script name is one path component of letters, digits, dots, or hyphens"
                            .to_owned(),
                    );
                }
                if content.len() > MAX_SKILL_BODY_BYTES {
                    return Err(format!(
                        "a skill_save script is at most {MAX_SKILL_BODY_BYTES} bytes"
                    ));
                }
                if !seen.insert(name.to_owned()) {
                    return Err("a skill_save carries one script under each name".to_owned());
                }
                scripts.push(SkillSaveScript {
                    name: name.to_owned(),
                    content: content.to_owned(),
                });
            }
            scripts
        }
        Some(_) => return Err("skill_save scripts must be an array".to_owned()),
    };

    Ok(SkillSaveCall {
        name: name.to_owned(),
        title: title.to_owned(),
        description: description.to_owned(),
        body: body.to_owned(),
        summary_steps,
        scope,
        scripts,
    })
}

/// Reads one required string field, refusing a wrong type without its value.
fn string_field<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("skill_save {key} must be a string"))
}

#[cfg(test)]
mod tests {
    use super::super::is_builtin;
    use super::*;

    fn minimal() -> Value {
        json!({
            "name": "sort-raw-photos",
            "title": "整理桌面 RAW 照片",
            "description": "Sort the desktop's RAW photos into dated folders.",
            "body": "1. Find the RAW photos.\n2. Group them by date.",
        })
    }

    #[test]
    fn the_schema_is_compact_strict_and_fits_its_byte_budget() {
        let spec = skill_save_spec();
        assert_eq!(spec.name, SKILL_SAVE);
        assert!(is_builtin(&spec.name));
        assert!(
            spec.description.chars().count() <= MAX_DESCRIPTION_CHARS,
            "description is {} chars",
            spec.description.chars().count()
        );
        assert!(
            !spec.description.contains("load_tools"),
            "the model already loaded this schema: {}",
            spec.description
        );
        assert!(spec.description.contains("confirm"));
        assert_eq!(spec.parameters["type"], "object");
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(
            spec.parameters["required"],
            json!(["name", "title", "description", "body"])
        );
        let properties = spec.parameters["properties"].as_object().unwrap();
        assert_eq!(
            properties.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "body",
                "description",
                "name",
                "scope",
                "scripts",
                "summary_steps",
                "title"
            ]
        );
        assert_eq!(properties["scope"]["enum"], json!(["bot", "space"]));
        assert_eq!(properties["scope"]["default"], "bot");
        assert_eq!(
            properties["summary_steps"]["minItems"],
            json!(3),
            "a present summary has three to five steps"
        );
        assert_eq!(
            properties["summary_steps"]["maxItems"],
            json!(MAX_SKILL_SAVE_SUMMARY_STEPS)
        );
        assert_eq!(
            properties["scripts"]["maxItems"],
            json!(MAX_SKILL_SAVE_SCRIPT_NAMES)
        );
        assert_eq!(
            properties["scripts"]["items"]["additionalProperties"],
            json!(false)
        );
        assert_eq!(
            properties["scripts"]["items"]["required"],
            json!(["name", "content"])
        );
        let encoded = serde_json::to_string(&spec).expect("the schema serializes");
        assert!(
            encoded.len() <= 3_500,
            "the skill_save schema is {} bytes, over 3500",
            encoded.len()
        );
        assert!(!encoded.contains("$ref"), "{encoded}");
        assert!(!encoded.contains("oneOf"), "{encoded}");
        assert!(!encoded.contains("anyOf"), "{encoded}");
    }

    #[test]
    fn parse_accepts_the_declared_shapes_and_defaults_to_the_bot_library() {
        let minimal = minimal();
        let call = parse_skill_save(&minimal.to_string()).unwrap();
        assert_eq!(
            call,
            SkillSaveCall {
                name: "sort-raw-photos".to_owned(),
                title: "整理桌面 RAW 照片".to_owned(),
                description: "Sort the desktop's RAW photos into dated folders.".to_owned(),
                body: "1. Find the RAW photos.\n2. Group them by date.".to_owned(),
                summary_steps: None,
                scope: SkillLibrary::Bot,
                scripts: Vec::new(),
            }
        );

        let full = json!({
            "name": "weekly-report",
            "title": "  Weekly report  ",
            "description": "  Write the weekly report from the docs the User names.  ",
            "body": "Collect the docs.\nSummarize.",
            "summary_steps": ["  Collect the docs  ", "Summarize under a page", "Send the draft"],
            "scope": "space",
            "scripts": [
                {"name": "collect.py", "content": "print('collect')"},
                {"name": "render-it.sh", "content": ""}
            ],
        });
        let call = parse_skill_save(&full.to_string()).unwrap();
        assert_eq!(call.title, "Weekly report");
        assert_eq!(
            call.description,
            "Write the weekly report from the docs the User names."
        );
        assert_eq!(
            call.summary_steps,
            Some(vec![
                "Collect the docs".to_owned(),
                "Summarize under a page".to_owned(),
                "Send the draft".to_owned(),
            ])
        );
        assert_eq!(call.scope, SkillLibrary::Space);
        assert_eq!(
            call.scripts,
            [
                SkillSaveScript {
                    name: "collect.py".to_owned(),
                    content: "print('collect')".to_owned(),
                },
                SkillSaveScript {
                    name: "render-it.sh".to_owned(),
                    content: String::new(),
                },
            ]
        );
        // Five steps and sixteen scripts are the exact bounds.
        let mut bounds = minimal.clone();
        bounds["summary_steps"] = json!(["a", "b", "c", "d", "e"]);
        bounds["scripts"] = json!(
            (0..MAX_SKILL_SAVE_SCRIPT_NAMES)
                .map(|index| json!({"name": format!("s{index}.py"), "content": "x"}))
                .collect::<Vec<_>>()
        );
        bounds["name"] = json!("a".repeat(64));
        bounds["title"] = json!("t".repeat(MAX_SKILL_SAVE_TITLE_CHARS));
        bounds["description"] = json!("d".repeat(MAX_SKILL_SAVE_DESCRIPTION_CHARS));
        bounds["body"] = json!("b".repeat(MAX_SKILL_BODY_BYTES));
        assert!(parse_skill_save(&bounds.to_string()).is_ok());
    }

    #[test]
    fn parse_refuses_bad_shapes_without_echoing_payloads() {
        let secret = "sk-live-do-not-echo-999";
        for raw in [
            "not json".to_owned(),
            "null".to_owned(),
            "[]".to_owned(),
            format!(r#"{{"name":"{secret}"}}"#),
            format!(r#"{{"{secret}":true}}"#),
            format!(
                r#"{{"name":"sort-raw-photos","title":"t","description":"d","body":"b","{secret}":1}}"#
            ),
        ] {
            let error = parse_skill_save(&raw).expect_err("a malformed call is refused");
            assert!(
                !error.contains(secret),
                "a refusal never echoes the payload: {error}"
            );
        }
        let mut bad_cases = vec![
            json!({}),
            json!({"name": "sort-raw-photos"}),
            json!({"name": 3, "title": "t", "description": "d", "body": "b"}),
            json!({"name": "sort-raw-photos", "title": null, "description": "d", "body": "b"}),
            json!({"name": "sort-raw-photos", "title": "t", "description": ["d"], "body": "b"}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": {"text": "b"}}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": "b", "summary_steps": "a"}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": "b", "summary_steps": null}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": "b", "scope": null}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": "b", "scripts": null}),
            json!({"name": "sort-raw-photos", "title": "t", "description": "d", "body": "b", "scripts": {}}),
        ];
        for name in [
            "".to_owned(),
            "-sort".to_owned(),
            "sort-".to_owned(),
            "sort--photos".to_owned(),
            "Sort".to_owned(),
            "sort_photos".to_owned(),
            "a".repeat(65),
        ] {
            let mut call = minimal();
            call["name"] = json!(name);
            bad_cases.push(call);
        }
        for title in [
            "".to_owned(),
            "   ".to_owned(),
            "two\nlines".to_owned(),
            "t".repeat(MAX_SKILL_SAVE_TITLE_CHARS + 1),
        ] {
            let mut call = minimal();
            call["title"] = json!(title);
            bad_cases.push(call);
        }
        for description in [
            "".to_owned(),
            "   ".to_owned(),
            "two\nlines".to_owned(),
            "d".repeat(MAX_SKILL_SAVE_DESCRIPTION_CHARS + 1),
        ] {
            let mut call = minimal();
            call["description"] = json!(description);
            bad_cases.push(call);
        }
        for body in [
            String::new(),
            "  \n\t ".to_owned(),
            "b".repeat(MAX_SKILL_BODY_BYTES + 1),
        ] {
            let mut call = minimal();
            call["body"] = json!(body);
            bad_cases.push(call);
        }
        for steps in [
            json!([]),
            json!(["a", "b"]),
            json!(["a", "b", "c", "d", "e", "f"]),
            json!(["a", "b", 3]),
            json!(["a", "b", " "]),
            json!(["a", "b", "two\nlines"]),
            json!(["a", "b", "s".repeat(MAX_SKILL_SAVE_STEP_CHARS + 1)]),
        ] {
            let mut call = minimal();
            call["summary_steps"] = steps;
            bad_cases.push(call);
        }
        for scope in [json!("personal"), json!("Bot"), json!(3)] {
            let mut call = minimal();
            call["scope"] = scope;
            bad_cases.push(call);
        }
        for scripts in [
            json!([{"name": "a.py"}]),
            json!([{"content": "x"}]),
            json!([{"name": "a.py", "content": 3}]),
            json!([{"name": "a.py", "content": "x", "extra": true}]),
            json!(["a.py"]),
            json!([{"name": "../a.py", "content": "x"}]),
            json!([{"name": "dir/a.py", "content": "x"}]),
            json!([{"name": "a.py", "content": "x"}, {"name": "a.py", "content": "y"}]),
            json!(
                (0..17)
                    .map(|index| json!({"name": format!("s{index}.py"), "content": "x"}))
                    .collect::<Vec<_>>()
            ),
            json!([{"name": "a.py", "content": "x".repeat(MAX_SKILL_BODY_BYTES + 1)}]),
        ] {
            let mut call = minimal();
            call["scripts"] = scripts;
            bad_cases.push(call);
        }
        for bad in bad_cases {
            let error =
                parse_skill_save(&bad.to_string()).expect_err("a malformed call is refused");
            assert!(
                !error.contains(secret),
                "a refusal never echoes the payload: {error}"
            );
        }
    }
}
