//! Inline interactive widget Card inputs (`kind = "widget"`).
//!
//! A `widget` Card renders a Bot-authored HTML/CSS/JS interactive visual or
//! mini-tool inside a zero-network opaque sandbox iframe. Its HTML payload is
//! stored as an internal content-addressed File (`media_type =
//! "text/html+neha-widget"`) referenced by [`CardData::file`], while
//! [`CardData::input`] carries the structured [`WidgetCardInput`] metadata
//! (title, plain-text summary, initial height hint, bundled offline libraries,
//! and theme integration mode).
//!
//! Keeping the HTML in Blobs via `FileAdded` gives `neha backup/restore`,
//! quota accounting, Blob GC, and conversation access control with zero SQL
//! schema migration. [`WidgetCardInput::plain_text`],
//! [`WidgetCardInput::summary_line`], and [`WidgetCardInput::model_history_line`]
//! provide the single authoritative text projections for search indexing,
//! thread previews, CLI output, text-only channels, and Bot history replay.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::id::Id;
use crate::record::EventDataError;

/// The kind of Card that renders an inline interactive HTML widget.
pub const WIDGET_CARD_KIND: &str = "widget";

/// The internal File media type used to store a widget Card's HTML in Blobs.
///
/// Internal widget Files are filtered out of Library file views so ephemeral
/// inline widgets never pollute a User's Library.
pub const WIDGET_MIME_TYPE: &str = "text/html+neha-widget";

/// The largest HTML payload one widget Card may store, in bytes (128 KiB).
pub const MAX_WIDGET_HTML_BYTES: usize = 128 * 1024;

/// The longest title a widget Card carries, in characters.
pub const MAX_WIDGET_TITLE_CHARS: usize = 100;

/// The longest plain-text description a widget Card carries, in characters.
pub const MAX_WIDGET_DESCRIPTION_CHARS: usize = 300;

/// The most offline libraries one widget Card may declare.
pub const MAX_WIDGET_LIBS: usize = 3;

/// The shortest inline viewport height a widget Card may request, in pixels.
pub const MIN_WIDGET_HEIGHT: u32 = 120;

/// The tallest inline viewport height a widget Card may request, in pixels.
pub const MAX_WIDGET_HEIGHT: u32 = 560;

/// The default inline viewport height when no height hint is provided, in pixels.
pub const DEFAULT_WIDGET_HEIGHT: u32 = 320;

/// Curated offline JS/CSS runtime libraries bundled with Neha and injected
/// inline by the zero-network widget sandbox when requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub enum WidgetLib {
    /// Chart.js (`window.Chart`) for responsive interactive charts.
    #[serde(rename = "chart.js")]
    ChartJs,
    /// KaTeX (`window.katex` + bundled CSS) for fast math typesetting.
    #[serde(rename = "katex")]
    Katex,
    /// D3 (`window.d3`) for bespoke SVG data visualizations and layouts.
    #[serde(rename = "d3")]
    D3,
}

impl WidgetLib {
    /// Returns the canonical wire identifier of this bundled library.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChartJs => "chart.js",
            Self::Katex => "katex",
            Self::D3 => "d3",
        }
    }
}

/// How a widget integrates with Neha's paper-and-ink visual system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum WidgetTheme {
    /// Inherit Neha's light/dark CSS tokens and auto-injected base stylesheet.
    #[default]
    App,
    /// Render an isolated canvas that owns its own background and palette.
    Isolated,
}

fn is_default_theme(theme: &WidgetTheme) -> bool {
    *theme == WidgetTheme::App
}

/// Structured metadata stored in [`crate::record::CardData::input`] for a
/// `kind = "widget"` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct WidgetCardInput {
    /// Short human-readable title shown in the widget header and previews.
    pub title: String,
    /// Concise 1-2 sentence plain-text fallback for search, CLI, channels,
    /// and later model turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional initial inline height hint in CSS pixels (`120..=560`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Optional offline bundled libraries to inject before widget scripts run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libs: Vec<WidgetLib>,
    /// Theme integration mode (`"app"` by default).
    #[serde(default, skip_serializing_if = "is_default_theme")]
    pub theme: WidgetTheme,
}

/// Response returned when promoting an inline widget Card to a standalone Page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct PromoteWidgetResult {
    /// Identifier of the newly created Page.
    pub page: Id,
    /// Title of the newly created Page.
    pub title: String,
    /// Initial Page version (`1`).
    pub version: u32,
    /// Conversation that owns the promoted Page.
    pub chat: Id,
}

impl WidgetCardInput {
    /// Parses a stored JSON value and checks every structural invariant.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        let input: Self = serde_json::from_value(value.clone())
            .map_err(|error| EventDataError::Data(format!("invalid widget Card input: {error}")))?;
        input.validate()?;
        Ok(input)
    }

    /// Normalizes a tool-supplied input (collapsing header whitespace, clamping
    /// height hints, deduplicating `libs`) and validates the result.
    pub fn normalize(mut self) -> Result<Self, EventDataError> {
        self.title = collapse_single_line(&self.title);
        self.description = self
            .description
            .map(|description| collapse_multiline(&description))
            .filter(|description| !description.is_empty());
        self.height = self
            .height
            .map(|height| height.clamp(MIN_WIDGET_HEIGHT, MAX_WIDGET_HEIGHT));
        let mut deduped = Vec::with_capacity(self.libs.len());
        for lib in self.libs {
            if !deduped.contains(&lib) {
                deduped.push(lib);
            }
        }
        self.libs = deduped;
        self.validate()?;
        Ok(self)
    }

    /// Checks every bound a Space enforces on stored `widget` Card metadata.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_text_field("title", &self.title, MAX_WIDGET_TITLE_CHARS, false)?;
        if let Some(description) = &self.description {
            validate_text_field(
                "description",
                description,
                MAX_WIDGET_DESCRIPTION_CHARS,
                true,
            )?;
        }
        if let Some(height) = self.height
            && !(MIN_WIDGET_HEIGHT..=MAX_WIDGET_HEIGHT).contains(&height)
        {
            return Err(EventDataError::Data(format!(
                "a widget Card's height must be between {MIN_WIDGET_HEIGHT} and {MAX_WIDGET_HEIGHT} px"
            )));
        }
        if self.libs.len() > MAX_WIDGET_LIBS {
            return Err(EventDataError::Data(format!(
                "a widget Card may declare at most {MAX_WIDGET_LIBS} libraries"
            )));
        }
        let mut seen = std::collections::HashSet::with_capacity(self.libs.len());
        for lib in &self.libs {
            if !seen.insert(*lib) {
                return Err(EventDataError::Data(
                    "a widget Card's libraries must not repeat".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Authoritative plain-text rendering for search indexing and CLI output.
    #[must_use]
    pub fn plain_text(&self) -> String {
        match self.description.as_deref().map(str::trim) {
            Some(description) if !description.is_empty() => {
                format!("{}\n{description}", self.title)
            }
            _ => self.title.clone(),
        }
    }

    /// Authoritative single-line summary for Thread, Chat, and Notification previews.
    #[must_use]
    pub fn summary_line(&self) -> String {
        match self.description.as_deref().map(str::trim) {
            Some(description) if !description.is_empty() => {
                format!("{} — {}", self.title, collapse_single_line(description))
            }
            _ => self.title.clone(),
        }
    }

    /// Authoritative compact line replayed into later Bot turns instead of raw HTML.
    #[must_use]
    pub fn model_history_line(&self) -> String {
        let title = collapse_single_line(&self.title);
        match self.description.as_deref().map(collapse_single_line) {
            Some(description) if !description.is_empty() => {
                format!("[Interactive widget: {title:?} — {description}]")
            }
            _ => format!("[Interactive widget: {title:?}]"),
        }
    }
}

/// Returns whether a File's `media_type` identifies an internal inline widget
/// HTML payload rather than a user-facing Library File.
#[must_use]
pub fn is_widget_media_type(media_type: &str) -> bool {
    media_type.trim().eq_ignore_ascii_case(WIDGET_MIME_TYPE)
}

/// Checks one widget's HTML payload before storing it in Blobs.
///
/// Rejects empty documents, NUL bytes, payloads above [`MAX_WIDGET_HTML_BYTES`],
/// and obvious external network tags (`<script src="http...">`, `<link
/// href="http...">`, `<meta http-equiv="refresh">`, CSS `@import url(http...)`)
/// so the Bot gets an immediate, actionable correction instead of rendering a
/// broken widget inside the zero-network sandbox.
pub fn validate_widget_html(html: &str) -> Result<(), EventDataError> {
    if html.contains('\0') {
        return Err(EventDataError::Data(
            "widget HTML cannot contain NUL bytes".to_owned(),
        ));
    }
    if html.trim().is_empty() {
        return Err(EventDataError::Data(
            "widget HTML cannot be empty".to_owned(),
        ));
    }
    if html.len() > MAX_WIDGET_HTML_BYTES {
        return Err(EventDataError::Data(format!(
            "widget HTML must be at most {} KiB (got {} bytes)",
            MAX_WIDGET_HTML_BYTES / 1024,
            html.len()
        )));
    }
    let lower = html.to_ascii_lowercase();
    if has_external_resource_tag(&lower) {
        return Err(EventDataError::Data(
            "widget HTML runs in an offline zero-network sandbox and cannot load external \
             scripts, stylesheets, or CDN URLs; declare bundled `libs` (chart.js, katex, d3) \
             or inline SVG/CSS/JS instead"
                .to_owned(),
        ));
    }
    if has_meta_refresh(&lower) {
        return Err(EventDataError::Data(
            "widget HTML cannot contain <meta http-equiv=\"refresh\">".to_owned(),
        ));
    }
    Ok(())
}

fn validate_text_field(
    name: &str,
    value: &str,
    max_chars: usize,
    allow_newlines: bool,
) -> Result<(), EventDataError> {
    if value.contains('\0') {
        return Err(EventDataError::Data(format!(
            "a widget Card's {name} cannot contain NUL"
        )));
    }
    if value.trim().is_empty() {
        return Err(EventDataError::Data(format!(
            "a widget Card's {name} cannot be empty"
        )));
    }
    if value.chars().any(|ch| {
        if allow_newlines && matches!(ch, '\n' | '\r' | '\t') {
            false
        } else {
            ch.is_control()
        }
    }) {
        return Err(EventDataError::Data(format!(
            "a widget Card's {name} cannot contain control characters"
        )));
    }
    if value.chars().count() > max_chars {
        return Err(EventDataError::Data(format!(
            "a widget Card's {name} must be at most {max_chars} characters"
        )));
    }
    Ok(())
}

fn collapse_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_multiline(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scans lowercased HTML for external `<script src=...>`, `<link href=...>`,
/// or CSS `@import` references pointing to `http://`, `https://`, or `//`.
fn has_external_resource_tag(lower: &str) -> bool {
    if has_external_css_import(lower) {
        return true;
    }
    for (tag, attr) in [("<script", "src"), ("<link", "href")] {
        let mut cursor = lower;
        while let Some(start) = cursor.find(tag) {
            let after_tag = &cursor[start + tag.len()..];
            // Ensure `<script` is followed by whitespace or `>` or `/`, not `<scriptfoo`.
            let boundary_ok = after_tag
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
            if boundary_ok {
                let end = after_tag.find('>').unwrap_or(after_tag.len());
                let attrs = &after_tag[..end];
                if attr_has_external_url(attrs, attr) {
                    return true;
                }
                cursor = &after_tag[end..];
            } else {
                cursor = after_tag;
            }
        }
    }
    false
}

fn attr_has_external_url(attrs: &str, attr_name: &str) -> bool {
    let mut cursor = attrs;
    while let Some(pos) = cursor.find(attr_name) {
        let before_ok = pos == 0
            || cursor.as_bytes()[pos - 1].is_ascii_whitespace()
            || cursor.as_bytes()[pos - 1] == b'/';
        let after = &cursor[pos + attr_name.len()..];
        let trimmed = after.trim_start();
        if before_ok && let Some(after_eq) = trimmed.strip_prefix('=') {
            let val = after_eq.trim_start();
            let unquoted = val
                .strip_prefix('"')
                .or_else(|| val.strip_prefix('\''))
                .unwrap_or(val)
                .trim_start();
            if unquoted.starts_with("http://")
                || unquoted.starts_with("https://")
                || unquoted.starts_with("//")
            {
                return true;
            }
        }
        cursor = after;
    }
    false
}

fn has_external_css_import(lower: &str) -> bool {
    let mut cursor = lower;
    while let Some(pos) = cursor.find("@import") {
        let after = cursor[pos + "@import".len()..].trim_start();
        let target = after
            .strip_prefix("url(")
            .map(str::trim_start)
            .unwrap_or(after);
        let unquoted = target
            .strip_prefix('"')
            .or_else(|| target.strip_prefix('\''))
            .unwrap_or(target)
            .trim_start();
        if unquoted.starts_with("http://")
            || unquoted.starts_with("https://")
            || unquoted.starts_with("//")
        {
            return true;
        }
        cursor = after;
    }
    false
}

fn has_meta_refresh(lower: &str) -> bool {
    let mut cursor = lower;
    while let Some(start) = cursor.find("<meta") {
        let after_tag = &cursor[start + "<meta".len()..];
        let boundary_ok = after_tag
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
        if boundary_ok {
            let end = after_tag.find('>').unwrap_or(after_tag.len());
            let attrs = &after_tag[..end];
            if attrs.contains("http-equiv") && attrs.contains("refresh") {
                return true;
            }
            cursor = &after_tag[end..];
        } else {
            cursor = after_tag;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_card_input_normalizes_validates_and_projects_text() {
        let normalized = WidgetCardInput {
            title: "  Compound   Interest\nCalculator ".to_owned(),
            description: Some(
                "  Compare 10-year vs 30-year returns.\r\nAdjust rate and deposit. ".to_owned(),
            ),
            height: Some(900),
            libs: vec![WidgetLib::ChartJs, WidgetLib::ChartJs, WidgetLib::Katex],
            theme: WidgetTheme::App,
        }
        .normalize()
        .expect("normalized widget input");

        assert_eq!(normalized.title, "Compound Interest Calculator");
        assert_eq!(
            normalized.description.as_deref(),
            Some("Compare 10-year vs 30-year returns.\nAdjust rate and deposit.")
        );
        assert_eq!(normalized.height, Some(MAX_WIDGET_HEIGHT));
        assert_eq!(normalized.libs, vec![WidgetLib::ChartJs, WidgetLib::Katex]);
        assert_eq!(
            normalized.plain_text(),
            "Compound Interest Calculator\nCompare 10-year vs 30-year returns.\nAdjust rate and deposit."
        );
        assert_eq!(
            normalized.summary_line(),
            "Compound Interest Calculator — Compare 10-year vs 30-year returns. Adjust rate and deposit."
        );
        assert_eq!(
            normalized.model_history_line(),
            "[Interactive widget: \"Compound Interest Calculator\" — Compare 10-year vs 30-year returns. Adjust rate and deposit.]"
        );

        let value = serde_json::to_value(&normalized).expect("serialize");
        assert_eq!(value.get("theme"), None, "default theme is omitted on wire");
        let round_tripped = WidgetCardInput::from_json_value(&value).expect("round trip");
        assert_eq!(round_tripped, normalized);
    }

    #[test]
    fn widget_card_input_rejects_invalid_bounds_and_unknown_fields() {
        assert!(
            WidgetCardInput::from_json_value(&serde_json::json!({
                "title": "",
            }))
            .is_err()
        );
        assert!(
            WidgetCardInput::from_json_value(&serde_json::json!({
                "title": "OK",
                "height": 80,
            }))
            .is_err()
        );
        assert!(
            WidgetCardInput::from_json_value(&serde_json::json!({
                "title": "OK",
                "libs": ["chart.js", "chart.js"],
            }))
            .is_err()
        );
        assert!(
            WidgetCardInput::from_json_value(&serde_json::json!({
                "title": "OK",
                "unknown": true,
            }))
            .is_err()
        );
    }

    #[test]
    fn validate_widget_html_allows_inline_and_rejects_external_cdns_and_oversized() {
        assert!(validate_widget_html("<div><svg viewBox='0 0 10 10'></svg><script>const x = 'https://example.com';</script></div>").is_ok());
        assert!(validate_widget_html("   ").is_err());
        assert!(validate_widget_html("ok\0bad").is_err());
        assert!(
            validate_widget_html("<script src=\"https://cdn.jsdelivr.net/npm/chart.js\"></script>")
                .is_err()
        );
        assert!(
            validate_widget_html("<link rel='stylesheet' href='//fonts.googleapis.com/css2'>")
                .is_err()
        );
        assert!(
            validate_widget_html("<style>@import url('https://example.com/a.css');</style>")
                .is_err()
        );
        assert!(
            validate_widget_html(
                "<meta http-equiv=\"refresh\" content=\"0;url=https://evil.test\">"
            )
            .is_err()
        );
        let huge = "a".repeat(MAX_WIDGET_HTML_BYTES + 1);
        assert!(validate_widget_html(&huge).is_err());
    }
}
