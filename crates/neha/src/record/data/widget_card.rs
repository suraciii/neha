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
/// obvious external resources (`<script src>`, `<link href>`, `<img src>`, CSS
/// `url(...)`/`@import`, `<meta http-equiv="refresh">`), unclosed `<style>` or
/// `<script>` elements, duplicate `id` values, and non-finite SVG numbers
/// (`NaN`/`Infinity`) so the Bot gets an immediate, actionable correction
/// instead of rendering a broken widget inside the zero-network sandbox.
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
    scan_widget_html(html)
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

const EXTERNAL_RESOURCE_MESSAGE: &str = "widget HTML runs in an offline zero-network sandbox and \
     cannot load external scripts, stylesheets, or CDN URLs; declare bundled `libs` (chart.js, \
     katex, d3) or inline SVG/CSS/JS instead";

fn external_resource_error() -> EventDataError {
    EventDataError::Data(EXTERNAL_RESOURCE_MESSAGE.to_owned())
}

fn external_image_error() -> EventDataError {
    EventDataError::Data(
        "widget HTML runs in an offline zero-network sandbox and cannot load external images; \
         use a `data:` URI or inline SVG instead"
            .to_owned(),
    )
}

fn external_css_url_error() -> EventDataError {
    EventDataError::Data(
        "widget HTML runs in an offline zero-network sandbox and cannot load external CSS \
         `url(...)` resources; use a `data:` URI or inline SVG instead"
            .to_owned(),
    )
}

fn unclosed_raw_text_error(tag: &str) -> EventDataError {
    EventDataError::Data(format!(
        "widget HTML has an unclosed <{tag}> element; close it with </{tag}>"
    ))
}

fn duplicate_id_error() -> EventDataError {
    EventDataError::Data(
        "widget HTML repeats an id attribute; each id must be unique because scripts, labels, and \
         SVG references resolve by id"
            .to_owned(),
    )
}

/// Standard SVG numeric/geometric/transform/presentation attributes whose
/// values can carry a non-finite number.
const SVG_NUMERIC_ATTRIBUTES: &[&str] = &[
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "width",
    "height",
    "dx",
    "dy",
    "d",
    "points",
    "viewBox",
    "transform",
    "gradientTransform",
    "patternTransform",
    "stroke-width",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-miterlimit",
    "opacity",
    "fill-opacity",
    "stroke-opacity",
    "font-size",
    "offset",
    "stdDeviation",
    "fx",
    "fy",
    "fr",
    "pathLength",
    "startOffset",
    "rotate",
    "scale",
];

/// Standard SVG element names safe to echo back in a validation message.
const SVG_TAGS: &[&str] = &[
    "a",
    "animate",
    "animateMotion",
    "animateTransform",
    "circle",
    "clipPath",
    "defs",
    "desc",
    "ellipse",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "filter",
    "foreignObject",
    "g",
    "image",
    "line",
    "linearGradient",
    "marker",
    "mask",
    "metadata",
    "mpath",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "radialGradient",
    "rect",
    "script",
    "set",
    "stop",
    "style",
    "svg",
    "switch",
    "symbol",
    "text",
    "textPath",
    "title",
    "tspan",
    "use",
    "view",
];

fn canonical_svg_tag(tag: &str) -> Option<&'static str> {
    SVG_TAGS
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(tag))
}

fn canonical_svg_numeric_attribute(attr: &str) -> Option<&'static str> {
    SVG_NUMERIC_ATTRIBUTES
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(attr))
}

fn non_finite_svg_error(tag: &str, attr: &str, token: &'static str) -> EventDataError {
    // Never echo a model-supplied tag or attribute name: only a canonical name
    // from the standard SVG whitelists may appear in the error text.
    let element = canonical_svg_tag(tag)
        .map(|name| format!("<{name}>"))
        .unwrap_or_else(|| "an SVG element".to_owned());
    let attribute = canonical_svg_numeric_attribute(attr)
        .map(|name| format!("`{name}`"))
        .unwrap_or_else(|| "a numeric attribute".to_owned());
    EventDataError::Data(format!(
        "widget HTML has a non-finite SVG value `{token}` in {element} attribute {attribute}; \
         compute finite numbers before rendering SVG (NaN/Infinity render nothing)"
    ))
}

struct WidgetAttr<'a> {
    name: &'a str,
    value: Option<&'a str>,
}

enum CssExternalResource {
    Import,
    Url,
}

/// Lightweight lexical scan for the high-frequency ways a model-authored widget
/// breaks inside the sandbox: unclosed `<style>`/`<script>`, duplicate `id`,
/// non-finite SVG numbers, and external `<img>`/CSS resources. Comments and
/// raw `<script>`/`<style>` text are skipped so legal JavaScript/CSS strings
/// never trigger false positives.
fn scan_widget_html(html: &str) -> Result<(), EventDataError> {
    let bytes = html.as_bytes();
    let mut index = 0;
    let mut svg_depth = 0usize;
    let mut foreign_object_depth = 0usize;
    let mut ids = std::collections::HashSet::new();
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        if html[index..].starts_with("<!--") {
            match html[index + 4..].find("-->") {
                Some(offset) => index += 4 + offset + 3,
                None => break,
            }
            continue;
        }
        if index + 1 < bytes.len() && matches!(bytes[index + 1], b'!' | b'?') {
            match html[index..].find('>') {
                Some(offset) => index += offset + 1,
                None => break,
            }
            continue;
        }
        if index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            let name_start = index + 2;
            let name_end = tag_name_end(bytes, name_start);
            let end_name = &html[name_start..name_end];
            if end_name.eq_ignore_ascii_case("svg") {
                svg_depth = svg_depth.saturating_sub(1);
            } else if end_name.eq_ignore_ascii_case("foreignobject") {
                foreign_object_depth = foreign_object_depth.saturating_sub(1);
            }
            match html[name_end..].find('>') {
                Some(offset) => index = name_end + offset + 1,
                None => break,
            }
            continue;
        }

        let name_start = index + 1;
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            index += 1;
            continue;
        }
        let name_end = tag_name_end(bytes, name_start);
        if name_end == name_start {
            index += 1;
            continue;
        }
        let name = &html[name_start..name_end];
        let tag = name.to_ascii_lowercase();
        let Some(tag_end) = find_tag_end(html, name_end) else {
            if tag == "script" || tag == "style" {
                return Err(unclosed_raw_text_error(&tag));
            }
            break;
        };
        let attrs_slice = &html[name_end..tag_end];
        let self_closing = attrs_slice.trim_end().ends_with('/');
        let attrs = parse_attributes(attrs_slice);
        let is_svg = tag == "svg";
        let inside_svg = is_svg || svg_depth > 0;

        for attr in &attrs {
            let Some(value) = attr.value else {
                continue;
            };
            if attr.name.eq_ignore_ascii_case("id")
                && !value.trim().is_empty()
                && !ids.insert(value)
            {
                return Err(duplicate_id_error());
            }
            if attr.name.eq_ignore_ascii_case("style") && css_external_resource(value).is_some() {
                return Err(external_css_url_error());
            }
            if tag == "img"
                && attr.name.eq_ignore_ascii_case("src")
                && attr_value_is_external(value)
            {
                return Err(external_image_error());
            }
            if tag == "script"
                && attr.name.eq_ignore_ascii_case("src")
                && attr_value_is_external(value)
            {
                return Err(external_resource_error());
            }
            if tag == "link"
                && attr.name.eq_ignore_ascii_case("href")
                && attr_value_is_external(value)
            {
                return Err(external_resource_error());
            }
            if tag == "meta"
                && attr.name.eq_ignore_ascii_case("http-equiv")
                && value.trim().eq_ignore_ascii_case("refresh")
            {
                return Err(EventDataError::Data(
                    "widget HTML cannot contain <meta http-equiv=\"refresh\">".to_owned(),
                ));
            }
            if inside_svg
                && foreign_object_depth == 0
                && let Some(canonical_attr) = canonical_svg_numeric_attribute(attr.name)
                && let Some(token) = svg_value_non_finite_token(canonical_attr, value)
            {
                return Err(non_finite_svg_error(&tag, canonical_attr, token));
            }
        }

        if tag == "script" || tag == "style" {
            let content_start = tag_end + 1;
            let Some((content_end, close_end)) = find_raw_text_end(html, content_start, &tag)
            else {
                return Err(unclosed_raw_text_error(&tag));
            };
            if tag == "style" {
                match css_external_resource(&html[content_start..content_end]) {
                    Some(CssExternalResource::Import) => return Err(external_resource_error()),
                    Some(CssExternalResource::Url) => return Err(external_css_url_error()),
                    None => {}
                }
            }
            index = close_end;
            continue;
        }
        if is_svg && !self_closing {
            svg_depth += 1;
        }
        if tag == "foreignobject" && inside_svg && !self_closing {
            foreign_object_depth += 1;
        }
        index = tag_end + 1;
    }
    Ok(())
}

fn tag_name_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && !matches!(bytes[end], b'/' | b'>')
    {
        end += 1;
    }
    end
}

fn find_tag_end(html: &str, from: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'=' => {
                let mut value_start = index + 1;
                while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                    value_start += 1;
                }
                if value_start < bytes.len() && matches!(bytes[value_start], b'"' | b'\'') {
                    let quote = bytes[value_start];
                    value_start += 1;
                    while value_start < bytes.len() && bytes[value_start] != quote {
                        value_start += 1;
                    }
                    if value_start < bytes.len() {
                        value_start += 1;
                    }
                    index = value_start;
                    continue;
                }
            }
            b'>' => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

fn parse_attributes(attrs: &str) -> Vec<WidgetAttr<'_>> {
    let bytes = attrs.as_bytes();
    let mut parsed = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'>' | b'/')
        {
            index += 1;
        }
        if index == name_start {
            index += 1;
            continue;
        }
        let name = &attrs[name_start..index];
        let mut next = index;
        while next < bytes.len() && bytes[next].is_ascii_whitespace() {
            next += 1;
        }
        let value = if next < bytes.len() && bytes[next] == b'=' {
            next += 1;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if next < bytes.len() && matches!(bytes[next], b'"' | b'\'') {
                let quote = bytes[next];
                next += 1;
                let value_start = next;
                while next < bytes.len() && bytes[next] != quote {
                    next += 1;
                }
                let value = &attrs[value_start..next];
                if next < bytes.len() {
                    next += 1;
                }
                Some(value)
            } else {
                let value_start = next;
                while next < bytes.len()
                    && !bytes[next].is_ascii_whitespace()
                    && bytes[next] != b'>'
                {
                    next += 1;
                }
                Some(&attrs[value_start..next])
            }
        } else {
            None
        };
        parsed.push(WidgetAttr { name, value });
        index = next;
    }
    parsed
}

fn find_raw_text_end(html: &str, from: usize, tag: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut index = from;
    while index + 2 + tag_bytes.len() <= bytes.len() {
        if bytes[index] == b'<' && bytes[index + 1] == b'/' {
            let name_start = index + 2;
            let name_end = name_start + tag_bytes.len();
            if bytes[name_start..name_end].eq_ignore_ascii_case(tag_bytes) {
                let after = name_end;
                if after < bytes.len()
                    && (bytes[after].is_ascii_whitespace() || matches!(bytes[after], b'>' | b'/'))
                {
                    let mut close_end = after;
                    while close_end < bytes.len() && bytes[close_end] != b'>' {
                        close_end += 1;
                    }
                    if close_end < bytes.len() {
                        return Some((index, close_end + 1));
                    }
                    return None;
                }
            }
        }
        index += 1;
    }
    None
}

fn attr_value_is_external(value: &str) -> bool {
    starts_external_url(value.trim_start().as_bytes())
}

fn starts_external_url(bytes: &[u8]) -> bool {
    starts_with_ascii_ignore_case(bytes, b"http://")
        || starts_with_ascii_ignore_case(bytes, b"https://")
        || bytes.starts_with(b"//")
}

fn starts_with_ascii_ignore_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn svg_value_non_finite_token(attribute: &str, value: &str) -> Option<&'static str> {
    let is_path_data = attribute.eq_ignore_ascii_case("d");
    let is_boundary = |ch: char| {
        ch.is_ascii_whitespace()
            || matches!(ch, ',' | ';' | '(' | ')')
            || (is_path_data
                && matches!(
                    ch,
                    'M' | 'm'
                        | 'L'
                        | 'l'
                        | 'H'
                        | 'h'
                        | 'V'
                        | 'v'
                        | 'C'
                        | 'c'
                        | 'S'
                        | 's'
                        | 'Q'
                        | 'q'
                        | 'T'
                        | 't'
                        | 'A'
                        | 'a'
                ))
    };
    for (needle, canonical) in [
        ("-Infinity", "-Infinity"),
        ("Infinity", "Infinity"),
        ("NaN", "NaN"),
    ] {
        let mut from = 0;
        while let Some(offset) = value[from..].find(needle) {
            let start = from + offset;
            let end = start + needle.len();
            let before_ok = value[..start].chars().next_back().is_none_or(is_boundary);
            let after_ok = value[end..].chars().next().is_none_or(is_boundary);
            if before_ok && after_ok {
                return Some(canonical);
            }
            from = start + 1;
        }
    }
    None
}

fn css_external_resource(css: &str) -> Option<CssExternalResource> {
    let bytes = css.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = if index + 1 < bytes.len() {
                index + 2
            } else {
                bytes.len()
            };
            continue;
        }
        if matches!(bytes[index], b'"' | b'\'') {
            let quote = bytes[index];
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                    continue;
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'@' && starts_with_ascii_ignore_case(&bytes[index..], b"@import") {
            let mut next = index + b"@import".len();
            if next < bytes.len()
                && !(bytes[next].is_ascii_whitespace()
                    || matches!(bytes[next], b'"' | b'\'' | b'u' | b'U'))
            {
                index += b"@import".len();
                continue;
            }
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if starts_with_ascii_ignore_case(&bytes[next..], b"url(") {
                next += 4;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
            }
            if next < bytes.len() && matches!(bytes[next], b'"' | b'\'') {
                next += 1;
            }
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if starts_external_url(&bytes[next..]) {
                return Some(CssExternalResource::Import);
            }
            index += b"@import".len();
            continue;
        }
        if starts_with_ascii_ignore_case(&bytes[index..], b"url(") {
            let mut next = index + 4;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if next < bytes.len() && matches!(bytes[next], b'"' | b'\'') {
                next += 1;
            }
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if starts_external_url(&bytes[next..]) {
                return Some(CssExternalResource::Url);
            }
            index += 4;
            continue;
        }
        index += 1;
    }
    None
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

    fn widget_data_error(html: &str) -> String {
        match validate_widget_html(html) {
            Err(EventDataError::Data(message)) => message,
            Err(other) => panic!("expected a data error, got {other:?}"),
            Ok(()) => panic!("expected a data error for {html:?}"),
        }
    }

    #[test]
    fn validate_widget_html_rejects_unclosed_style_and_script_but_skips_comments() {
        for ok in [
            "<style>.a{color:red}</style>",
            "<STYLE>.a{color:red}</STYLE>",
            "<script>const x = 1;</script>",
            "<SCRIPT>const x = 1;</SCRIPT>",
            "<!-- <style> --><div>ok</div>",
            "<!-- <script> --><div>ok</div>",
            "<!-- <script src=\"https://x.test/a.js\"></script> --><div>ok</div>",
            "<!-- <link href=\"https://x.test/a.css\"> --><div>ok</div>",
            "<style>.a{color:red}</style><script>const s = \"</style>\";</script>",
            "<style>/* </script> */ .a{color:red}</style>",
            "<script>const s = '<div><style>id=\"x\"</style>url(http://x) NaN';</script>",
        ] {
            assert!(validate_widget_html(ok).is_ok(), "should allow {ok:?}");
        }

        for bad in [
            "<style>.a{color:red}",
            "<script>const x = 1;",
            "<script/>",
            "<style/>",
            "<STYLE>.a{color:red}",
        ] {
            let message = widget_data_error(bad);
            assert!(
                message.contains("unclosed"),
                "unclosed message should explain the fix: {message}"
            );
        }
    }

    #[test]
    fn validate_widget_html_rejects_duplicate_ids_but_skips_comments_and_raw_text() {
        for ok in [
            "<div id=\"a\"></div><div id=\"b\"></div>",
            "<div id=\"A\"></div><div id=\"a\"></div>",
            "<div id=\"\"></div><div id=\"\"></div>",
            "<!-- <div id=\"a\"></div> --><div id=\"a\"></div>",
            "<script>const s = 'id=\"a\"';</script><div id=\"a\"></div>",
            "<style>/* id=\"a\" */</style><div id=\"a\"></div>",
        ] {
            assert!(validate_widget_html(ok).is_ok(), "should allow {ok:?}");
        }

        for bad in [
            "<div id=\"dup\"></div><div id='dup'></div>",
            "<div id=dup></div><span id=dup></span>",
        ] {
            let message = widget_data_error(bad);
            assert!(
                message.contains("repeats an id attribute"),
                "duplicate id message should explain the fix: {message}"
            );
            assert!(
                !message.contains("dup"),
                "duplicate id message must not echo the id value: {message}"
            );
        }

        let secret = "sk-live-secret-99999";
        let message = widget_data_error(&format!(
            "<div id=\"{secret}\"></div><div id=\"{secret}\"></div>"
        ));
        assert!(
            message.contains("repeats an id attribute") && !message.contains(secret),
            "duplicate id message must never echo a secret: {message}"
        );
    }

    #[test]
    fn validate_widget_html_rejects_non_finite_svg_values_but_allows_plain_text_and_scripts() {
        for ok in [
            "<svg><text>infinity NaN</text></svg>",
            "<svg><path d=\"M0 0 L infinity 10\" data-note=\"nan\"/></svg>",
            "<div data-label=\"NaN\"></div>",
            "<svg aria-label=\"Limit approaches Infinity\"><circle cx=\"5\" cy=\"5\" r=\"4\"/></svg>",
            "<svg><circle cx=\"5\" cy=\"5\" r=\"4\" data-label=\"NaN\"/></svg>",
            "<svg><foreignObject><div data-val=\"NaN\">ok</div></foreignObject></svg>",
            "<svg><foreignObject><div width=\"NaN\">ok</div></foreignObject></svg>",
            "<script>const x = NaN; const y = Infinity; const z = -Infinity;</script>",
        ] {
            assert!(validate_widget_html(ok).is_ok(), "should allow {ok:?}");
        }

        let message = widget_data_error("<svg><circle cx=\"NaN\" cy=\"0\" r=\"5\"/></svg>");
        assert!(
            message.contains("NaN") && message.contains("circle") && message.contains("cx"),
            "non-finite SVG message should name the element and attribute: {message}"
        );
        let secret = "sk-live-secret-99999";
        for bad in [
            "<svg><sk-live-secret-99999 x=\"NaN\"/></svg>".to_owned(),
            format!("<svg><rect x=\"NaN\" {secret}=\"x\"/></svg>"),
        ] {
            let message = widget_data_error(&bad);
            assert!(
                message.contains("non-finite SVG value") && !message.contains(secret),
                "non-finite SVG message must never echo raw markup: {message}"
            );
        }
        assert!(
            widget_data_error(&format!("<svg><{secret} x=\"NaN\"/></svg>"))
                .contains("an SVG element")
        );
        for bad in [
            "<svg><path d=\"M0 0 L Infinity 10\"/></svg>",
            "<svg><path d=\"M0,0LNaN,10\"/></svg>",
            "<svg><line x1=\"0\" y1=\"0\" x2=\"0\" y2=\"-Infinity\"/></svg>",
            "<svg><g transform=\"translate(NaN, 10)\"></g></svg>",
            "<svg><g transform=\"scale(Infinity)\"></g></svg>",
            "<svg><svg><circle cx=\"NaN\"/></svg></svg>",
            "<svg></svg><svg><rect width=\"NaN\"/></svg>",
            "<svg viewBox=\"0 0 NaN 10\"></svg>",
        ] {
            assert!(
                widget_data_error(bad).contains("non-finite SVG value"),
                "should reject {bad:?}"
            );
        }
    }

    #[test]
    fn validate_widget_html_ignores_non_alphabetic_less_than_but_still_scans_following_tags() {
        for ok in [
            "<p>p<0.05</p>",
            "<p>p<0.05 <svg><circle cx=\"5\" cy=\"5\" r=\"4\"/></svg></p>",
            "<div>Price <$50</div>",
            "<div>rate <10%</div>",
            "<svg><text>y<10</text></svg>",
            "<svg><text>y<10</svg><div width=\"NaN\">ok</div>",
        ] {
            assert!(validate_widget_html(ok).is_ok(), "should allow {ok:?}");
        }

        assert!(
            widget_data_error("<p>p<0.05 <svg><circle cx=\"NaN\"/></svg></p>")
                .contains("non-finite SVG value")
        );
        assert!(
            widget_data_error("<div>Price <$50 <img src=\"https://x.test/a.png\"></div>")
                .contains("offline zero-network sandbox")
        );
        assert!(
            widget_data_error("<svg><text>y<10</svg><div><img src=\"https://x.test/a.png\"></div>")
                .contains("offline zero-network sandbox")
        );
    }

    #[test]
    fn validate_widget_html_rejects_external_images_and_css_urls_but_allows_script_strings() {
        for ok in [
            "<img src=\"data:image/png;base64,AAAA\">",
            "<style>.a{background:url(data:image/png;base64,AAAA)}</style>",
            "<style>/* url(http://x.test/a.png) */ .a{color:red}</style>",
            "<!-- <img src=\"https://x.test/a.png\"> -->",
            "<script>const a = '<img src=https://x.test/a.png>'; const b = \"url(http://x.test)\";</script>",
            "<script>const c = '@import url(https://x.test/a.css)';</script>",
        ] {
            assert!(validate_widget_html(ok).is_ok(), "should allow {ok:?}");
        }

        for bad in [
            "<img src=\"https://x.test/a.png\">",
            "<img src='//x.test/a.png'>",
            "<img src=http://x.test/a.png>",
            "<div style=\"background:url(https://x.test/a.png)\"></div>",
            "<div style='background: url(\"//x.test/a.png\")'></div>",
            "<style>.a{background:url('https://x.test/a.png')}</style>",
        ] {
            let message = widget_data_error(bad);
            assert!(
                message.contains("offline zero-network sandbox"),
                "external resource message should keep the sandbox wording: {message}"
            );
        }
    }
}
