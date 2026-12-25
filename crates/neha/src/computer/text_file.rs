//! Bounded line-windowed text reading and exact literal text editing.
//!
//! Both `neha-computer` (Local/Hosted) and `neha-ssh` (SSH) share this single
//! authoritative implementation so pagination, line/byte truncation, CRLF
//! handling, binary detection, and literal replacement semantics cannot drift.

use super::{HEAD_BYTES, MAX_READ_BYTES, TAIL_BYTES, ToolOutput, looks_binary, picture_format};

/// Default and maximum number of lines returned by one `read_file` call.
pub const DEFAULT_READ_LIMIT: u32 = 2000;
/// Maximum `limit` accepted by `read_file`.
pub const MAX_READ_LIMIT: u32 = 2000;
/// Maximum Unicode scalar characters returned for a single line by `read_file`.
pub const MAX_READ_LINE_CHARS: usize = 2000;
/// Maximum UTF-8 bytes of rendered line content returned by one `read_file` call.
///
/// Matches Neha's existing single-tool-output budget (`HEAD_BYTES + TAIL_BYTES`,
/// 32 KiB) so one file read never overflows wire or context budgets.
pub const MAX_READ_OUTPUT_BYTES: usize = HEAD_BYTES + TAIL_BYTES;
/// Maximum raw bytes streamed while advancing to a requested `offset` window.
///
/// Prevents a growing or multi-gigabyte file from stalling a single read
/// indefinitely while still allowing deep pagination into large logs.
pub const MAX_READ_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// Incremental streaming builder for a bounded, 1-based line-numbered window.
///
/// Feed raw file bytes via [`Self::push_bytes`] (handling multi-byte UTF-8
/// sequences split across arbitrary chunk boundaries and stripping trailing
/// `\r` for CRLF files), stop early whenever [`Self::should_stop`] returns
/// `true`, and finalize with [`Self::finish`].
pub struct TextReadWindow {
    offset: u64,
    limit: usize,
    max_line_chars: usize,
    max_output_bytes: usize,
    total_count_scan_limit: u64,
    max_scan_bytes: u64,

    lines: Vec<(u64, String)>,
    total_lines: u64,
    output_bytes: usize,
    truncated_by_bytes: bool,
    any_line_truncated: bool,
    total_exact: bool,
    scan_limit_exceeded: bool,

    bytes_scanned: u64,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,

    line_buf: String,
    line_chars: usize,
    line_has_content: bool,
    pending_cr: bool,
    saw_more_after_window: bool,
}

impl TextReadWindow {
    /// Creates a new streaming window with the standard `read_file` caps.
    #[must_use]
    pub fn new(offset: Option<u32>, limit: Option<u32>) -> Self {
        Self::with_caps(
            u64::from(offset.unwrap_or(1).max(1)),
            limit.unwrap_or(DEFAULT_READ_LIMIT).clamp(1, MAX_READ_LIMIT) as usize,
            MAX_READ_LINE_CHARS,
            MAX_READ_OUTPUT_BYTES,
            MAX_READ_BYTES as u64,
            MAX_READ_SCAN_BYTES,
        )
    }

    /// Creates a new streaming window with explicit bounds (used directly by
    /// unit tests to exercise cap edges without allocating megabytes).
    #[must_use]
    pub fn with_caps(
        offset: u64,
        limit: usize,
        max_line_chars: usize,
        max_output_bytes: usize,
        total_count_scan_limit: u64,
        max_scan_bytes: u64,
    ) -> Self {
        Self {
            offset: offset.max(1),
            limit: limit.max(1),
            max_line_chars,
            max_output_bytes,
            total_count_scan_limit,
            max_scan_bytes,
            lines: Vec::new(),
            total_lines: 0,
            output_bytes: 0,
            truncated_by_bytes: false,
            any_line_truncated: false,
            total_exact: true,
            scan_limit_exceeded: false,
            bytes_scanned: 0,
            utf8_carry: [0; 4],
            utf8_carry_len: 0,
            line_buf: String::new(),
            line_chars: 0,
            line_has_content: false,
            pending_cr: false,
            saw_more_after_window: false,
        }
    }

    /// Returns whether the caller can stop reading more bytes from the source.
    ///
    /// Stops immediately on hitting the byte cap (its footer needs no total
    /// line count), when the window is full and the post-window line-counting
    /// scan budget has been reached, or when total bytes exceed the hard scan
    /// safety cap.
    #[must_use]
    pub fn should_stop(&self) -> bool {
        if self.truncated_by_bytes || self.scan_limit_exceeded {
            return true;
        }
        self.lines.len() >= self.limit
            && self.saw_more_after_window
            && self.bytes_scanned >= self.total_count_scan_limit
    }

    fn wants_next_line(&self) -> bool {
        !self.truncated_by_bytes
            && self.total_lines + 1 >= self.offset
            && self.lines.len() < self.limit
    }

    /// Feeds the next raw byte chunk into the streaming window.
    pub fn push_bytes(&mut self, mut chunk: &[u8]) {
        if chunk.is_empty() || self.should_stop() {
            return;
        }
        self.bytes_scanned = self.bytes_scanned.saturating_add(chunk.len() as u64);

        // Complete any trailing multi-byte UTF-8 sequence carried from the
        // previous chunk before scanning the new slice directly.
        while self.utf8_carry_len > 0 && !chunk.is_empty() {
            if self.truncated_by_bytes {
                return;
            }
            if self.lines.len() >= self.limit {
                // Pending carry bytes belong to the current line past our full
                // window and can never contain ASCII `\n`.
                self.utf8_carry_len = 0;
                self.saw_more_after_window = true;
                self.line_has_content = true;
                break;
            }
            let mut combined = [0u8; 8];
            let carry = self.utf8_carry_len;
            combined[..carry].copy_from_slice(&self.utf8_carry[..carry]);
            let take = chunk.len().min(4);
            combined[carry..carry + take].copy_from_slice(&chunk[..take]);
            self.utf8_carry_len = 0;

            match std::str::from_utf8(&combined[..carry + take]) {
                Ok(text) => {
                    self.push_str(text);
                    chunk = &chunk[take..];
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&combined[..valid])
                            .expect("valid_up_to guarantees valid UTF-8");
                        self.push_str(text);
                        if self.truncated_by_bytes {
                            return;
                        }
                    }
                    if let Some(invalid_len) = error.error_len() {
                        self.push_char('\u{FFFD}');
                        if self.truncated_by_bytes {
                            return;
                        }
                        let consumed = valid + invalid_len;
                        if consumed <= carry {
                            let rest_in_carry = carry - consumed;
                            self.utf8_carry[..rest_in_carry]
                                .copy_from_slice(&combined[consumed..carry]);
                            self.utf8_carry_len = rest_in_carry;
                        } else {
                            chunk = &chunk[consumed - carry..];
                        }
                    } else {
                        let rem = (carry + take) - valid;
                        self.utf8_carry[..rem].copy_from_slice(&combined[valid..carry + take]);
                        self.utf8_carry_len = rem;
                        chunk = &chunk[take..];
                    }
                }
            }
        }

        // Fast path: once the window is full (or byte-capped), we only need to
        // count newlines without UTF-8 decoding or buffering line content.
        if self.lines.len() >= self.limit && !self.truncated_by_bytes {
            self.count_remaining_bytes(chunk);
            self.check_stop_after_chunk();
            return;
        }

        let mut rest = chunk;
        while !rest.is_empty() {
            if self.truncated_by_bytes {
                return;
            }
            if self.lines.len() >= self.limit {
                self.count_remaining_bytes(rest);
                self.check_stop_after_chunk();
                return;
            }
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    self.push_str(text);
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&rest[..valid])
                            .expect("valid_up_to guarantees valid UTF-8");
                        self.push_str(text);
                    }
                    if let Some(invalid_len) = error.error_len() {
                        self.push_char('\u{FFFD}');
                        rest = &rest[valid + invalid_len..];
                    } else {
                        let rem = &rest[valid..];
                        self.utf8_carry[..rem.len()].copy_from_slice(rem);
                        self.utf8_carry_len = rem.len();
                        break;
                    }
                }
            }
        }

        self.check_stop_after_chunk();
    }

    fn check_stop_after_chunk(&mut self) {
        if self.truncated_by_bytes {
            return;
        }
        if self.lines.len() >= self.limit
            && self.saw_more_after_window
            && self.bytes_scanned >= self.total_count_scan_limit
        {
            self.total_exact = false;
            return;
        }
        if self.lines.len() < self.limit && self.bytes_scanned >= self.max_scan_bytes {
            self.scan_limit_exceeded = true;
        }
    }

    /// Counts lines in remaining bytes after the window is already full.
    fn count_remaining_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.saw_more_after_window = true;
            if byte == b'\n' {
                self.total_lines += 1;
                self.line_has_content = false;
                self.pending_cr = false;
            } else {
                self.line_has_content = true;
            }
        }
    }

    fn push_str(&mut self, text: &str) {
        // When skipping lines before `offset`, count `\n` quickly without
        // touching `line_buf`.
        if !self.wants_next_line() && self.total_lines + 1 < self.offset {
            let bytes = text.as_bytes();
            let mut pos = 0;
            while pos < bytes.len() && self.total_lines + 1 < self.offset {
                if let Some(nl) = bytes[pos..].iter().position(|&b| b == b'\n') {
                    self.total_lines += 1;
                    self.line_has_content = false;
                    self.pending_cr = false;
                    pos += nl + 1;
                } else {
                    if pos < bytes.len() {
                        self.line_has_content = true;
                    }
                    return;
                }
            }
            if pos >= bytes.len() {
                return;
            }
            for ch in text[pos..].chars() {
                self.push_char(ch);
                if self.truncated_by_bytes {
                    return;
                }
            }
            return;
        }

        for ch in text.chars() {
            self.push_char(ch);
            if self.truncated_by_bytes {
                return;
            }
        }
    }

    fn push_char(&mut self, ch: char) {
        if self.lines.len() >= self.limit {
            self.saw_more_after_window = true;
        }
        if ch == '\n' {
            // A `\r` immediately before `\n` is CRLF line ending, not content.
            self.pending_cr = false;
            self.flush_line();
            return;
        }
        if self.pending_cr {
            self.emit_line_char('\r');
            self.pending_cr = false;
        }
        if ch == '\r' {
            self.pending_cr = true;
            self.line_has_content = true;
            return;
        }
        self.line_has_content = true;
        self.emit_line_char(ch);
    }

    fn emit_line_char(&mut self, ch: char) {
        if !self.wants_next_line() {
            return;
        }
        if self.line_chars < self.max_line_chars {
            self.line_buf.push(if ch == '\0' { '\u{FFFD}' } else { ch });
        }
        self.line_chars = self.line_chars.saturating_add(1);
    }

    fn flush_line(&mut self) {
        let wanted = self.wants_next_line();
        self.total_lines += 1;
        let line_number = self.total_lines;
        let overflowed = self.line_chars > self.max_line_chars;
        let mut text = std::mem::take(&mut self.line_buf);
        self.line_chars = 0;
        self.line_has_content = false;
        self.pending_cr = false;

        if !wanted {
            return;
        }
        if overflowed {
            self.any_line_truncated = true;
            text.push_str(&format!(
                "... (line truncated to {} chars)",
                self.max_line_chars
            ));
        }
        let formatted_len = decimal_digits(line_number)
            + 2 // ": "
            + text.len()
            + usize::from(!self.lines.is_empty()); // "\n"
        if self.output_bytes + formatted_len > self.max_output_bytes {
            self.truncated_by_bytes = true;
            if self.lines.is_empty() {
                let prefix_len = decimal_digits(line_number) + 2;
                let budget = self.max_output_bytes.saturating_sub(prefix_len);
                let mut cut = text.len().min(budget);
                while cut > 0 && !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                self.any_line_truncated = true;
                self.output_bytes += prefix_len + text.len();
                self.lines.push((line_number, text));
            }
            return;
        }
        self.output_bytes += formatted_len;
        self.lines.push((line_number, text));
    }

    /// Finalizes the stream and formats the line-numbered output and footer.
    ///
    /// # Errors
    ///
    /// Returns an error if the requested `offset` is past the end of the file
    /// (except `offset == 1` on an empty file) or if the file exceeded the hard
    /// scan cap before reaching `offset`.
    pub fn finish(mut self, shown: &str) -> Result<ToolOutput, String> {
        let mut scan_stopped_mid_line = false;
        if self.scan_limit_exceeded && !self.truncated_by_bytes {
            if self.lines.is_empty()
                && (self.total_lines + 1 < self.offset || !self.line_has_content)
            {
                return Err(format!(
                    "file exceeds the {}-byte scan limit before reaching offset {}: {shown}",
                    self.max_scan_bytes, self.offset
                ));
            }
            if self.lines.is_empty() && self.line_has_content {
                // Single giant line exceeded the scan cap before its first
                // newline: surface the bounded prefix and never claim EOF.
                self.pending_cr = false;
                self.flush_line();
                scan_stopped_mid_line = true;
            }
            // When complete lines were already collected, drop any torn
            // partial trailing line instead of flushing it.
        } else {
            // Flush any trailing incomplete UTF-8 bytes as U+FFFD if we did not stop early.
            if !self.should_stop() && self.utf8_carry_len > 0 {
                self.utf8_carry_len = 0;
                self.push_char('\u{FFFD}');
            }
            // Flush an unterminated final line (a trailing lone `\r` at EOF is
            // stripped consistently with CRLF lines).
            if !self.truncated_by_bytes && self.line_has_content {
                self.pending_cr = false;
                self.flush_line();
            }
        }
        if !self.truncated_by_bytes
            && !self.scan_limit_exceeded
            && self.offset > self.total_lines
            && !(self.total_lines == 0 && self.offset == 1)
        {
            return Err(format!(
                "offset {} is out of range for \"{shown}\" ({} lines)",
                self.offset, self.total_lines
            ));
        }

        let end_line = self
            .lines
            .last()
            .map_or_else(|| self.offset.saturating_sub(1), |(num, _)| *num);
        let footer = if self.truncated_by_bytes {
            format!(
                "(Output capped. Showing lines {}-{end_line}. Use offset={} to continue.)",
                self.offset,
                end_line + 1
            )
        } else if self.scan_limit_exceeded {
            if scan_stopped_mid_line {
                format!(
                    "(Scan limit of {} bytes reached. Showing truncated line {}.)",
                    self.max_scan_bytes, end_line
                )
            } else {
                format!(
                    "(Scan limit of {} bytes reached. Showing lines {}-{end_line}. Use offset={} to continue.)",
                    self.max_scan_bytes,
                    self.offset,
                    end_line + 1
                )
            }
        } else if !self.total_exact {
            format!(
                "(Showing lines {}-{end_line} of {}+. Use offset={} to continue.)",
                self.offset,
                self.total_lines,
                end_line + 1
            )
        } else if end_line < self.total_lines {
            format!(
                "(Showing lines {}-{end_line} of {}. Use offset={} to continue.)",
                self.offset,
                self.total_lines,
                end_line + 1
            )
        } else {
            format!("(End of file - total {} lines)", self.total_lines)
        };

        let text = if self.lines.is_empty() {
            footer
        } else {
            let mut body = String::with_capacity(self.output_bytes + footer.len() + 2);
            for (index, (number, line)) in self.lines.iter().enumerate() {
                if index > 0 {
                    body.push('\n');
                }
                body.push_str(&number.to_string());
                body.push_str(": ");
                body.push_str(line);
            }
            body.push_str("\n\n");
            body.push_str(&footer);
            body
        };

        Ok(ToolOutput {
            text,
            truncated: self.truncated_by_bytes
                || self.any_line_truncated
                || self.scan_limit_exceeded,
            omitted_bytes: 0,
            shell: None,
        })
    }
}

fn decimal_digits(mut n: u64) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

/// The outcome of applying one exact literal edit to a UTF-8 text file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditResult {
    /// The complete updated file text.
    pub updated: String,
    /// How many occurrences of `old_string` were replaced.
    pub replacements: usize,
}

impl TextEditResult {
    /// Concise tool confirmation without echoing file contents.
    #[must_use]
    pub fn confirmation(&self, shown: &str) -> String {
        if self.replacements == 1 {
            format!("Updated {shown}")
        } else {
            format!(
                "Updated {shown} (replaced {} occurrences)",
                self.replacements
            )
        }
    }
}

fn apply_literal_replacement(
    content: &str,
    shown: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<Option<TextEditResult>, String> {
    let count = content.match_indices(old_string).count();
    if count == 0 {
        return Ok(None);
    }
    if !replace_all && count > 1 {
        return Err(format!(
            "old_string matched {count} times in {shown}; include more surrounding context to make it unique or set replace_all: true"
        ));
    }
    let replacements = if replace_all { count } else { 1 };
    let old_total = old_string.len().saturating_mul(replacements);
    let new_total = new_string.len().saturating_mul(replacements);
    let final_len = content
        .len()
        .saturating_sub(old_total)
        .saturating_add(new_total);
    if final_len > MAX_READ_BYTES {
        return Err(format!(
            "the edited file exceeds the {MAX_READ_BYTES}-byte limit: {shown}"
        ));
    }
    let updated = if replace_all {
        content.replace(old_string, new_string)
    } else {
        content.replacen(old_string, new_string, 1)
    };
    Ok(Some(TextEditResult {
        updated,
        replacements,
    }))
}

fn is_pure_crlf(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut has_crlf = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            if index > 0 && bytes[index - 1] == b'\r' {
                has_crlf = true;
            } else {
                return false;
            }
        }
    }
    has_crlf
}

/// Applies an exact literal replacement to UTF-8 file bytes.
///
/// When an exact match finds zero occurrences in a CRLF file and `old_string`
/// uses LF (`\n`), retries with LF normalized to CRLF for both `old_string`
/// and `new_string` so multi-line edits following `read_file` preserve CRLF
/// line endings seamlessly. Likewise, a direct match in a pure CRLF file
/// normalizes raw LF in `new_string` to CRLF so single-line-to-multiline edits
/// never mix line endings.
///
/// # Errors
///
/// Rejects empty `old_string`, identical `old_string` and `new_string`,
/// binary or non-UTF-8 files, missing matches, ambiguous multiple matches when
/// `replace_all` is `false`, or an edited file that exceeds [`MAX_READ_BYTES`].
pub fn apply_text_edit(
    bytes: &[u8],
    shown: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<TextEditResult, String> {
    if old_string.is_empty() {
        return Err("old_string must not be empty".to_owned());
    }
    if old_string == new_string {
        return Err("old_string and new_string must differ".to_owned());
    }
    if picture_format(bytes).is_some() || looks_binary(bytes) || bytes.contains(&0) {
        return Err(format!("cannot edit {shown}: binary file"));
    }
    let content = std::str::from_utf8(bytes)
        .map_err(|_| format!("cannot edit {shown}: file is not valid UTF-8"))?;

    let effective_new: std::borrow::Cow<'_, str> =
        if is_pure_crlf(content) && new_string.contains('\n') && !new_string.contains("\r\n") {
            std::borrow::Cow::Owned(new_string.replace('\n', "\r\n"))
        } else {
            std::borrow::Cow::Borrowed(new_string)
        };
    if content.contains(old_string) {
        if old_string == effective_new.as_ref() {
            return Err("old_string and new_string must differ".to_owned());
        }
        if let Some(result) = apply_literal_replacement(
            content,
            shown,
            old_string,
            effective_new.as_ref(),
            replace_all,
        )? {
            return Ok(result);
        }
    }

    if content.contains("\r\n") && old_string.contains('\n') && !old_string.contains("\r\n") {
        let crlf_old = old_string.replace('\n', "\r\n");
        let crlf_new = new_string.replace("\r\n", "\n").replace('\n', "\r\n");
        if crlf_old == crlf_new {
            return Err("old_string and new_string must differ".to_owned());
        }
        if let Some(result) =
            apply_literal_replacement(content, shown, &crlf_old, &crlf_new, replace_all)?
        {
            return Ok(result);
        }
    }

    Err(format!("old_string not found in {shown}"))
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_READ_LIMIT, MAX_READ_LINE_CHARS, MAX_READ_OUTPUT_BYTES, TextReadWindow,
        apply_text_edit,
    };

    fn render_chunks(
        chunks: &[&[u8]],
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> Result<String, String> {
        let mut window = TextReadWindow::new(offset, limit);
        for chunk in chunks {
            if window.should_stop() {
                break;
            }
            window.push_bytes(chunk);
        }
        window.finish("file.txt").map(|out| out.text)
    }

    #[test]
    fn empty_file_and_out_of_range_offsets() {
        assert_eq!(
            render_chunks(&[b""], None, None).unwrap(),
            "(End of file - total 0 lines)"
        );
        let err = render_chunks(&[b""], Some(2), None).unwrap_err();
        assert!(err.contains("offset 2 is out of range"), "{err}");
        assert!(err.contains("0 lines"), "{err}");

        let err = render_chunks(&[b"one\ntwo\n"], Some(3), None).unwrap_err();
        assert!(err.contains("offset 3 is out of range"), "{err}");
        assert!(err.contains("2 lines"), "{err}");
    }

    #[test]
    fn line_numbers_crlf_and_pagination() {
        let text = b"alpha\r\nbeta\r\ngamma\r\ndelta\r\n";
        assert_eq!(
            render_chunks(&[text], None, None).unwrap(),
            "1: alpha\n2: beta\n3: gamma\n4: delta\n\n(End of file - total 4 lines)"
        );
        assert_eq!(
            render_chunks(&[text], Some(2), Some(2)).unwrap(),
            "2: beta\n3: gamma\n\n(Showing lines 2-3 of 4. Use offset=4 to continue.)"
        );
        assert_eq!(
            render_chunks(&[text], Some(4), Some(10)).unwrap(),
            "4: delta\n\n(End of file - total 4 lines)"
        );
    }

    #[test]
    fn multibyte_utf8_and_crlf_split_across_chunk_boundaries() {
        // "你好\r\n世界" split at every byte boundary.
        let raw = "你好\r\n世界".as_bytes();
        let chunks: Vec<&[u8]> = raw.chunks(1).collect();
        assert_eq!(
            render_chunks(&chunks, None, None).unwrap(),
            "1: 你好\n2: 世界\n\n(End of file - total 2 lines)"
        );

        // Regression test for chunk sizes > 4 where completing a carried UTF-8
        // character leaves another incomplete UTF-8 prefix at combined[..carry+4].
        let mut multi = String::new();
        for i in 1..=25 {
            multi.push_str(&format!("你好世界第{i}行\n"));
        }
        let expected = render_chunks(&[multi.as_bytes()], None, None).unwrap();
        for size in [2, 4, 5, 7, 11, 13, 64 * 1024 + 1] {
            let sliced: Vec<&[u8]> = multi.as_bytes().chunks(size).collect();
            assert_eq!(
                render_chunks(&sliced, None, None).unwrap(),
                expected,
                "lossless UTF-8 decoding for chunk size {size}"
            );
        }
    }

    #[test]
    fn scan_limit_mid_window_and_giant_single_line_never_report_eof() {
        // 1) Mid-window scan limit: drops torn partial line and reports scan cap.
        let mut mid = TextReadWindow::with_caps(1, 10, 2000, 32 * 1024, 1024, 20);
        mid.push_bytes(b"first\nsecond\ntorn_partial_line");
        assert!(mid.should_stop());
        let out = mid.finish("stream.log").unwrap();
        assert!(out.truncated);
        assert!(
            !out.text.contains("torn_partial"),
            "torn partial line must not be flushed: {}",
            out.text
        );
        assert!(
            !out.text.contains("End of file"),
            "scan-limited output must never claim EOF: {}",
            out.text
        );
        assert_eq!(
            out.text,
            "1: first\n2: second\n\n(Scan limit of 20 bytes reached. Showing lines 1-2. Use offset=3 to continue.)"
        );

        // 2) Single giant line exceeding scan limit before any newline.
        let mut giant = TextReadWindow::with_caps(1, 10, 10, 32 * 1024, 1024, 25);
        giant.push_bytes(b"abcdefghijklmnopqrstuvwxyz0123456789");
        assert!(giant.should_stop());
        let out = giant.finish("giant.log").unwrap();
        assert!(out.truncated);
        assert!(
            !out.text.contains("End of file"),
            "giant scan-limited line must never claim EOF: {}",
            out.text
        );
        assert_eq!(
            out.text,
            "1: abcdefghij... (line truncated to 10 chars)\n\n(Scan limit of 25 bytes reached. Showing truncated line 1.)"
        );

        // 3) Scan limit hit before reaching requested offset returns an error.
        let mut before_offset = TextReadWindow::with_caps(5, 10, 2000, 32 * 1024, 1024, 12);
        before_offset.push_bytes(b"one\ntwo\n");
        assert!(!before_offset.should_stop());
        before_offset.push_bytes(b"three\n");
        assert!(before_offset.should_stop());
        let err = before_offset.finish("deep.log").unwrap_err();
        assert!(err.contains("scan limit before reaching offset 5"), "{err}");
    }

    #[test]
    fn per_line_char_cap_and_giant_newline_free_line() {
        let exact = "x".repeat(MAX_READ_LINE_CHARS);
        let exact_with_crlf = format!("{exact}\r\n");
        let out = render_chunks(&[exact_with_crlf.as_bytes()], None, None).unwrap();
        assert!(!out.contains("truncated"), "exact 2000-char line fits");
        assert!(out.starts_with(&format!("1: {exact}\n\n")));

        let over = format!("{}Z\nsecond", "a".repeat(MAX_READ_LINE_CHARS));
        let mut window = TextReadWindow::new(None, None);
        window.push_bytes(over.as_bytes());
        let rendered = window.finish("long.txt").unwrap();
        assert!(rendered.truncated);
        assert!(
            rendered
                .text
                .starts_with(&format!("1: {}... (line truncated to 2000 chars)\n2: second\n\n(End of file - total 2 lines)", "a".repeat(MAX_READ_LINE_CHARS))),
            "{}",
            rendered.text
        );
    }

    #[test]
    fn byte_cap_stops_streaming_and_reports_continuation() {
        let mut window =
            TextReadWindow::with_caps(1, DEFAULT_READ_LIMIT as usize, 2000, 30, 1024, 4096);
        // Each formatted line "1: 0123456789" is 13 bytes; 2 lines = 27 bytes; 3rd exceeds 30.
        window.push_bytes(b"0123456789\n0123456789\n0123456789\n0123456789\n");
        assert!(window.should_stop());
        let out = window.finish("big.txt").unwrap();
        assert!(out.truncated);
        assert_eq!(
            out.text,
            "1: 0123456789\n2: 0123456789\n\n(Output capped. Showing lines 1-2. Use offset=3 to continue.)"
        );
    }

    #[test]
    fn late_nul_is_sanitized_in_text_stream() {
        let out = render_chunks(&[b"hello\0world\n"], None, None).unwrap();
        assert_eq!(
            out,
            "1: hello\u{FFFD}world\n\n(End of file - total 1 lines)"
        );
        assert!(!out.contains('\0'));
    }

    #[test]
    fn default_byte_cap_fits_multiple_max_width_utf8_lines() {
        const { assert!(MAX_READ_OUTPUT_BYTES >= MAX_READ_LINE_CHARS * 4) };
    }

    #[test]
    fn apply_text_edit_handles_unique_replace_all_delete_and_errors() {
        let src = b"alpha = 1\nbeta = 2\nalpha = 1\n";

        // Ambiguous without replace_all.
        let err = apply_text_edit(src, "cfg.toml", "alpha = 1", "alpha = 9", false).unwrap_err();
        assert!(err.contains("matched 2 times"), "{err}");
        assert!(err.contains("replace_all"), "{err}");

        // Unique match with more context.
        let unique = apply_text_edit(
            src,
            "cfg.toml",
            "beta = 2\nalpha = 1",
            "beta = 2\nalpha = 9",
            false,
        )
        .unwrap();
        assert_eq!(unique.replacements, 1);
        assert_eq!(unique.updated, "alpha = 1\nbeta = 2\nalpha = 9\n");
        assert_eq!(unique.confirmation("cfg.toml"), "Updated cfg.toml");

        // replace_all replaces every occurrence.
        let all = apply_text_edit(src, "cfg.toml", "alpha = 1", "alpha = 9", true).unwrap();
        assert_eq!(all.replacements, 2);
        assert_eq!(all.updated, "alpha = 9\nbeta = 2\nalpha = 9\n");
        assert_eq!(
            all.confirmation("cfg.toml"),
            "Updated cfg.toml (replaced 2 occurrences)"
        );

        // Empty new_string deletes the match.
        let deleted = apply_text_edit(src, "cfg.toml", "beta = 2\n", "", false).unwrap();
        assert_eq!(deleted.updated, "alpha = 1\nalpha = 1\n");

        // Not found, empty old_string, identical strings, binary, invalid UTF-8.
        assert!(
            apply_text_edit(src, "cfg.toml", "missing", "x", false)
                .unwrap_err()
                .contains("not found")
        );
        assert!(apply_text_edit(src, "cfg.toml", "", "x", false).is_err());
        assert!(apply_text_edit(src, "cfg.toml", "a", "a", false).is_err());
        assert!(
            apply_text_edit(b"\x89PNG\r\n\x1a\nrest", "img.png", "rest", "x", false)
                .unwrap_err()
                .contains("binary")
        );
        assert!(
            apply_text_edit(&[0xff, 0xfe, b'a'], "bad.txt", "a", "b", false)
                .unwrap_err()
                .contains("not valid UTF-8")
        );
    }

    #[test]
    fn apply_text_edit_rejects_massive_replace_all_expansion_before_allocating() {
        // 1 MiB of "a" replaced by 64 KiB each would allocate 64 GiB if not
        // checked before calling `str::replace`.
        let src = vec![b'a'; 1024 * 1024];
        let huge_replacement = "b".repeat(64 * 1024);
        let err = apply_text_edit(&src, "expand.txt", "a", &huge_replacement, true).unwrap_err();
        assert!(err.contains("exceeds the"), "{err}");
    }

    #[test]
    fn apply_text_edit_preserves_crlf_when_given_lf_multiline_strings() {
        let src = b"line1\r\nline2\r\nline3\r\n";
        let edited = apply_text_edit(
            src,
            "win.txt",
            "line1\nline2",
            "line1\nupdated2\nextra",
            false,
        )
        .unwrap();
        assert_eq!(edited.replacements, 1);
        assert_eq!(edited.updated, "line1\r\nupdated2\r\nextra\r\nline3\r\n");

        // Ambiguous CRLF fallback still reports the multi-match error.
        let dup = b"a\r\nb\r\na\r\nb\r\n";
        let err = apply_text_edit(dup, "win.txt", "a\nb", "x\ny", false).unwrap_err();
        assert!(err.contains("matched 2 times"), "{err}");

        // CRLF retry rejects a CRLF no-op where LF old_string normalizes to
        // the same bytes as CRLF new_string.
        let noop_retry =
            apply_text_edit(src, "win.txt", "line1\nline2", "line1\r\nline2", false).unwrap_err();
        assert!(noop_retry.contains("must differ"), "{noop_retry}");

        // Direct single-line match in a pure CRLF file normalizes raw LF
        // insertions to CRLF so the file never mixes line endings.
        let inserted = apply_text_edit(src, "win.txt", "line2", "line2a\nline2b", false).unwrap();
        assert_eq!(inserted.updated, "line1\r\nline2a\r\nline2b\r\nline3\r\n");

        // Direct match in a pure CRLF file also rejects a normalized no-op.
        let noop_direct =
            apply_text_edit(src, "win.txt", "line1\r\nline2", "line1\nline2", false).unwrap_err();
        assert!(noop_direct.contains("must differ"), "{noop_direct}");
    }

    #[test]
    fn scan_limit_at_exact_newline_and_oversized_first_line_never_invert_ranges() {
        // Scan limit hit right on `\n` before collecting line `offset` returns
        // a scan-limit error instead of `Showing lines 3-2`.
        let mut exact_nl = TextReadWindow::with_caps(3, 10, 2000, 32 * 1024, 1024, 8);
        exact_nl.push_bytes(b"one\ntwo\n");
        assert!(exact_nl.should_stop());
        let err = exact_nl.finish("exact.log").unwrap_err();
        assert!(err.contains("scan limit before reaching offset 3"), "{err}");

        // First line at `offset` exceeding `max_output_bytes` emits a
        // UTF-8-safe byte-capped prefix rather than `Showing lines 2-1`.
        let mut oversized = TextReadWindow::with_caps(2, 10, 2000, 10, 1024, 4096);
        oversized.push_bytes("first\n你好世界abc\nthird\n".as_bytes());
        assert!(oversized.should_stop());
        let out = oversized.finish("wide.txt").unwrap();
        assert!(out.truncated);
        assert_eq!(
            out.text,
            "2: 你好\n\n(Output capped. Showing lines 2-2. Use offset=3 to continue.)"
        );
    }
}
