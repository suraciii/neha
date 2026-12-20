//! Declarative presentational Card inputs (`kind = "view"`).
//!
//! A view Card is a bounded, data-only structured summary built from a closed
//! catalog of nine presentational primitives (`row`, `divider`, `text`,
//! `metric`, `detail`, `badge`, `meter`, `tabs`, `fold`) and up to three
//! declarative footer actions (`prompt`, `copy`). It carries no executable
//! code, raw HTML, remote images, or unsafe URL schemes, and never nests
//! another Card.
//!
//! [`ViewCardInput::plain_text`] is the single authoritative textual rendering
//! shared by conversation history replay, CLI output, and external channel
//! fallbacks; [`ViewCardInput::summary_line`] supplies Thread previews.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::record::EventDataError;

/// The kind of Card that renders a declarative presentational view.
pub const VIEW_CARD_KIND: &str = "view";

/// The largest serialized JSON size one view Card may occupy, in bytes.
pub const MAX_VIEW_CARD_BYTES: usize = 16 * 1024;

/// The most total nodes one view Card may carry across all containers.
pub const MAX_VIEW_CARD_NODES: usize = 32;

/// The deepest nesting depth one view Card may reach (root body is depth 1).
pub const MAX_VIEW_CARD_DEPTH: usize = 4;

/// The longest title a view Card carries, in characters.
pub const MAX_VIEW_CARD_TITLE_CHARS: usize = 100;

/// The longest subtitle a view Card carries, in characters.
pub const MAX_VIEW_CARD_SUBTITLE_CHARS: usize = 160;

/// The longest short label (metric, detail, badge, meter, tab, fold, copy), in characters.
pub const MAX_VIEW_CARD_LABEL_CHARS: usize = 64;

/// The longest metric or detail value, in characters.
pub const MAX_VIEW_CARD_VALUE_CHARS: usize = 120;

/// The longest supporting note or meter value reading, in characters.
pub const MAX_VIEW_CARD_NOTE_CHARS: usize = 160;

/// The longest text block or copy payload, in characters.
pub const MAX_VIEW_CARD_TEXT_CHARS: usize = 2000;

/// The longest prompt button text, in characters.
///
/// The visible label is the exact text copied into the composer so a Card can
/// never hide a different instruction behind a benign label.
pub const MAX_VIEW_CARD_PROMPT_CHARS: usize = 80;

/// The fewest items a `row` node carries.
pub const MIN_VIEW_CARD_ROW_ITEMS: usize = 2;

/// The most items a `row` node carries.
pub const MAX_VIEW_CARD_ROW_ITEMS: usize = 4;

/// The fewest tabs a `tabs` node carries.
pub const MIN_VIEW_CARD_TABS: usize = 2;

/// The most tabs a `tabs` node carries.
pub const MAX_VIEW_CARD_TABS: usize = 5;

/// The most declarative footer actions one view Card carries.
pub const MAX_VIEW_CARD_ACTIONS: usize = 3;

/// Semantic tone for a metric highlight, strictly within Neha's paper-ink rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ViewCardTone {
    /// Quiet neutral ink (default).
    Neutral,
    /// Positive outcome ink.
    Success,
    /// Negative or warning danger ink.
    Danger,
}

/// Semantic tone for a badge pill, matching the client `Badge` primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ViewCardBadgeTone {
    /// Default neutral badge.
    Neutral,
    /// High-contrast solid ink badge.
    Accent,
    /// Quiet recessed fill.
    Subtle,
    /// Positive semantic badge.
    Success,
    /// Neutral attention badge.
    Warning,
    /// Danger semantic badge.
    Danger,
}

/// Semantic tone for a linear meter, matching the client `Meter` primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ViewCardMeterTone {
    /// Default monochrome ink bar.
    Accent,
    /// Positive progress bar.
    Success,
    /// Danger or over-limit bar.
    Danger,
}

/// One named tab inside a [`ViewCardNode::Tabs`] group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ViewCardTab {
    /// Short tab pill label.
    pub label: String,
    /// Nodes displayed when this tab is selected.
    pub body: Vec<ViewCardNode>,
}

/// One declarative node inside a view Card.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewCardNode {
    /// Side-by-side layout of two to four items (wraps cleanly on narrow viewports).
    Row {
        /// Child nodes placed side by side.
        items: Vec<ViewCardNode>,
    },
    /// Quiet hairline horizontal rule.
    Divider,
    /// Safe GFM Markdown text paragraph or block (no raw HTML or remote images).
    Text {
        /// Markdown text content.
        text: String,
        /// Renders in quieter secondary ink when true.
        #[serde(default, skip_serializing_if = "is_false")]
        muted: bool,
    },
    /// Key numerical or short-status readout.
    Metric {
        /// What the metric measures.
        label: String,
        /// Primary displayed value.
        value: String,
        /// Optional short supporting note or delta.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Optional semantic tone for the value/note.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<ViewCardTone>,
    },
    /// One hairline-separated key/value row.
    Detail {
        /// Left-aligned key label.
        label: String,
        /// Right-aligned value.
        value: String,
        /// Optional quiet explanatory note beneath the label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Compact metadata or status pill.
    Badge {
        /// Badge text.
        label: String,
        /// Optional semantic badge tone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<ViewCardBadgeTone>,
    },
    /// Linear proportion or progress bar.
    Meter {
        /// What the meter measures.
        label: String,
        /// Current amount (`0.0..=max`, clamped visually if above `max`).
        value: f64,
        /// Positive whole against which `value` is measured.
        max: f64,
        /// Optional human-readable readout (e.g. `"62%"` or `"3 of 5 GB"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_text: Option<String>,
        /// Optional semantic bar tone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<ViewCardMeterTone>,
    },
    /// Client-local tabbed panels (switching never contacts the Space or Model).
    Tabs {
        /// Two to five tab panels.
        items: Vec<ViewCardTab>,
    },
    /// Client-local collapsible disclosure section.
    Fold {
        /// Disclosure summary heading.
        title: String,
        /// Nodes revealed when expanded.
        body: Vec<ViewCardNode>,
        /// Whether the disclosure starts expanded.
        #[serde(default, skip_serializing_if = "is_false")]
        default_open: bool,
    },
}

fn canonical_f64_bits(value: f64) -> u64 {
    if value.is_nan() {
        f64::NAN.to_bits()
    } else if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

impl PartialEq for ViewCardNode {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Row { items: a }, Self::Row { items: b }) => a == b,
            (Self::Divider, Self::Divider) => true,
            (
                Self::Text {
                    text: ta,
                    muted: ma,
                },
                Self::Text {
                    text: tb,
                    muted: mb,
                },
            ) => ta == tb && ma == mb,
            (
                Self::Metric {
                    label: la,
                    value: va,
                    note: na,
                    tone: toa,
                },
                Self::Metric {
                    label: lb,
                    value: vb,
                    note: nb,
                    tone: tob,
                },
            ) => la == lb && va == vb && na == nb && toa == tob,
            (
                Self::Detail {
                    label: la,
                    value: va,
                    note: na,
                },
                Self::Detail {
                    label: lb,
                    value: vb,
                    note: nb,
                },
            ) => la == lb && va == vb && na == nb,
            (
                Self::Badge {
                    label: la,
                    tone: toa,
                },
                Self::Badge {
                    label: lb,
                    tone: tob,
                },
            ) => la == lb && toa == tob,
            (
                Self::Meter {
                    label: la,
                    value: va,
                    max: ma,
                    value_text: vta,
                    tone: toa,
                },
                Self::Meter {
                    label: lb,
                    value: vb,
                    max: mb,
                    value_text: vtb,
                    tone: tob,
                },
            ) => {
                la == lb
                    && canonical_f64_bits(*va) == canonical_f64_bits(*vb)
                    && canonical_f64_bits(*ma) == canonical_f64_bits(*mb)
                    && vta == vtb
                    && toa == tob
            }
            (Self::Tabs { items: a }, Self::Tabs { items: b }) => a == b,
            (
                Self::Fold {
                    title: ta,
                    body: ba,
                    default_open: da,
                },
                Self::Fold {
                    title: tb,
                    body: bb,
                    default_open: db,
                },
            ) => ta == tb && ba == bb && da == db,
            _ => false,
        }
    }
}

impl Eq for ViewCardNode {}

/// One declarative footer action on a view Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewCardAction {
    /// Fills the composer draft with `text` and focuses it; the visible label
    /// is `text` itself so no instruction can be hidden behind a benign label.
    Prompt {
        /// Exact follow-up prompt text shown on the button and placed in the composer.
        text: String,
    },
    /// Copies `text` to the User's clipboard.
    Copy {
        /// Short button label.
        label: String,
        /// Plain text copied on click.
        text: String,
    },
}

/// The input of a `view` Card stored in [`crate::record::CardData::input`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ViewCardInput {
    /// Primary card heading.
    pub title: String,
    /// Optional quiet one-line subtitle beneath the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// Ordered body nodes.
    pub body: Vec<ViewCardNode>,
    /// Optional footer actions (`prompt` draft fills or `copy`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ViewCardAction>,
}

impl ViewCardInput {
    /// Parses and validates a strict view Card input from JSON.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        reject_nulls(value)?;
        let input: Self = serde_json::from_value(value.clone())
            .map_err(|error| EventDataError::Data(error.to_string()))?;
        input.validate()?;
        Ok(input)
    }

    /// Parses tool-call JSON with forgiving LLM normalization (dropping `null`
    /// and blank optional fields, coercing numeric `metric`/`detail` values to
    /// strings and numeric strings on `meter`, tolerating `"label"` on `fold`
    /// and `"kind": "tab"` on tab entries, and dropping incompatible `tone`
    /// values), then strictly deserializes and validates the canonical Card.
    ///
    /// Deserialization failures return a fixed structural error without echoing
    /// raw field names, variant tags, or string values (which may contain
    /// secrets in `RunReply.calls[].refused`).
    pub fn parse_and_normalize_tool(value: &Value) -> Result<Self, EventDataError> {
        let cleaned = sanitize_tool_card_json(value);
        let input: Self = serde_json::from_value(cleaned).map_err(|_| {
            EventDataError::Data(
                "invalid view Card payload: check title, body node kinds, field types, and allowed properties"
                    .to_owned(),
            )
        })?;
        let input = input.normalized();
        input.validate()?;
        Ok(input)
    }

    /// Parses strict tool-call JSON, normalizes whitespace and line endings,
    /// and validates the resulting Card.
    pub fn parse_and_normalize(value: &Value) -> Result<Self, EventDataError> {
        reject_nulls(value)?;
        let input: Self = serde_json::from_value(value.clone())
            .map_err(|error| EventDataError::Data(error.to_string()))?;
        let input = input.normalized_preserving_blanks();
        input.validate()?;
        Ok(input)
    }

    /// Returns a trimmed, line-ending-normalized copy, dropping empty optionals.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self {
            title: self.title.trim().to_owned(),
            subtitle: normalize_optional_single_line(self.subtitle, true),
            body: self
                .body
                .into_iter()
                .map(|node| normalize_node(node, true))
                .collect(),
            actions: self.actions.into_iter().map(normalize_action).collect(),
        }
    }

    /// Normalizes whitespace and `\r\n` line endings while keeping explicitly
    /// provided blank optionals so strict validation still refuses them.
    fn normalized_preserving_blanks(self) -> Self {
        Self {
            title: self.title.trim().to_owned(),
            subtitle: normalize_optional_single_line(self.subtitle, false),
            body: self
                .body
                .into_iter()
                .map(|node| normalize_node(node, false))
                .collect(),
            actions: self.actions.into_iter().map(normalize_action).collect(),
        }
    }

    /// Scrubs every string carried by this Card using `scrub`.
    pub fn scrub_text(&mut self, mut scrub: impl FnMut(&str) -> String) {
        self.title = scrub(&self.title);
        if let Some(subtitle) = &mut self.subtitle {
            *subtitle = scrub(subtitle);
        }
        for node in &mut self.body {
            scrub_node(node, &mut scrub);
        }
        for action in &mut self.actions {
            match action {
                ViewCardAction::Prompt { text } => *text = scrub(text),
                ViewCardAction::Copy { label, text } => {
                    *label = scrub(label);
                    *text = scrub(text);
                }
            }
        }
    }

    /// Returns whether any user-authored text field in this Card satisfies `predicate`.
    ///
    /// Inspects only user/Bot-authored strings (never fixed JSON keys, enum tags,
    /// or booleans), preventing false positives from short Vault secrets matching
    /// schema tokens such as `"body"`, `"copy"`, `"max"`, or `"true"`.
    pub fn any_text(&self, mut predicate: impl FnMut(&str) -> bool) -> bool {
        if predicate(&self.title) {
            return true;
        }
        if let Some(subtitle) = &self.subtitle
            && predicate(subtitle)
        {
            return true;
        }
        if self
            .body
            .iter()
            .any(|node| any_node_text(node, &mut predicate))
        {
            return true;
        }
        self.actions.iter().any(|action| match action {
            ViewCardAction::Prompt { text } => predicate(text),
            ViewCardAction::Copy { label, text } => predicate(label) || predicate(text),
        })
    }

    /// Returns whether any numeric `Meter` reading (`value` or `max`) satisfies `predicate`.
    pub fn any_meter_number(&self, mut predicate: impl FnMut(f64) -> bool) -> bool {
        self.body
            .iter()
            .any(|node| any_node_meter_number(node, &mut predicate))
    }

    /// Validates all structural, nesting, numeric, character, and size bounds.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_single_line(&self.title, MAX_VIEW_CARD_TITLE_CHARS, "a view Card title")?;
        if let Some(subtitle) = &self.subtitle {
            check_single_line(
                subtitle,
                MAX_VIEW_CARD_SUBTITLE_CHARS,
                "a view Card subtitle",
            )?;
        }
        if self.body.is_empty() {
            return Err(EventDataError::Data(
                "a view Card body must carry at least one node".to_owned(),
            ));
        }
        if self.actions.len() > MAX_VIEW_CARD_ACTIONS {
            return Err(EventDataError::Data(format!(
                "a view Card carries at most {MAX_VIEW_CARD_ACTIONS} actions"
            )));
        }
        let mut count: usize = 0;
        let ancestors = NestingState::default();
        for node in &self.body {
            validate_node(node, 1, ancestors, &mut count)?;
        }
        let visible_plain = self.plain_text();
        for action in &self.actions {
            validate_action(action, self, &visible_plain)?;
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|error| EventDataError::Data(error.to_string()))?
            .len();
        if bytes > MAX_VIEW_CARD_BYTES {
            return Err(EventDataError::Data(format!(
                "a view Card must be at most {} KiB",
                MAX_VIEW_CARD_BYTES / 1024
            )));
        }
        Ok(())
    }

    /// Returns a compact one-line summary for Thread previews.
    #[must_use]
    pub fn summary_line(&self) -> String {
        let title = self.title.trim();
        match self
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|subtitle| !subtitle.is_empty())
        {
            Some(subtitle) => format!("{title} — {subtitle}"),
            None => title.to_owned(),
        }
    }

    /// Renders the Card's informational content as clean plain text for history
    /// replay, CLI listings, and external messaging channels.
    ///
    /// Footer UI actions are omitted so history replay never confuses suggested
    /// follow-up buttons with statements the Bot made.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut lines = Vec::new();
        let title = self.title.trim();
        if !title.is_empty() {
            lines.push(title.to_owned());
        }
        if let Some(subtitle) = self
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|subtitle| !subtitle.is_empty())
        {
            lines.push(subtitle.to_owned());
        }
        render_nodes_plain(&self.body, 0, &mut lines);
        lines.join("\n")
    }
}

#[derive(Clone, Copy, Default)]
struct NestingState {
    in_row: bool,
    in_tabs: bool,
    in_fold: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn normalize_optional_single_line(value: Option<String>, drop_empty: bool) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if drop_empty && trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn normalize_multiline(value: String) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

fn normalize_node(node: ViewCardNode, drop_empty: bool) -> ViewCardNode {
    match node {
        ViewCardNode::Row { items } => ViewCardNode::Row {
            items: items
                .into_iter()
                .map(|item| normalize_node(item, drop_empty))
                .collect(),
        },
        ViewCardNode::Divider => ViewCardNode::Divider,
        ViewCardNode::Text { text, muted } => ViewCardNode::Text {
            text: normalize_multiline(text),
            muted,
        },
        ViewCardNode::Metric {
            label,
            value,
            note,
            tone,
        } => ViewCardNode::Metric {
            label: label.trim().to_owned(),
            value: value.trim().to_owned(),
            note: normalize_optional_single_line(note, drop_empty),
            tone,
        },
        ViewCardNode::Detail { label, value, note } => ViewCardNode::Detail {
            label: label.trim().to_owned(),
            value: value.trim().to_owned(),
            note: normalize_optional_single_line(note, drop_empty),
        },
        ViewCardNode::Badge { label, tone } => ViewCardNode::Badge {
            label: label.trim().to_owned(),
            tone,
        },
        ViewCardNode::Meter {
            label,
            value,
            max,
            value_text,
            tone,
        } => ViewCardNode::Meter {
            label: label.trim().to_owned(),
            value,
            max,
            value_text: normalize_optional_single_line(value_text, drop_empty),
            tone,
        },
        ViewCardNode::Tabs { items } => ViewCardNode::Tabs {
            items: items
                .into_iter()
                .map(|tab| ViewCardTab {
                    label: tab.label.trim().to_owned(),
                    body: tab
                        .body
                        .into_iter()
                        .map(|child| normalize_node(child, drop_empty))
                        .collect(),
                })
                .collect(),
        },
        ViewCardNode::Fold {
            title,
            body,
            default_open,
        } => ViewCardNode::Fold {
            title: title.trim().to_owned(),
            body: body
                .into_iter()
                .map(|child| normalize_node(child, drop_empty))
                .collect(),
            default_open,
        },
    }
}

fn normalize_action(action: ViewCardAction) -> ViewCardAction {
    match action {
        ViewCardAction::Prompt { text } => ViewCardAction::Prompt {
            text: text.trim().to_owned(),
        },
        ViewCardAction::Copy { label, text } => ViewCardAction::Copy {
            label: label.trim().to_owned(),
            text: normalize_multiline(text),
        },
    }
}

fn scrub_node(node: &mut ViewCardNode, scrub: &mut impl FnMut(&str) -> String) {
    match node {
        ViewCardNode::Row { items } => {
            for item in items {
                scrub_node(item, scrub);
            }
        }
        ViewCardNode::Divider => {}
        ViewCardNode::Text { text, .. } => {
            *text = scrub(text);
        }
        ViewCardNode::Metric {
            label, value, note, ..
        } => {
            *label = scrub(label);
            *value = scrub(value);
            if let Some(note) = note {
                *note = scrub(note);
            }
        }
        ViewCardNode::Detail { label, value, note } => {
            *label = scrub(label);
            *value = scrub(value);
            if let Some(note) = note {
                *note = scrub(note);
            }
        }
        ViewCardNode::Badge { label, .. } => {
            *label = scrub(label);
        }
        ViewCardNode::Meter {
            label, value_text, ..
        } => {
            *label = scrub(label);
            if let Some(value_text) = value_text {
                *value_text = scrub(value_text);
            }
        }
        ViewCardNode::Tabs { items } => {
            for tab in items {
                tab.label = scrub(&tab.label);
                for child in &mut tab.body {
                    scrub_node(child, scrub);
                }
            }
        }
        ViewCardNode::Fold { title, body, .. } => {
            *title = scrub(title);
            for child in body {
                scrub_node(child, scrub);
            }
        }
    }
}

fn validate_node(
    node: &ViewCardNode,
    depth: usize,
    ancestors: NestingState,
    count: &mut usize,
) -> Result<(), EventDataError> {
    if depth > MAX_VIEW_CARD_DEPTH {
        return Err(EventDataError::Data(format!(
            "a view Card may nest at most {MAX_VIEW_CARD_DEPTH} levels deep"
        )));
    }
    *count += 1;
    if *count > MAX_VIEW_CARD_NODES {
        return Err(EventDataError::Data(format!(
            "a view Card carries at most {MAX_VIEW_CARD_NODES} nodes"
        )));
    }
    match node {
        ViewCardNode::Row { items } => {
            if ancestors.in_row {
                return Err(EventDataError::Data(
                    "a view Card row cannot nest inside another row".to_owned(),
                ));
            }
            if items.len() < MIN_VIEW_CARD_ROW_ITEMS || items.len() > MAX_VIEW_CARD_ROW_ITEMS {
                return Err(EventDataError::Data(format!(
                    "a view Card row must carry {MIN_VIEW_CARD_ROW_ITEMS} to {MAX_VIEW_CARD_ROW_ITEMS} items"
                )));
            }
            let next = NestingState {
                in_row: true,
                ..ancestors
            };
            for item in items {
                validate_node(item, depth + 1, next, count)?;
            }
        }
        ViewCardNode::Divider => {
            if ancestors.in_row {
                return Err(EventDataError::Data(
                    "a view Card divider cannot sit inside a row".to_owned(),
                ));
            }
        }
        ViewCardNode::Text { text, .. } => {
            check_multiline(text, MAX_VIEW_CARD_TEXT_CHARS, "a view Card text node")?;
        }
        ViewCardNode::Metric {
            label, value, note, ..
        } => {
            check_single_line(label, MAX_VIEW_CARD_LABEL_CHARS, "a metric label")?;
            check_single_line(value, MAX_VIEW_CARD_VALUE_CHARS, "a metric value")?;
            if let Some(note) = note {
                check_single_line(note, MAX_VIEW_CARD_NOTE_CHARS, "a metric note")?;
            }
        }
        ViewCardNode::Detail { label, value, note } => {
            check_single_line(label, MAX_VIEW_CARD_LABEL_CHARS, "a detail label")?;
            check_single_line(value, MAX_VIEW_CARD_VALUE_CHARS, "a detail value")?;
            if let Some(note) = note {
                check_single_line(note, MAX_VIEW_CARD_NOTE_CHARS, "a detail note")?;
            }
        }
        ViewCardNode::Badge { label, .. } => {
            check_single_line(label, MAX_VIEW_CARD_LABEL_CHARS, "a badge label")?;
        }
        ViewCardNode::Meter {
            label,
            value,
            max,
            value_text,
            ..
        } => {
            check_single_line(label, MAX_VIEW_CARD_LABEL_CHARS, "a meter label")?;
            if !value.is_finite() || *value < 0.0 {
                return Err(EventDataError::Data(
                    "a meter value must be a finite non-negative number".to_owned(),
                ));
            }
            if !max.is_finite() || *max <= 0.0 {
                return Err(EventDataError::Data(
                    "a meter max must be a finite positive number".to_owned(),
                ));
            }
            if let Some(value_text) = value_text {
                check_single_line(value_text, MAX_VIEW_CARD_NOTE_CHARS, "a meter value_text")?;
            }
        }
        ViewCardNode::Tabs { items } => {
            if ancestors.in_row {
                return Err(EventDataError::Data(
                    "a view Card tabs group cannot nest inside a row".to_owned(),
                ));
            }
            if ancestors.in_tabs {
                return Err(EventDataError::Data(
                    "a view Card tabs group cannot nest inside another tabs group".to_owned(),
                ));
            }
            if ancestors.in_fold {
                return Err(EventDataError::Data(
                    "a view Card tabs group cannot nest inside a fold".to_owned(),
                ));
            }
            if items.len() < MIN_VIEW_CARD_TABS || items.len() > MAX_VIEW_CARD_TABS {
                return Err(EventDataError::Data(format!(
                    "a view Card tabs group must carry {MIN_VIEW_CARD_TABS} to {MAX_VIEW_CARD_TABS} tabs"
                )));
            }
            let next = NestingState {
                in_tabs: true,
                ..ancestors
            };
            for tab in items {
                check_single_line(&tab.label, MAX_VIEW_CARD_LABEL_CHARS, "a tab label")?;
                if tab.body.is_empty() {
                    return Err(EventDataError::Data(
                        "each tab in a view Card must carry at least one node".to_owned(),
                    ));
                }
                for child in &tab.body {
                    validate_node(child, depth + 1, next, count)?;
                }
            }
        }
        ViewCardNode::Fold { title, body, .. } => {
            if ancestors.in_fold {
                return Err(EventDataError::Data(
                    "a view Card fold cannot nest inside another fold".to_owned(),
                ));
            }
            check_single_line(title, MAX_VIEW_CARD_LABEL_CHARS, "a fold title")?;
            if body.is_empty() {
                return Err(EventDataError::Data(
                    "a view Card fold must carry at least one node".to_owned(),
                ));
            }
            let next = NestingState {
                in_fold: true,
                ..ancestors
            };
            for child in body {
                validate_node(child, depth + 1, next, count)?;
            }
        }
    }
    Ok(())
}

fn validate_action(
    action: &ViewCardAction,
    card: &ViewCardInput,
    visible_plain: &str,
) -> Result<(), EventDataError> {
    match action {
        ViewCardAction::Prompt { text } => {
            check_single_line(text, MAX_VIEW_CARD_PROMPT_CHARS, "a prompt action text")
        }
        ViewCardAction::Copy { label, text } => {
            check_single_line(label, MAX_VIEW_CARD_LABEL_CHARS, "a copy action label")?;
            check_multiline(text, MAX_VIEW_CARD_TEXT_CHARS, "a copy action text")?;
            // Prevent hidden multiline payloads (pastejacking) behind a benign
            // button label: multiline copy text must appear verbatim in the
            // Card's visible content (either in rendered plain text or directly
            // in a body text node, which may be indented inside tabs/folds).
            if text.contains('\n') && !contains_visible_multiline(card, visible_plain, text) {
                return Err(EventDataError::Data(
                    "multiline copy action text must appear verbatim in the view Card body"
                        .to_owned(),
                ));
            }
            Ok(())
        }
    }
}

fn contains_visible_multiline(card: &ViewCardInput, visible_plain: &str, needle: &str) -> bool {
    strip_markdown_definitions(visible_plain).contains(needle)
        || card.body.iter().any(|node| {
            any_node_text(node, &mut |text| {
                strip_markdown_definitions(text).contains(needle)
            })
        })
}

/// Drops Markdown reference link definition blocks (`[label]: url "title"`) so
/// invisible link-definition titles cannot satisfy the multiline `copy` guard.
fn strip_markdown_definitions(text: &str) -> String {
    let mut kept = Vec::new();
    let mut skip_continuation = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[')
            && let Some(close) = trimmed.find("]:")
            && close > 1
        {
            skip_continuation = true;
            continue;
        }
        if skip_continuation {
            if trimmed.is_empty() {
                skip_continuation = false;
                kept.push(line);
            }
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn any_node_meter_number(node: &ViewCardNode, predicate: &mut impl FnMut(f64) -> bool) -> bool {
    match node {
        ViewCardNode::Row { items } => items
            .iter()
            .any(|item| any_node_meter_number(item, predicate)),
        ViewCardNode::Meter { value, max, .. } => predicate(*value) || predicate(*max),
        ViewCardNode::Tabs { items } => items.iter().any(|tab| {
            tab.body
                .iter()
                .any(|child| any_node_meter_number(child, predicate))
        }),
        ViewCardNode::Fold { body, .. } => body
            .iter()
            .any(|child| any_node_meter_number(child, predicate)),
        ViewCardNode::Divider
        | ViewCardNode::Text { .. }
        | ViewCardNode::Metric { .. }
        | ViewCardNode::Detail { .. }
        | ViewCardNode::Badge { .. } => false,
    }
}

fn any_node_text(node: &ViewCardNode, predicate: &mut impl FnMut(&str) -> bool) -> bool {
    match node {
        ViewCardNode::Row { items } => items.iter().any(|item| any_node_text(item, predicate)),
        ViewCardNode::Divider => false,
        ViewCardNode::Text { text, .. } => predicate(text),
        ViewCardNode::Metric {
            label, value, note, ..
        }
        | ViewCardNode::Detail { label, value, note } => {
            predicate(label) || predicate(value) || note.as_deref().is_some_and(predicate)
        }
        ViewCardNode::Badge { label, .. } => predicate(label),
        ViewCardNode::Meter {
            label, value_text, ..
        } => predicate(label) || value_text.as_deref().is_some_and(predicate),
        ViewCardNode::Tabs { items } => items.iter().any(|tab| {
            predicate(&tab.label) || tab.body.iter().any(|child| any_node_text(child, predicate))
        }),
        ViewCardNode::Fold { title, body, .. } => {
            predicate(title) || body.iter().any(|child| any_node_text(child, predicate))
        }
    }
}

fn sanitize_tool_card_json(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, entry) in map {
        if entry.is_null() {
            continue;
        }
        if key == "subtitle" && entry.as_str().is_some_and(|s| s.trim().is_empty()) {
            continue;
        }
        let cleaned = match key.as_str() {
            "body" => match entry {
                Value::Array(items) => Value::Array(items.iter().map(sanitize_tool_node).collect()),
                other => other.clone(),
            },
            "actions" => match entry {
                Value::Array(items) => {
                    Value::Array(items.iter().map(sanitize_tool_action).collect())
                }
                other => other.clone(),
            },
            _ => entry.clone(),
        };
        out.insert(key.clone(), cleaned);
    }
    Value::Object(out)
}

fn sanitize_tool_node(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let kind = map.get("kind").and_then(Value::as_str);
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, entry) in map {
        if entry.is_null() {
            continue;
        }
        if matches!(key.as_str(), "note" | "value_text" | "tone")
            && entry.as_str().is_some_and(|s| s.trim().is_empty())
        {
            continue;
        }
        match (kind, key.as_str()) {
            (Some("metric" | "detail"), "value") => {
                let coerced = match entry {
                    Value::Number(num) => Value::String(num.to_string()),
                    other => other.clone(),
                };
                out.insert(key.clone(), coerced);
            }
            (Some("meter"), "value" | "max") => {
                let coerced = match entry {
                    Value::String(text) => text
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .map(|n| if n == 0.0 { 0.0 } else { n })
                        .and_then(serde_json::Number::from_f64)
                        .map_or_else(|| entry.clone(), Value::Number),
                    Value::Number(num) if num.as_f64() == Some(0.0) => {
                        serde_json::Number::from_f64(0.0)
                            .map_or_else(|| entry.clone(), Value::Number)
                    }
                    other => other.clone(),
                };
                out.insert(key.clone(), coerced);
            }
            (Some("metric"), "tone") => {
                if let Some(tone) = entry.as_str()
                    && matches!(tone, "neutral" | "success" | "danger")
                {
                    out.insert(key.clone(), entry.clone());
                }
            }
            (Some("meter"), "tone") => {
                if let Some(tone) = entry.as_str()
                    && matches!(tone, "accent" | "success" | "danger")
                {
                    out.insert(key.clone(), entry.clone());
                }
            }
            (Some("fold"), "label")
                if !map
                    .get("title")
                    .is_some_and(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())) =>
            {
                out.insert("title".to_owned(), entry.clone());
            }
            (Some("row"), "items") => {
                let cleaned = match entry {
                    Value::Array(items) => {
                        Value::Array(items.iter().map(sanitize_tool_node).collect())
                    }
                    other => other.clone(),
                };
                out.insert(key.clone(), cleaned);
            }
            (Some("tabs"), "items") => {
                let cleaned = match entry {
                    Value::Array(items) => {
                        Value::Array(items.iter().map(sanitize_tool_tab).collect())
                    }
                    other => other.clone(),
                };
                out.insert(key.clone(), cleaned);
            }
            (Some("fold"), "body") => {
                let cleaned = match entry {
                    Value::Array(items) => {
                        Value::Array(items.iter().map(sanitize_tool_node).collect())
                    }
                    other => other.clone(),
                };
                out.insert(key.clone(), cleaned);
            }
            _ => {
                out.insert(key.clone(), entry.clone());
            }
        }
    }
    Value::Object(out)
}

fn sanitize_tool_tab(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, entry) in map {
        if entry.is_null() {
            continue;
        }
        if key == "kind" && entry.as_str() == Some("tab") {
            continue;
        }
        if key == "body" {
            let cleaned = match entry {
                Value::Array(items) => Value::Array(items.iter().map(sanitize_tool_node).collect()),
                other => other.clone(),
            };
            out.insert(key.clone(), cleaned);
        } else {
            out.insert(key.clone(), entry.clone());
        }
    }
    Value::Object(out)
}

fn sanitize_tool_action(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, entry) in map {
        if entry.is_null() {
            continue;
        }
        out.insert(key.clone(), entry.clone());
    }
    Value::Object(out)
}

fn render_nodes_plain(nodes: &[ViewCardNode], indent: usize, out: &mut Vec<String>) {
    let prefix = "  ".repeat(indent);
    for node in nodes {
        match node {
            ViewCardNode::Row { items } => {
                // Keep a compact row of scalar nodes on one line when possible.
                if items.iter().all(is_inline_scalar) {
                    let parts: Vec<String> = items.iter().filter_map(render_scalar_plain).collect();
                    if !parts.is_empty() {
                        out.push(format!("{prefix}{}", parts.join(" · ")));
                    }
                } else {
                    render_nodes_plain(items, indent, out);
                }
            }
            ViewCardNode::Divider => out.push(format!("{prefix}---")),
            ViewCardNode::Text { text, .. } => {
                for line in text.trim().lines() {
                    out.push(format!("{prefix}{line}"));
                }
            }
            ViewCardNode::Metric { .. }
            | ViewCardNode::Detail { .. }
            | ViewCardNode::Badge { .. }
            | ViewCardNode::Meter { .. } => {
                if let Some(rendered) = render_scalar_plain(node) {
                    out.push(format!("{prefix}- {rendered}"));
                }
            }
            ViewCardNode::Tabs { items } => {
                for tab in items {
                    out.push(format!("{prefix}[{}]", tab.label.trim()));
                    render_nodes_plain(&tab.body, indent + 1, out);
                }
            }
            ViewCardNode::Fold { title, body, .. } => {
                out.push(format!("{prefix}[{}]", title.trim()));
                render_nodes_plain(body, indent + 1, out);
            }
        }
    }
}

fn is_inline_scalar(node: &ViewCardNode) -> bool {
    matches!(
        node,
        ViewCardNode::Metric { .. }
            | ViewCardNode::Detail { .. }
            | ViewCardNode::Badge { .. }
            | ViewCardNode::Meter { .. }
    )
}

fn render_scalar_plain(node: &ViewCardNode) -> Option<String> {
    match node {
        ViewCardNode::Metric {
            label, value, note, ..
        }
        | ViewCardNode::Detail { label, value, note } => {
            let label = label.trim();
            let value = value.trim();
            let base = format!("{label}: {value}");
            Some(
                match note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                    Some(note) => format!("{base} ({note})"),
                    None => base,
                },
            )
        }
        ViewCardNode::Badge { label, .. } => Some(format!("[{}]", label.trim())),
        ViewCardNode::Meter {
            label,
            value,
            max,
            value_text,
            ..
        } => {
            let reading = value_text
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{value} / {max}"));
            Some(format!("{}: {reading}", label.trim()))
        }
        _ => None,
    }
}

fn contains_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(contains_null),
        Value::Object(map) => map.values().any(contains_null),
        _ => false,
    }
}

fn reject_nulls(value: &Value) -> Result<(), EventDataError> {
    if contains_null(value) {
        return Err(EventDataError::Data(
            "a view Card input cannot carry an explicit null field".to_owned(),
        ));
    }
    Ok(())
}

fn check_single_line(value: &str, max_chars: usize, what: &str) -> Result<(), EventDataError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || value.chars().any(is_disallowed_single_line_char)
    {
        return Err(EventDataError::Data(format!(
            "{what} must be 1 to {max_chars} printable characters without line breaks"
        )));
    }
    Ok(())
}

fn check_multiline(value: &str, max_chars: usize, what: &str) -> Result<(), EventDataError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || value.chars().any(is_disallowed_multiline_char)
    {
        return Err(EventDataError::Data(format!(
            "{what} must be 1 to {max_chars} printable characters"
        )));
    }
    Ok(())
}

fn is_bidi_or_zero_width(character: char) -> bool {
    // Reject bidi overrides/isolates, Unicode line/paragraph separators, and
    // invisible zero-width spaces while allowing ZWNJ (U+200C) and ZWJ (U+200D)
    // for compound emojis and RTL/Indic scripts.
    matches!(
        character,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

fn is_disallowed_single_line_char(character: char) -> bool {
    character.is_control() || is_bidi_or_zero_width(character)
}

fn is_disallowed_multiline_char(character: char) -> bool {
    (character.is_control() && !matches!(character, '\n' | '\t'))
        || is_bidi_or_zero_width(character)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::CardData;
    use serde_json::json;

    fn sample_value() -> Value {
        json!({
            "title": "Q3 Cost Comparison",
            "subtitle": "50-person team estimate",
            "body": [
                {
                    "kind": "row",
                    "items": [
                        {"kind": "metric", "label": "Monthly", "value": "$4,200", "note": "-18%", "tone": "success"},
                        {"kind": "metric", "label": "Migration", "value": "2 weeks"}
                    ]
                },
                {"kind": "divider"},
                {
                    "kind": "tabs",
                    "items": [
                        {
                            "label": "Breakdown",
                            "body": [
                                {"kind": "detail", "label": "Hosted Compute", "value": "$2,800"},
                                {"kind": "meter", "label": "Budget used", "value": 62, "max": 100, "value_text": "62%"}
                            ]
                        },
                        {
                            "label": "Risks",
                            "body": [
                                {"kind": "badge", "label": "Low risk", "tone": "success"},
                                {"kind": "text", "text": "Verify 90-day backup retention.", "muted": true}
                            ]
                        }
                    ]
                },
                {
                    "kind": "fold",
                    "title": "Assumptions",
                    "body": [
                        {"kind": "text", "text": "200 runs/day at 12k tokens."}
                    ]
                }
            ],
            "actions": [
                {"kind": "prompt", "text": "Draft a full Q3 Page from these numbers"},
                {"kind": "copy", "label": "Copy summary", "text": "Monthly $4,200 (-18%), 2 weeks."}
            ]
        })
    }

    #[test]
    fn a_valid_view_card_round_trips_and_renders_plain_text() {
        let input = ViewCardInput::from_json_value(&sample_value())
            .expect("sample card validates")
            .normalized();
        input.validate().expect("normalized card validates");

        let card = CardData {
            kind: VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(serde_json::to_value(&input).unwrap()),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
            task: None,
        };
        card.validate().expect("CardData accepts view Card");

        assert_eq!(
            input.summary_line(),
            "Q3 Cost Comparison — 50-person team estimate"
        );
        let plain = input.plain_text();
        assert!(plain.contains("Q3 Cost Comparison"));
        assert!(plain.contains("Monthly: $4,200 (-18%) · Migration: 2 weeks"));
        assert!(plain.contains("[Breakdown]"));
        assert!(plain.contains("Budget used: 62%"));
        assert!(plain.contains("[Low risk]"));
        assert!(plain.contains("[Assumptions]"));
        assert!(
            !plain.contains("Draft a full Q3 Page"),
            "footer prompt actions stay out of plain_text"
        );
    }

    #[test]
    fn view_card_rejects_disallowed_nesting_nulls_unknown_fields_and_bad_bounds() {
        let bad_cases = [
            // Empty body.
            json!({"title": "Empty", "body": []}),
            // Explicit null.
            json!({"title": "Null", "subtitle": null, "body": [{"kind": "divider"}]}),
            // Unknown field / unknown node kind / nested Card.
            json!({"title": "Extra", "body": [{"kind": "divider"}], "extra": true}),
            json!({"title": "Nested card", "body": [{"kind": "card", "title": "Inner", "body": []}]}),
            // Row with < 2 or > 4 items, or nested row / tabs inside row.
            json!({"title": "Row1", "body": [{"kind": "row", "items": [{"kind": "divider"}]}]}),
            json!({"title": "Row5", "body": [{"kind": "row", "items": [
                {"kind": "divider"}, {"kind": "divider"}, {"kind": "divider"},
                {"kind": "divider"}, {"kind": "divider"}
            ]}]}),
            json!({"title": "RowInRow", "body": [{"kind": "row", "items": [
                {"kind": "divider"},
                {"kind": "row", "items": [{"kind": "divider"}, {"kind": "divider"}]}
            ]}]}),
            json!({"title": "TabsInRow", "body": [{"kind": "row", "items": [
                {"kind": "divider"},
                {"kind": "tabs", "items": [
                    {"label": "A", "body": [{"kind": "divider"}]},
                    {"label": "B", "body": [{"kind": "divider"}]}
                ]}
            ]}]}),
            // Nested tabs and nested fold.
            json!({"title": "TabsInTabs", "body": [{"kind": "tabs", "items": [
                {"label": "A", "body": [{"kind": "tabs", "items": [
                    {"label": "A1", "body": [{"kind": "divider"}]},
                    {"label": "A2", "body": [{"kind": "divider"}]}
                ]}]},
                {"label": "B", "body": [{"kind": "divider"}]}
            ]}]}),
            json!({"title": "FoldInFold", "body": [{"kind": "fold", "title": "Outer", "body": [
                {"kind": "fold", "title": "Inner", "body": [{"kind": "divider"}]}
            ]}]}),
            json!({"title": "TabsInFold", "body": [{"kind": "fold", "title": "Outer", "body": [
                {"kind": "tabs", "items": [
                    {"label": "A", "body": [{"kind": "divider"}]},
                    {"label": "B", "body": [{"kind": "divider"}]}
                ]}
            ]}]}),
            // Exceeds MAX_VIEW_CARD_BYTES (16 KiB).
            json!({"title": "Oversized", "body": vec![json!({"kind": "text", "text": "x".repeat(MAX_VIEW_CARD_TEXT_CHARS)}); 10]}),
            // Bad meter numbers.
            json!({"title": "BadMeter", "body": [{"kind": "meter", "label": "X", "value": -1, "max": 10}]}),
            json!({"title": "ZeroMax", "body": [{"kind": "meter", "label": "X", "value": 1, "max": 0}]}),
            // Too many actions, or hidden send field on prompt.
            json!({"title": "PromptExtra", "body": [{"kind": "divider"}], "actions": [
                {"kind": "prompt", "text": "ok", "send": "secret"}
            ]}),
            json!({"title": "TooManyActions", "body": [{"kind": "divider"}], "actions": [
                {"kind": "prompt", "text": "1"},
                {"kind": "prompt", "text": "2"},
                {"kind": "prompt", "text": "3"},
                {"kind": "prompt", "text": "4"}
            ]}),
            // Control / bidi characters.
            json!({"title": "Bad\nTitle", "body": [{"kind": "divider"}]}),
            json!({"title": "Bad\u{202E}Title", "body": [{"kind": "divider"}]}),
            // Too many nodes (> 32).
            json!({"title": "TooManyNodes", "body": vec![json!({"kind": "divider"}); MAX_VIEW_CARD_NODES + 1]}),
        ];
        for case in bad_cases {
            assert!(
                ViewCardInput::from_json_value(&case).is_err(),
                "view Card unexpectedly accepted {case}"
            );
        }
    }

    #[test]
    fn scrub_text_reaches_every_string_field() {
        let mut input = ViewCardInput::from_json_value(&sample_value()).unwrap();
        input.scrub_text(|text| {
            text.replace("4,200", "[redacted]")
                .replace("90-day", "[redacted]")
        });
        let serialized = serde_json::to_string(&input).unwrap();
        assert!(!serialized.contains("4,200"));
        assert!(!serialized.contains("90-day"));
        assert!(serialized.contains("[redacted]"));
    }

    #[test]
    fn meter_rejects_non_finite_values() {
        for (value, max) in [
            (f64::NAN, 10.0),
            (f64::INFINITY, 10.0),
            (1.0, f64::NAN),
            (1.0, f64::INFINITY),
        ] {
            let card = ViewCardInput {
                title: "Meter".to_owned(),
                subtitle: None,
                body: vec![ViewCardNode::Meter {
                    label: "Usage".to_owned(),
                    value,
                    max,
                    value_text: None,
                    tone: None,
                }],
                actions: Vec::new(),
            };
            assert!(card.validate().is_err(), "accepted ({value}, {max})");
        }
    }
}
