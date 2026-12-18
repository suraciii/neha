//! Bounded semantic snapshots of a Hosted browser page.
//!
//! The isolated page script returns structured elements; this module applies
//! the query filter, renders readable lines with stable refs, and enforces the
//! character budget. Rendering lives in Rust so the bound and filter rules are
//! unit-tested without a browser.

use std::collections::HashSet;

use neha::computer::{MAX_BROWSER_TABS, valid_browser_ref};
use serde::Deserialize;

/// The largest snapshot text one `browser_snapshot` returns.
pub const MAX_SNAPSHOT_CHARS: usize = 12_000;

const MAX_TITLE_CHARS: usize = 160;
const MAX_URL_CHARS: usize = 512;
const MAX_NAME_CHARS: usize = 120;
const MAX_VALUE_CHARS: usize = 160;
const MAX_OPTIONS_CHARS: usize = 400;
const MAX_CONTEXT_CHARS: usize = 120;
const MAX_TEXT_CHARS: usize = 700;
const MAX_ROLE_CHARS: usize = 40;

/// One interactive control as the isolated page script found it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SnapshotElement {
    /// The stable `@eN` ref assigned in this snapshot.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The semantic role: button, link, textbox, combobox, checkbox, and so on.
    #[serde(default)]
    pub role: String,
    /// The accessible name or label text.
    #[serde(default)]
    pub name: String,
    /// The current value of a non-secret control.
    #[serde(default)]
    pub value: Option<String>,
    /// The placeholder text, when the control has one.
    #[serde(default)]
    pub placeholder: Option<String>,
    /// The selectable options of a combobox, rendered as `value=label` pairs.
    #[serde(default)]
    pub options: Option<String>,
    /// Whether the control is disabled.
    #[serde(default)]
    pub disabled: bool,
    /// Whether the control is not visible on the page.
    #[serde(default)]
    pub hidden: bool,
    /// Whether the control is a secret input; its value is never read.
    #[serde(default)]
    pub secret: bool,
    /// The checked state for a checkbox, radio, or switch.
    #[serde(default)]
    pub checked: Option<bool>,
    /// A short hierarchy or heading context for the control.
    #[serde(default)]
    pub context: Option<String>,
}

/// The structured page answer the isolated script returns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SnapshotData {
    /// The frame's current URL.
    #[serde(default)]
    pub url: String,
    /// The document title.
    #[serde(default)]
    pub title: String,
    /// The frame's current origin.
    #[serde(default)]
    pub origin: String,
    /// The candidate controls, bounded by the script.
    #[serde(default)]
    pub elements: Vec<SnapshotElement>,
    /// How many candidate controls the script found in total.
    #[serde(default)]
    pub total: usize,
    /// How many candidate controls were visible on the page.
    #[serde(default)]
    pub visible: usize,
    /// How many of them were hidden.
    #[serde(default)]
    pub hidden: usize,
    /// How many `<iframe>` or `<frame>` elements the snapshot traversal saw.
    ///
    /// Frame documents are not part of this snapshot; the count tells the
    /// Model to reach for `screen_act` or `screenshot` when it needs them.
    #[serde(default)]
    pub iframes: usize,
    /// A bounded visible-text excerpt of the page.
    #[serde(default)]
    pub text: String,
}

/// One open tab in the snapshot header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    /// The zero-based tab index used by `switch_tab`.
    pub index: usize,
    /// The document title, if Chromium reported one.
    pub title: String,
    /// The document URL, if Chromium reported one.
    pub url: String,
    /// Whether this is the tab the snapshot read.
    pub current: bool,
}

/// A rendered snapshot and the refs that remain valid from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedSnapshot {
    /// The bounded text the Model reads.
    pub text: String,
    /// Control refs shown for visible controls in this snapshot.
    pub valid_refs: HashSet<String>,
    /// The origin the snapshot was taken on, for the secret origin check.
    pub origin: String,
    /// The URL the snapshot was taken on.
    pub url: String,
}

/// Formats one snapshot with the default character budget.
#[must_use]
pub fn format_snapshot(
    data: &SnapshotData,
    tabs: &[TabInfo],
    query: Option<&str>,
) -> FormattedSnapshot {
    format_snapshot_with_limit(data, tabs, query, MAX_SNAPSHOT_CHARS)
}

/// Formats one snapshot with an explicit character budget.
#[must_use]
pub fn format_snapshot_with_limit(
    data: &SnapshotData,
    tabs: &[TabInfo],
    query: Option<&str>,
    limit: usize,
) -> FormattedSnapshot {
    let query = query.map(str::trim).filter(|query| !query.is_empty());
    let url = clean(data.url.trim(), MAX_URL_CHARS);
    let url = if url.is_empty() {
        "about:blank".to_owned()
    } else {
        url
    };
    let title = clean(&data.title, MAX_TITLE_CHARS);
    let mut header = format!(
        "URL: {url}\nTitle: {}",
        if title.is_empty() {
            "(untitled)"
        } else {
            &title
        }
    );
    if tabs.len() > 1 {
        header.push_str(&format!("\nTabs: {}", tabs.len()));
        for tab in tabs.iter().take(MAX_BROWSER_TABS) {
            let title = clean(&tab.title, MAX_TITLE_CHARS);
            let tab_url = clean(&tab.url, MAX_URL_CHARS);
            header.push_str(&format!(
                "\n  [{}] {} ({}){}",
                tab.index,
                if title.is_empty() {
                    "(untitled)"
                } else {
                    &title
                },
                if tab_url.is_empty() {
                    "about:blank"
                } else {
                    &tab_url
                },
                if tab.current { " [current]" } else { "" }
            ));
        }
        if tabs.len() > MAX_BROWSER_TABS {
            header.push_str(&format!(
                "\n  ... and {} more tabs",
                tabs.len() - MAX_BROWSER_TABS
            ));
        }
    }
    if data.iframes > 0 {
        header.push_str(&format!(
            "\nIframes: {} (content inside frames is not included; use screen_act or a screenshot to inspect it)",
            data.iframes
        ));
    }

    let returned_visible = data
        .elements
        .iter()
        .filter(|element| !element.hidden)
        .count();
    let visible_total = data.visible.max(returned_visible);
    let query_lower = query.map(str::to_lowercase);
    let selected: Vec<&SnapshotElement> = match &query_lower {
        Some(query) => data
            .elements
            .iter()
            .filter(|element| element_matches(element, query))
            .collect(),
        None => data
            .elements
            .iter()
            // A hidden file input is a usable upload target; it stays in the
            // snapshot with its `@eN` ref and a `[hidden]` marker.
            .filter(|element| !element.hidden || is_hidden_file_input(element))
            .collect(),
    };

    if let Some(query_text) = query {
        let quoted = format!("{query_text:?}");
        if selected.is_empty() {
            let text = clean(&data.text, MAX_TEXT_CHARS);
            let mut output = header;
            output.push_str(&format!(
                "\nNo interactive controls matched {quoted} (page has {visible_total} visible controls)."
            ));
            if !text.is_empty() {
                output.push_str("\nPage text: ");
                output.push_str(&text);
            }
            let output = truncate_chars(&output, limit);
            return FormattedSnapshot {
                text: output,
                valid_refs: HashSet::new(),
                origin: data.origin.clone(),
                url: data.url.clone(),
            };
        }
        header.push_str(&format!(
            "\nControls matching {quoted} ({} of {} visible):",
            selected.iter().filter(|element| !element.hidden).count(),
            visible_total
        ));
    } else if visible_total == 0 && !selected.iter().any(|element| is_hidden_file_input(element)) {
        let text = clean(&data.text, MAX_TEXT_CHARS);
        let mut output = header;
        output.push_str("\nNo interactive controls found on this page.");
        if data.hidden > 0 || data.total > 0 && data.elements.is_empty() {
            let hidden = data.hidden.max(data.total);
            if hidden > 0 {
                output.push_str(&format!(" ({hidden} hidden controls not shown)"));
            }
        }
        if !text.is_empty() {
            output.push_str("\nPage text: ");
            output.push_str(&text);
        } else {
            output.push_str("\nThe page appears blank.");
        }
        let output = truncate_chars(&output, limit);
        return FormattedSnapshot {
            text: output,
            valid_refs: HashSet::new(),
            origin: data.origin.clone(),
            url: data.url.clone(),
        };
    } else {
        let hidden = data
            .elements
            .iter()
            .filter(|element| element.hidden)
            .count()
            .max(data.hidden);
        header.push_str(&format!("\nControls: {visible_total} visible"));
        if hidden > 0 {
            header.push_str(&format!(", {hidden} hidden"));
        }
        header.push(':');
    }

    let mut output = header;
    let mut valid_refs = HashSet::new();
    let mut rendered = 0usize;
    let mut truncated = false;
    // Leave room for the truncation notice so a rendered line is never cut in
    // half while its ref stays advertised.
    let line_budget = limit.saturating_sub(180);
    for element in &selected {
        let line = render_element(element, query.is_some());
        let projected = output.chars().count() + 1 + line.chars().count();
        if projected > line_budget {
            truncated = true;
            break;
        }
        output.push('\n');
        output.push_str(&line);
        rendered += 1;
        if (!element.hidden || is_hidden_file_input(element))
            && valid_browser_ref(&element.reference)
        {
            valid_refs.insert(element.reference.clone());
        }
    }
    if query.is_none()
        && data.total > data.elements.len() + data.hidden
        && !truncated
        && selected.len() == data.elements.len()
    {
        let note = format!(
            "\n... {} candidate controls were found; only the first {} were read. Use query to filter.",
            data.total,
            data.elements.len()
        );
        let remaining = limit.saturating_sub(output.chars().count());
        if note.chars().count() <= remaining {
            output.push_str(&note);
        }
    }
    if truncated {
        let remaining = selected.len().saturating_sub(rendered);
        let notice = format!(
            "\n... snapshot truncated at {limit} characters; {remaining} more controls not shown. Use query to filter."
        );
        let notice_len = notice.chars().count();
        if notice_len >= limit {
            output = truncate_chars(notice.trim_start_matches('\n'), limit);
        } else {
            let keep = limit - notice_len;
            output = truncate_at_line(&output, keep);
            output.push_str(&notice);
        }
    }
    valid_refs.retain(|reference| output.contains(&format!("{reference} ")));
    FormattedSnapshot {
        text: output,
        valid_refs,
        origin: data.origin.clone(),
        url: data.url.clone(),
    }
}

/// Whether one control matches a lowercase query in its role, name, value,
/// placeholder, options, or context.
fn element_matches(element: &SnapshotElement, query: &str) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(query);
    contains(&element.role)
        || contains(&element.name)
        || element.value.as_deref().is_some_and(contains)
        || element.placeholder.as_deref().is_some_and(contains)
        || element.options.as_deref().is_some_and(contains)
        || element.context.as_deref().is_some_and(contains)
}

/// Renders one control line.
fn render_element(element: &SnapshotElement, include_context: bool) -> String {
    let role = clean(&element.role, MAX_ROLE_CHARS);
    let role = if role.is_empty() {
        "control".to_owned()
    } else {
        role
    };
    let name = clean(&element.name, MAX_NAME_CHARS);
    let mut line = if element.hidden && !is_hidden_file_input(element) {
        // A hidden control has no usable ref: it may appear in a filtered
        // query for diagnostics, but actions cannot target it.
        format!("{role} {name:?}")
    } else {
        format!("{} {} {name:?}", element.reference, role)
    };
    if element.secret {
        line.push_str(" (secret)");
    }
    if let Some(value) = element
        .value
        .as_deref()
        .map(|value| clean(value, MAX_VALUE_CHARS))
        .filter(|value| !value.is_empty())
    {
        line.push_str(&format!(" value={value:?}"));
    }
    if let Some(placeholder) = element
        .placeholder
        .as_deref()
        .map(|placeholder| clean(placeholder, MAX_NAME_CHARS))
        .filter(|placeholder| !placeholder.is_empty())
    {
        line.push_str(&format!(" placeholder={placeholder:?}"));
    }
    if let Some(options) = element
        .options
        .as_deref()
        .map(|options| clean(options, MAX_OPTIONS_CHARS))
        .filter(|options| !options.is_empty())
    {
        line.push_str(&format!(" options=[{options}]"));
    }
    if let Some(checked) = element.checked {
        line.push_str(if checked {
            " [checked]"
        } else {
            " [unchecked]"
        });
    }
    if element.disabled {
        line.push_str(" [disabled]");
    }
    if element.hidden {
        line.push_str(" [hidden]");
    }
    if include_context
        && let Some(context) = element
            .context
            .as_deref()
            .map(|context| clean(context, MAX_CONTEXT_CHARS))
            .filter(|context| !context.is_empty())
    {
        line.push_str(&format!(" in: {context}"));
    }
    line
}

/// Whether a hidden control is still a usable upload target.
fn is_hidden_file_input(element: &SnapshotElement) -> bool {
    element.hidden && element.role == "file_input" && !element.disabled
}

/// Collapses whitespace and control characters into single spaces and bounds
/// the character count.
fn clean(text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    let mut pending_space = false;
    for character in text.chars() {
        if character.is_control() || character.is_whitespace() {
            pending_space = !output.is_empty();
            continue;
        }
        if pending_space {
            output.push(' ');
            pending_space = false;
        }
        output.push(character);
    }
    truncate_chars(output.trim(), max_chars)
}

/// Truncates text to `max_chars`, appending an ellipsis when shortened.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut output: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    output.push('…');
    output
}

/// Truncates text at a line boundary when possible, then by characters.
fn truncate_at_line(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    if let Some(newline) = cut.rfind('\n') {
        cut.truncate(newline);
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(reference: &str, role: &str, name: &str) -> SnapshotElement {
        SnapshotElement {
            reference: reference.to_owned(),
            role: role.to_owned(),
            name: name.to_owned(),
            ..SnapshotElement::default()
        }
    }

    fn page() -> SnapshotData {
        SnapshotData {
            url: "https://example.com/login".to_owned(),
            title: "Example login".to_owned(),
            origin: "https://example.com".to_owned(),
            elements: vec![
                SnapshotElement {
                    placeholder: Some("you@example.com".to_owned()),
                    value: Some("ada@example.com".to_owned()),
                    ..element("@e1", "textbox", "Email")
                },
                SnapshotElement {
                    secret: true,
                    placeholder: Some("Password".to_owned()),
                    ..element("@e2", "textbox", "Password")
                },
                element("@e3", "button", "Sign in"),
                SnapshotElement {
                    disabled: true,
                    ..element("@e4", "link", "Forgot password?")
                },
                SnapshotElement {
                    options: Some("us=United States, ca=Canada".to_owned()),
                    value: Some("Canada".to_owned()),
                    ..element("@e5", "combobox", "Country")
                },
            ],
            total: 5,
            visible: 5,
            hidden: 0,
            iframes: 0,
            text: "Welcome back. Sign in to continue.".to_owned(),
        }
    }

    #[test]
    fn a_snapshot_reports_iframes_and_keeps_hidden_file_inputs_usable() {
        let mut data = SnapshotData {
            url: "https://example.com/upload".to_owned(),
            title: "Upload".to_owned(),
            origin: "https://example.com".to_owned(),
            elements: vec![SnapshotElement {
                hidden: true,
                ..element("@e1", "file_input", "Upload")
            }],
            total: 1,
            hidden: 1,
            visible: 0,
            iframes: 2,
            text: String::new(),
        };
        assert!(is_hidden_file_input(&data.elements[0]));
        let formatted = format_snapshot(&data, &[], None);
        assert!(formatted.text.contains("Iframes: 2"), "{}", formatted.text);
        assert!(
            formatted
                .text
                .contains("@e1 file_input \"Upload\" [hidden]"),
            "a hidden file input keeps a usable ref: {}",
            formatted.text
        );
        assert!(formatted.valid_refs.contains("@e1"));

        // A disabled hidden file input is neither listed nor usable.
        data.elements[0].disabled = true;
        let disabled = format_snapshot(&data, &[], None);
        assert!(!disabled.text.contains("@e1"), "{}", disabled.text);
        assert!(disabled.valid_refs.is_empty());
    }

    #[test]
    fn a_snapshot_renders_bounded_controls_and_marks_state() {
        let formatted = format_snapshot(&page(), &[], None);
        let text = &formatted.text;
        assert!(text.starts_with("URL: https://example.com/login\nTitle: Example login"));
        assert!(text.contains(
            "@e1 textbox \"Email\" value=\"ada@example.com\" placeholder=\"you@example.com\""
        ));
        assert!(text.contains("@e2 textbox \"Password\" (secret) placeholder=\"Password\""));
        assert!(
            !text.contains("ada@example.com\"") || text.matches("ada@example.com").count() == 1
        );
        assert!(text.contains("@e3 button \"Sign in\""));
        assert!(text.contains("@e4 link \"Forgot password?\" [disabled]"));
        assert!(text.contains(
            "@e5 combobox \"Country\" value=\"Canada\" options=[us=United States, ca=Canada]"
        ));
        assert_eq!(
            formatted.valid_refs,
            ["@e1", "@e2", "@e3", "@e4", "@e5"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        assert_eq!(formatted.origin, "https://example.com");
    }

    #[test]
    fn a_query_filters_controls_and_keeps_context() {
        let mut data = page();
        data.elements[2].context = Some("main > form".to_owned());
        let formatted = format_snapshot(&data, &[], Some("  SIGN "));
        assert!(
            formatted
                .text
                .contains("Controls matching \"SIGN\" (1 of 5 visible):")
        );
        assert!(
            formatted
                .text
                .contains("@e3 button \"Sign in\" in: main > form")
        );
        assert!(!formatted.text.contains("@e1 textbox"));
        assert_eq!(
            formatted.valid_refs,
            ["@e3"].into_iter().map(str::to_owned).collect()
        );

        // A query that matches only page text returns the text excerpt.
        let formatted = format_snapshot(&data, &[], Some("welcome"));
        assert!(
            formatted
                .text
                .contains("No interactive controls matched \"welcome\"")
        );
        assert!(formatted.text.contains("Welcome back."));
        assert!(formatted.valid_refs.is_empty());

        // A hidden match is shown with [hidden] but cannot be used as a ref.
        data.elements[3].hidden = true;
        data.elements[3].name = "Hidden admin".to_owned();
        let formatted = format_snapshot(
            &data,
            &[TabInfo {
                index: 0,
                title: "Example login".to_owned(),
                url: "https://example.com/login".to_owned(),
                current: true,
            }],
            Some("hidden admin"),
        );
        assert!(formatted.text.contains("[hidden]"));
        assert!(!formatted.text.contains('@'), "{}", formatted.text);
        assert!(formatted.valid_refs.is_empty());
    }

    #[test]
    fn an_empty_page_reports_its_text_or_blankness() {
        let data = SnapshotData {
            url: "https://example.com".to_owned(),
            origin: "https://example.com".to_owned(),
            text: "A page with no buttons.".to_owned(),
            ..SnapshotData::default()
        };
        let formatted = format_snapshot(&data, &[], None);
        assert!(
            formatted
                .text
                .contains("No interactive controls found on this page.")
        );
        assert!(
            formatted
                .text
                .contains("Page text: A page with no buttons.")
        );
        assert!(formatted.valid_refs.is_empty());

        let blank = SnapshotData {
            url: "about:blank".to_owned(),
            ..SnapshotData::default()
        };
        let formatted = format_snapshot(&blank, &[], None);
        assert!(formatted.text.contains("The page appears blank."));
        assert!(formatted.text.contains("URL: about:blank"));
    }

    #[test]
    fn tabs_are_listed_only_when_more_than_one_exists() {
        let tabs = vec![
            TabInfo {
                index: 0,
                title: "First".to_owned(),
                url: "https://example.com/".to_owned(),
                current: false,
            },
            TabInfo {
                index: 1,
                title: "Second".to_owned(),
                url: "https://example.com/login".to_owned(),
                current: true,
            },
        ];
        let formatted = format_snapshot(&page(), &tabs, None);
        assert!(formatted.text.contains("Tabs: 2"));
        assert!(
            formatted
                .text
                .contains("  [0] First (https://example.com/)")
        );
        assert!(
            formatted
                .text
                .contains("  [1] Second (https://example.com/login) [current]")
        );
        let single = format_snapshot(&page(), &tabs[..1], None);
        assert!(!single.text.contains("Tabs:"));
    }

    #[test]
    fn the_character_budget_truncates_and_keeps_only_shown_refs() {
        let mut data = page();
        data.elements = (1..=100)
            .map(|index| element(&format!("@e{index}"), "button", &format!("Control {index}")))
            .collect();
        data.total = 100;
        let limit = 500;
        let formatted = format_snapshot_with_limit(&data, &[], None, limit);
        assert!(formatted.text.chars().count() <= limit);
        assert!(formatted.text.contains("snapshot truncated"));
        assert!(!formatted.text.contains("@e100"));
        for reference in &formatted.valid_refs {
            assert!(formatted.text.contains(reference.as_str()));
        }
        assert!(formatted.valid_refs.len() < 100);
    }

    #[test]
    fn a_snapshot_never_exceeds_its_limit_even_with_a_huge_text_excerpt() {
        let data = SnapshotData {
            url: "https://example.com".to_owned(),
            origin: "https://example.com".to_owned(),
            text: "word ".repeat(2000),
            ..SnapshotData::default()
        };
        let formatted = format_snapshot_with_limit(&data, &[], None, 300);
        assert!(formatted.text.chars().count() <= 300);
        assert!(formatted.text.contains("No interactive controls"));
    }
}
