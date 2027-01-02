//! The `present_widget` built-in inline interactive widget tool.
//!
//! It presents one self-contained, zero-network interactive HTML/CSS/JS visual
//! or mini-tool directly inside the conversation timeline. It touches no
//! Computer, asks no approval, runs inside an opaque sandbox with `connect-src
//! 'none'`, and pairs its HTML payload with a compact `title` and `summary`
//! used by text-only channels, CLI output, search, and future model turns.

use neha::record::{
    MAX_WIDGET_DESCRIPTION_CHARS, MAX_WIDGET_HEIGHT, MAX_WIDGET_HTML_BYTES, MAX_WIDGET_LIBS,
    MAX_WIDGET_TITLE_CHARS, MIN_WIDGET_HEIGHT, WidgetCardInput, WidgetLib, WidgetTheme,
    validate_widget_html,
};
use serde_json::{Value, json};

use super::ToolSpec;

/// The built-in inline interactive widget tool.
pub use neha::tool::PRESENT_WIDGET;

/// One validated `present_widget` tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentWidgetCall {
    /// Normalized metadata stored in `CardData.input`.
    pub input: WidgetCardInput,
    /// Validated HTML fragment or document stored in Blobs.
    pub html: String,
}

/// Returns the schema of the built-in `present_widget` tool.
#[must_use]
pub fn present_widget_spec() -> ToolSpec {
    ToolSpec {
        name: PRESENT_WIDGET.to_owned(),
        description: "Show an inline interactive HTML/SVG/JS widget (calculator, simulator, \
                      filterable explorer, live chart, or custom diagram) in a zero-network \
                      sandbox. Read `neha:doc` `visual-page` first for craft rules, CSS \
                      primitives/tokens, libs, and `window.neha`. Max 2/Run."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_WIDGET_TITLE_CHARS,
                    "description": "Short widget title shown in the card header and previews."
                },
                "html": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_WIDGET_HTML_BYTES,
                    "description": "Self-contained HTML fragment or document (no external URLs/CDNs)."
                },
                "description": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_WIDGET_DESCRIPTION_CHARS,
                    "description": "1-2 sentence plain-text description for search, CLI, channels, and later turns."
                },
                "height": {
                    "type": "integer",
                    "minimum": MIN_WIDGET_HEIGHT,
                    "maximum": MAX_WIDGET_HEIGHT,
                    "description": "Optional initial height hint in px (120-560; auto-measured by default)."
                },
                "libs": {
                    "type": "array",
                    "maxItems": MAX_WIDGET_LIBS,
                    "description": "Optional offline bundled libraries to inject before scripts run.",
                    "items": {
                        "type": "string",
                        "enum": ["chart.js", "katex", "d3"]
                    }
                },
                "theme": {
                    "type": "string",
                    "enum": ["app", "isolated"],
                    "description": "Use 'app' (default) to inherit Neha paper-and-ink tokens, or 'isolated' for a custom canvas."
                }
            },
            "required": ["title", "html"],
            "additionalProperties": false
        }),
    }
}

/// Parses and validates one `present_widget` call.
///
/// Errors intentionally never echo raw JSON keys, enum variants, or values so
/// `RunReply.calls[].refused` cannot leak secrets from malformed calls.
pub fn parse(arguments: &str) -> Result<PresentWidgetCall, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| "present_widget arguments must be valid JSON")?;
    parse_value(&value)
}

/// Parses and validates one already-decoded JSON object for `present_widget`.
pub fn parse_value(value: &Value) -> Result<PresentWidgetCall, String> {
    let Some(object) = value.as_object() else {
        return Err("present_widget arguments must be a JSON object".to_owned());
    };
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "title" | "html" | "description" | "height" | "libs" | "theme"
        )
    }) {
        return Err(
            "present_widget takes only title, html, description, height, libs, and theme"
                .to_owned(),
        );
    }
    let Some(title) = object.get("title").and_then(Value::as_str) else {
        return Err("present_widget needs a string title".to_owned());
    };
    let Some(html) = object.get("html").and_then(Value::as_str) else {
        return Err("present_widget needs a string html payload".to_owned());
    };
    let description = match object.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("present_widget description must be a string".to_owned()),
    };
    let height = match object.get("height") {
        None | Some(Value::Null) => None,
        Some(Value::Number(num)) => {
            if let Some(val) = num.as_u64() {
                Some(u32::try_from(val).unwrap_or(u32::MAX))
            } else if let Some(val) = num.as_f64() {
                if val.is_finite() && val >= 0.0 {
                    Some(val.round().min(f64::from(u32::MAX)) as u32)
                } else {
                    return Err("present_widget height must be a positive number".to_owned());
                }
            } else {
                return Err("present_widget height must be a positive number".to_owned());
            }
        }
        Some(_) => return Err("present_widget height must be a positive number".to_owned()),
    };
    let libs = match object.get("libs") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > MAX_WIDGET_LIBS {
                return Err(format!(
                    "present_widget accepts at most {MAX_WIDGET_LIBS} libraries"
                ));
            }
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(
                        "present_widget libs entries must be one of: chart.js, katex, d3"
                            .to_owned(),
                    );
                };
                let lib = match name {
                    "chart.js" => WidgetLib::ChartJs,
                    "katex" => WidgetLib::Katex,
                    "d3" => WidgetLib::D3,
                    _ => {
                        return Err(
                            "present_widget libs entries must be one of: chart.js, katex, d3"
                                .to_owned(),
                        );
                    }
                };
                parsed.push(lib);
            }
            parsed
        }
        Some(_) => return Err("present_widget libs must be an array of library names".to_owned()),
    };
    let theme = match object.get("theme") {
        None | Some(Value::Null) => WidgetTheme::App,
        Some(Value::String(name)) => match name.as_str() {
            "app" => WidgetTheme::App,
            "isolated" => WidgetTheme::Isolated,
            _ => return Err("present_widget theme must be 'app' or 'isolated'".to_owned()),
        },
        Some(_) => return Err("present_widget theme must be 'app' or 'isolated'".to_owned()),
    };

    let input = WidgetCardInput {
        title: title.to_owned(),
        description,
        height,
        libs,
        theme,
    }
    .normalize()
    .map_err(|error| error.to_string())?;
    validate_widget_html(html).map_err(|error| error.to_string())?;

    Ok(PresentWidgetCall {
        input,
        html: html.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_strict_compact_and_portable() {
        let spec = present_widget_spec();
        assert_eq!(spec.name, PRESENT_WIDGET);
        assert!(spec.description.len() < 300);
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters["required"], json!(["title", "html"]));
        let serialized = serde_json::to_string(&spec).expect("serializes");
        assert!(!serialized.contains("$ref"));
        assert!(!serialized.contains("exclusiveMinimum"));
    }

    #[test]
    fn parses_valid_call_normalizes_and_never_echoes_secret_values_on_error() {
        let parsed = parse(
            &json!({
                "title": "  Loan   Calculator ",
                "html": "<div><input type='range'></div>",
                "description": "Adjust rate and term.",
                "height": 800,
                "libs": ["chart.js", "chart.js"],
                "theme": "isolated"
            })
            .to_string(),
        )
        .expect("valid widget call");
        assert_eq!(parsed.input.title, "Loan Calculator");
        assert_eq!(parsed.input.height, Some(MAX_WIDGET_HEIGHT));
        assert_eq!(parsed.input.libs, vec![WidgetLib::ChartJs]);
        assert_eq!(parsed.input.theme, WidgetTheme::Isolated);

        let secret = "sk-live-secret-99999";
        for bad in [
            json!({"title": "X", "html": "<div>ok</div>", "extra": secret}).to_string(),
            json!({"title": "X", "html": "<div>ok</div>", "libs": [secret]}).to_string(),
            json!({"title": "X", "html": "<div>ok</div>", "theme": secret}).to_string(),
            json!({
                "title": "X",
                "html": format!("<div id=\"{secret}\"></div><div id=\"{secret}\"></div>"),
            })
            .to_string(),
            json!({
                "title": "X",
                "html": format!("<svg><{secret} x=\"NaN\"/></svg>"),
            })
            .to_string(),
            json!({
                "title": "X",
                "html": format!("<svg><rect x=\"NaN\" {secret}=\"x\"/></svg>"),
            })
            .to_string(),
            format!("{{\"title\": \"{secret}\""),
        ] {
            let err = parse(&bad).expect_err("must reject invalid call");
            assert!(
                !err.contains(secret),
                "present_widget refusal echoed raw input: {err}"
            );
        }
        // An attribute outside the standard SVG numeric whitelist is never
        // inspected, so a secret-looking attribute name cannot leak either.
        let unknown_attr = json!({
            "title": "X",
            "html": format!("<svg><rect {secret}=\"NaN\"/></svg>"),
        })
        .to_string();
        if let Err(err) = parse(&unknown_attr) {
            assert!(
                !err.contains(secret),
                "present_widget refusal echoed raw input: {err}"
            );
        }
    }
}
