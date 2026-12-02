//! Shared output rules: reading Space answers and escaping text for a terminal.

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use serde_json::Value;

/// Makes a memory text printable on one line.
///
/// A memory text is what the Bot or a User wrote, so it may hold a line break
/// or a terminal control sequence. Escaping those keeps one entry on one line
/// and keeps the terminal's state out of the Bot's memory. Only a control
/// character changes; a literal backslash stays as it was written.
pub(super) fn visible_text(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            // A line or paragraph separator ends a line the same way a
            // newline does.
            '\u{2028}' => shown.push_str("\\u{2028}"),
            '\u{2029}' => shown.push_str("\\u{2029}"),
            ch if ch.is_control() => {
                shown.push_str(&format!("\\u{{{:x}}}", ch as u32));
            }
            ch => shown.push(ch),
        }
    }

    shown
}

/// Escapes control characters and the escape character so a card cannot hide
/// or rewrite itself. A literal `\n` renders as `\\n`, so no raw control
/// character and no ambiguous escape reaches the reader.
pub(super) fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => escaped.push_str(&format!("\\u{{{:04x}}}", ch as u32)),
            ch => escaped.push(ch),
        }
    }

    escaped
}

/// Returns the identifier in one of the candidate fields.
pub(super) fn entity_id(value: &Value, fields: &[&str]) -> Result<Id> {
    for field in fields {
        if value.get(*field).is_some() {
            return id_of(value, field);
        }
    }

    bail!("the answer has none of {}", fields.join(", "))
}

/// Returns the entry with this identifier, when the answer has one.
pub(super) fn find_entity(list: &Value, field: &str, id: Id) -> Result<Option<Value>> {
    let wanted = id.to_string();

    Ok(list
        .as_array()
        .context("no entries in the answer")?
        .iter()
        .find(|entry| entry[field].as_str() == Some(wanted.as_str()))
        .cloned())
}

pub(super) fn id_of(value: &Value, field: &str) -> Result<Id> {
    value
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("the answer has no {field}"))?
        .parse()
        .with_context(|| format!("the answer's {field} is not an Id"))
}

pub(super) fn text_of<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("the answer has no {field}"))
}

#[cfg(test)]
mod tests {
    use super::visible_text;

    #[test]
    fn a_memory_text_escapes_controls_and_keeps_unicode() {
        assert_eq!(visible_text("plain text"), "plain text");
        assert_eq!(visible_text("one\ntwo"), r"one\ntwo");
        assert_eq!(visible_text("one\ttwo"), r"one\ttwo");
        assert_eq!(visible_text("one\rtwo"), r"one\rtwo");
        assert_eq!(visible_text("one\u{2028}two"), r"one\u{2028}two");
        // Every other control character, including the C1 block, is named.
        assert_eq!(
            visible_text("\u{0}\u{7}\u{1b}\u{7f}\u{85}"),
            r"\u{0}\u{7}\u{1b}\u{7f}\u{85}"
        );
        // Unicode that is not a control character passes through unchanged.
        assert_eq!(
            visible_text("记住：部署笔记 — naïve 📌"),
            "记住：部署笔记 — naïve 📌"
        );
        // Only a control character changes; a literal backslash stays as typed.
        assert_eq!(visible_text(r"a\nb"), r"a\nb");
    }
}
