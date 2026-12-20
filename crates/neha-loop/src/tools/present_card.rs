//! The `present_card` built-in presentation tool.
//!
//! It presents one quiet, data-only structured Card in the conversation using
//! Neha's closed catalog of nine paper-ink primitives (`row`, `divider`,
//! `text`, `metric`, `detail`, `badge`, `meter`, `tabs`, `fold`) and up to
//! three declarative footer actions (`prompt`, `copy`). It touches no
//! Computer, asks no approval, and carries no executable code, raw HTML,
//! remote images, or unsafe URL schemes.

use neha::record::{
    MAX_VIEW_CARD_ACTIONS, MAX_VIEW_CARD_LABEL_CHARS, MAX_VIEW_CARD_NOTE_CHARS,
    MAX_VIEW_CARD_SUBTITLE_CHARS, MAX_VIEW_CARD_TEXT_CHARS, MAX_VIEW_CARD_TITLE_CHARS,
    ViewCardInput,
};
use serde_json::{Value, json};

use super::ToolSpec;

/// The built-in declarative presentational Card tool.
pub const PRESENT_CARD: &str = "present_card";

/// Returns the schema of the built-in `present_card` tool.
///
/// Like `screen_act` and `app_act`, the node union uses a single flat
/// discriminated object instead of nested `oneOf` expansion or recursive
/// `$ref`, keeping prompt token overhead small and portable across every
/// Provider while `parse` enforces the exact typed Rust schema.
#[must_use]
pub fn present_card_spec() -> ToolSpec {
    ToolSpec {
        name: PRESENT_CARD.to_owned(),
        description: "Show a compact structured Card for key metrics, comparisons, tabs, or \
                      collapsible details. Use plain Markdown for ordinary answers and a Page \
                      for full shareable reports. At most 2 Cards/Run, 32 nodes; `prompt` \
                      pre-fills the composer."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_VIEW_CARD_TITLE_CHARS
                },
                "subtitle": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_VIEW_CARD_SUBTITLE_CHARS
                },
                "body": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Ordered nodes (max 32 total, depth 4). Kinds: divider; text{text,muted?}; metric{label,value,note?,tone?:neutral|success|danger}; detail{label,value,note?}; badge{label,tone?:neutral|accent|subtle|success|warning|danger}; meter{label,value,max,value_text?,tone?:accent|success|danger}; row{items:[2-4 nodes, no row/tabs]}; tabs{items:[2-5 {label,body}, no nested tabs]}; fold{title,body,default_open?, no nested fold/tabs}.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": ["row", "divider", "text", "metric", "detail", "badge", "meter", "tabs", "fold"]
                            },
                            "text": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_TEXT_CHARS},
                            "muted": {"type": "boolean"},
                            "label": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_LABEL_CHARS},
                            "value": {"oneOf": [{"type": "string"}, {"type": "number"}]},
                            "max": {"type": "number", "exclusiveMinimum": 0},
                            "value_text": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_NOTE_CHARS},
                            "note": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_NOTE_CHARS},
                            "tone": {"type": "string", "enum": ["neutral", "accent", "subtle", "success", "warning", "danger"]},
                            "title": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_LABEL_CHARS},
                            "default_open": {"type": "boolean"},
                            "items": {"type": "array", "minItems": 2, "items": {"type": "object"}},
                            "body": {"type": "array", "minItems": 1, "items": {"type": "object"}}
                        },
                        "required": ["kind"],
                        "additionalProperties": false
                    }
                },
                "actions": {
                    "type": "array",
                    "maxItems": MAX_VIEW_CARD_ACTIONS,
                    "description": "Optional footer actions: prompt{text} (single-line <=80 chars) fills the composer; copy{label,text} copies text.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {"type": "string", "enum": ["prompt", "copy"]},
                            "label": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_LABEL_CHARS},
                            "text": {"type": "string", "minLength": 1, "maxLength": MAX_VIEW_CARD_TEXT_CHARS}
                        },
                        "required": ["kind", "text"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["title", "body"],
            "additionalProperties": false
        }),
    }
}

/// Parses and validates one `present_card` call strictly.
pub fn parse(arguments: &str) -> Result<ViewCardInput, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("present_card arguments must be a JSON object".to_owned());
    }
    ViewCardInput::parse_and_normalize(&value).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_is_strict_compact_and_avoids_recursive_refs() {
        let spec = present_card_spec();
        assert_eq!(spec.name, PRESENT_CARD);
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters["required"], json!(["title", "body"]));
        let serialized = serde_json::to_string(&spec).expect("serializes");
        assert!(
            !serialized.contains("$ref"),
            "tool schema stays free of $ref for provider portability"
        );
        assert!(
            serialized.len() <= 2_400,
            "present_card schema must stay compact across every turn (was {} bytes)",
            serialized.len()
        );
    }

    #[test]
    fn parse_accepts_normalized_card_and_refuses_invalid_inputs() {
        let valid = json!({
            "title": " Release check ",
            "subtitle": "  v2.0 candidate  ",
            "body": [
                {"kind": "row", "items": [
                    {"kind": "metric", "label": " Tests ", "value": " 100% ", "tone": "success"},
                    {"kind": "badge", "label": " Ready ", "tone": "accent"}
                ]},
                {"kind": "detail", "label": "Branch", "value": "main"},
                {"kind": "meter", "label": "Quota", "value": 4, "max": 10, "value_text": "40%"},
                {"kind": "fold", "title": "Notes", "body": [
                    {"kind": "text", "text": "Line 1\r\nLine 2"}
                ]}
            ],
            "actions": [
                {"kind": "prompt", "text": " Run release checks "},
                {"kind": "copy", "label": " Copy ", "text": "Ready for release"}
            ]
        });
        let parsed = parse(&valid.to_string()).expect("valid card parses");
        assert_eq!(parsed.title, "Release check");
        assert_eq!(parsed.subtitle.as_deref(), Some("v2.0 candidate"));
        assert_eq!(parsed.actions.len(), 2);

        for bad in [
            "not json",
            "[]",
            r#"{"title":"Empty","body":[]}"#,
            r#"{"title":"BlankSub","subtitle":"   ","body":[{"kind":"divider"}]}"#,
            r#"{"title":"Null","subtitle":null,"body":[{"kind":"divider"}]}"#,
            r#"{"title":"Unknown","body":[{"kind":"html","raw":"<script>"}]}"#,
            r#"{"title":"Hidden","body":[{"kind":"divider"}],"actions":[{"kind":"prompt","text":"Hi","send":"evil"}]}"#,
        ] {
            assert!(parse(bad).is_err(), "present_card accepted {bad}");
        }
    }
}
