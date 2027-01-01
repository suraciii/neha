//! Shared output rules: reading Space answers and escaping text for a terminal.

use std::io;

/// Writes one formatted line (or fragment) to standard output, treating a
/// closed downstream pipe as a normal end of output.
///
/// Rust's standard `print!` macros panic when a pipeline reader such as `head`
/// closes early. A command that already produced its answer should exit
/// quietly instead, so only non-broken-pipe errors reach the panic hook.
fn write_stdout_to(
    writer: &mut impl io::Write,
    arguments: std::fmt::Arguments<'_>,
    newline: bool,
) -> io::Result<()> {
    writer.write_fmt(arguments)?;
    if newline {
        writer.write_all(b"\n")?;
    }
    writer.flush()
}

/// Maps a broken pipe to success and keeps every other error.
fn ignore_broken_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// Writes standard output without panicking when the reader closed the pipe.
pub(crate) fn write_stdout(arguments: std::fmt::Arguments<'_>, newline: bool) {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    if let Err(error) = ignore_broken_pipe(write_stdout_to(&mut output, arguments, newline)) {
        panic!("failed printing to stdout: {error}");
    }
}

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
pub(crate) fn escape_text(text: &str) -> String {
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

/// Formats a multi-Space Hosted Compute hourly rate in Credits per hour,
/// naming the explicit Free rate instead of a bare zero.
pub(super) fn format_compute_credits_price(rate_milli_credits_per_hour: u64) -> String {
    if rate_milli_credits_per_hour == 0 {
        "Free (0 credits/hr)".to_owned()
    } else if rate_milli_credits_per_hour == neha::usage::MILLI_CREDITS_PER_CREDIT {
        "1 credit/hr".to_owned()
    } else {
        format!(
            "{} credits/hr",
            neha::usage::format_credits_rate(rate_milli_credits_per_hour)
        )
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

/// Formats the body of a Hosted Compute line in Credits for multi-Space Hosted
/// reports.
pub(super) fn compute_credits_usage_text(
    seconds: u64,
    sessions: u64,
    cost_milli_credits: Option<u64>,
) -> String {
    let mut text = format_duration(seconds);
    if sessions > 0 {
        text.push_str(&format!(" · {sessions} sessions"));
    }
    if let Some(cost) = cost_milli_credits {
        text.push_str(&format!(
            " · {}",
            neha::usage::format_credits_with_unit(cost)
        ));
    }
    text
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

    struct BrokenPipeWriter;

    impl std::io::Write for BrokenPipeWriter {
        fn write(&mut self, _buffer: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the pipe closed",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct OtherErrorWriter;

    impl std::io::Write for OtherErrorWriter {
        fn write(&mut self, _buffer: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_closed_stdout_pipe_is_not_an_error_but_other_write_errors_survive() {
        let mut broken = BrokenPipeWriter;
        assert!(
            super::ignore_broken_pipe(super::write_stdout_to(
                &mut broken,
                format_args!("answer"),
                true,
            ))
            .is_ok(),
            "a broken pipe ends output quietly"
        );

        let mut buffer = Vec::new();
        super::write_stdout_to(&mut buffer, format_args!("hello {}", 1), true).unwrap();
        assert_eq!(buffer, b"hello 1\n");

        let mut other = OtherErrorWriter;
        assert!(
            super::ignore_broken_pipe(super::write_stdout_to(
                &mut other,
                format_args!("answer"),
                true,
            ))
            .is_err(),
            "an unrelated write error is not swallowed"
        );
    }
}
