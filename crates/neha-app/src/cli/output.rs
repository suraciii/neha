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

/// Formats a Hosted Compute duration in the compact units a list or summary
/// uses: `12h 35m`, `14m`, or `45s`.
pub(super) fn format_duration(seconds: u64) -> String {
    if seconds >= 3_600 {
        format!("{}h {}m", seconds / 3_600, seconds % 3_600 / 60)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// Formats a Hosted Compute hourly rate in micro-USD per hour, naming the
/// explicit Free rate instead of a bare zero.
pub(super) fn format_compute_price(rate_micro_usd_per_hour: u64) -> String {
    if rate_micro_usd_per_hour == 0 {
        "Free ($0/hr)".to_owned()
    } else {
        format!("{}/hr", format_hourly_rate(rate_micro_usd_per_hour))
    }
}

/// Formats one hourly rate with the precision it needs, as the client's
/// `formatHourlyRate` does: two decimals normally, up to four for a sub-cent
/// rate, and a bound rather than rounding a chargeable rate down to `$0.00`.
fn format_hourly_rate(rate_micro_usd_per_hour: u64) -> String {
    if rate_micro_usd_per_hour == 0 {
        return "$0.00".to_owned();
    }
    if rate_micro_usd_per_hour < 100 {
        return "<$0.0001".to_owned();
    }
    let mut whole = rate_micro_usd_per_hour / 1_000_000;
    // Round to four decimals, then trim trailing zeros but keep at least two.
    let mut fraction = (rate_micro_usd_per_hour % 1_000_000 + 50) / 100;
    if fraction == 10_000 {
        whole += 1;
        fraction = 0;
    }
    let mut fraction = format!("{fraction:04}");
    while fraction.len() > 2 && fraction.ends_with('0') {
        fraction.pop();
    }
    format!("${whole}.{fraction}")
}

/// Formats the body of a Hosted Compute line: the runtime, the session count
/// when there is one, and the cost when the deployment bills for compute.
pub(super) fn compute_usage_text(
    seconds: u64,
    sessions: u64,
    cost_micro_usd: Option<u64>,
) -> String {
    let mut text = format_duration(seconds);
    if sessions > 0 {
        text.push_str(&format!(" · {sessions} sessions"));
    }
    if let Some(cost) = cost_micro_usd {
        text.push_str(&format!(" · {}", neha::usage::format_micro_usd(cost)));
    }

    text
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
    use super::{compute_usage_text, format_compute_price, format_duration, visible_text};

    #[test]
    fn a_compute_duration_uses_its_largest_units() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(60), "1m");
        assert_eq!(format_duration(14 * 60), "14m");
        assert_eq!(format_duration(3_600), "1h 0m");
        assert_eq!(format_duration(12 * 3_600 + 35 * 60), "12h 35m");
    }

    #[test]
    fn a_compute_price_names_free_and_billed_rates() {
        assert_eq!(format_compute_price(0), "Free ($0/hr)");
        assert_eq!(format_compute_price(60_000), "$0.06/hr");
        // A rate below a cent keeps the digits it charges, instead of
        // rounding $0.065 up to $0.07.
        assert_eq!(format_compute_price(65_000), "$0.065/hr");
        assert_eq!(format_compute_price(5_000), "$0.005/hr");
        assert_eq!(format_compute_price(100), "$0.0001/hr");
        assert_eq!(format_compute_price(1), "<$0.0001/hr");
        assert_eq!(format_compute_price(2_500_000), "$2.50/hr");
    }

    #[test]
    fn a_compute_line_drops_the_cost_when_nothing_is_billed() {
        assert_eq!(
            compute_usage_text(45_300, 8, Some(4_200_000)),
            "12h 35m · 8 sessions · $4.20"
        );
        assert_eq!(compute_usage_text(45_300, 8, None), "12h 35m · 8 sessions");
        assert_eq!(compute_usage_text(0, 0, None), "0s");
    }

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
