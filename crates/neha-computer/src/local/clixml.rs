//! Streaming decoder for PowerShell CLIXML stderr output.
//!
//! When PowerShell (`pwsh.exe` or Windows PowerShell 5.1) runs with
//! `-EncodedCommand` and its stderr is piped, PowerShell serializes error,
//! warning, verbose, debug, information, and progress records onto stderr as
//! CLIXML (`#< CLIXML\r\n<Objs ...>...</Objs>`), and PowerShell 7 may embed
//! ANSI escape sequences (`_x001B_[...m`) inside error records (especially for
//! parse errors that fail before `$PSStyle.OutputRendering = 'PlainText'`
//! executes).
//!
//! [`ClixmlDecoder`] runs inline on Windows stderr streams for both `shell`
//! actions and `process_start` sessions:
//! - Plain stderr that carries no CLIXML passes through untouched with zero
//!   line buffering delay.
//! - CLIXML `<Objs ...>...</Objs>` blocks are decoded into readable plain text
//!   with XML entities, `_xHHHH_` escapes (including UTF-16 surrogate pairs),
//!   and ANSI escape sequences resolved/stripped.
//! - Ephemeral `<Obj S="progress" ...>` records (such as module initialization
//!   progress) are suppressed so successful commands do not emit XML noise.
//! - Incomplete or oversized blocks fall back to emitting their raw bytes so
//!   no diagnostics are silently lost.

const CLIXML_HEADER: &[u8] = b"#< CLIXML";
const OBJS_OPEN: &[u8] = b"<Objs";
const OBJS_CLOSE: &[u8] = b"</Objs>";
const MAX_CLIXML_BLOCK_BYTES: usize = 256 * 1024;

/// Streaming decoder that turns PowerShell CLIXML stderr blocks into plain text.
pub(crate) struct ClixmlDecoder {
    state: State,
}

enum State {
    /// Normal pass-through; holds at most a short trailing prefix of `#< CLIXML`.
    Plain { pending: Vec<u8> },
    /// Saw `#< CLIXML`; waiting for the newline and `<Objs` tag that confirms a
    /// real CLIXML block. Keeps the exact raw bytes in case plain text follows.
    AfterHeader { raw: Vec<u8> },
    /// Inside `<Objs ...>...</Objs>`; `raw` holds everything since the marker
    /// (for fallback) and `objs_start` is the byte offset of `<Objs` inside `raw`.
    InBlock { raw: Vec<u8>, objs_start: usize },
    /// Immediately after `</Objs>`; PowerShell emits subsequent `<Objs ...>`
    /// blocks without repeating `#< CLIXML`. Holds optional separator bytes
    /// and a short prefix of `<Objs` or `#< CLIXML`.
    AfterBlock { raw: Vec<u8> },
}

impl Default for ClixmlDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ClixmlDecoder {
    /// Creates a new decoder starting in pass-through mode.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            state: State::Plain {
                pending: Vec::new(),
            },
        }
    }

    /// Feeds one chunk of stderr bytes and appends decoded output to `out`.
    pub(crate) fn push(&mut self, mut input: &[u8], out: &mut Vec<u8>) {
        while !input.is_empty() {
            match &mut self.state {
                State::Plain { pending } => {
                    if pending.is_empty() {
                        if let Some(hash) = input.iter().position(|&b| b == b'#') {
                            out.extend_from_slice(&input[..hash]);
                            input = &input[hash..];
                            let take = input.len().min(CLIXML_HEADER.len());
                            if CLIXML_HEADER.starts_with(&input[..take]) {
                                if take == CLIXML_HEADER.len() {
                                    self.state = State::AfterHeader {
                                        raw: CLIXML_HEADER.to_vec(),
                                    };
                                } else {
                                    pending.extend_from_slice(&input[..take]);
                                }
                                input = &input[take..];
                            } else {
                                out.push(b'#');
                                input = &input[1..];
                            }
                        } else {
                            out.extend_from_slice(input);
                            break;
                        }
                    } else {
                        let needed = CLIXML_HEADER.len() - pending.len();
                        let take = input.len().min(needed);
                        pending.extend_from_slice(&input[..take]);
                        input = &input[take..];
                        if CLIXML_HEADER.starts_with(pending) {
                            if pending.len() == CLIXML_HEADER.len() {
                                let raw = std::mem::take(pending);
                                self.state = State::AfterHeader { raw };
                            }
                        } else {
                            // Emit the mismatching prefix and re-scan any tail
                            // starting at the next `#` inside the buffered bytes.
                            let mismatch = std::mem::take(pending);
                            self.emit_plain_with_rescan(&mismatch, out);
                        }
                    }
                }
                State::AfterHeader { raw } => {
                    // Consume one byte at a time until we see `<Objs` + delim or a mismatch.
                    // The header + newline + `<Objs ` is at most ~20 bytes.
                    raw.push(input[0]);
                    input = &input[1..];
                    match classify_after_header(raw) {
                        HeaderMatch::NeedMore => {}
                        HeaderMatch::ObjsStart(objs_start) => {
                            let raw = std::mem::take(raw);
                            self.state = State::InBlock { raw, objs_start };
                        }
                        HeaderMatch::NotClixml => {
                            let mismatch = std::mem::take(raw);
                            self.state = State::Plain {
                                pending: Vec::new(),
                            };
                            self.emit_plain_with_rescan(&mismatch, out);
                        }
                    }
                }
                State::InBlock { raw, objs_start } => {
                    let prev_len = raw.len();
                    let objs_start_val = *objs_start;
                    let remaining_budget = MAX_CLIXML_BLOCK_BYTES.saturating_sub(prev_len);
                    let take = input.len().min(remaining_budget);
                    raw.extend_from_slice(&input[..take]);

                    let search_from = prev_len
                        .saturating_sub(OBJS_CLOSE.len() - 1)
                        .max(objs_start_val);
                    if let Some(rel) = find_subslice(&raw[search_from..], OBJS_CLOSE) {
                        let close_end = search_from + rel + OBJS_CLOSE.len();
                        // `OBJS_CLOSE` was absent from `raw[objs_start_val..prev_len]`, so
                        // `close_end` always lands inside the newly appended slice.
                        let consumed = close_end - prev_len;
                        input = &input[consumed..];
                        let xml = String::from_utf8_lossy(&raw[objs_start_val..close_end]);
                        if let Some(decoded) = decode_objs_block(&xml) {
                            out.extend_from_slice(decoded.as_bytes());
                        } else {
                            out.extend_from_slice(&raw[..close_end]);
                        }
                        self.state = State::AfterBlock { raw: Vec::new() };
                    } else {
                        input = &input[take..];
                        if raw.len() >= MAX_CLIXML_BLOCK_BYTES {
                            let overflow = std::mem::take(raw);
                            self.state = State::Plain {
                                pending: Vec::new(),
                            };
                            out.extend_from_slice(&overflow);
                        }
                    }
                }
                State::AfterBlock { raw } => {
                    raw.push(input[0]);
                    input = &input[1..];
                    match classify_after_block(raw) {
                        AfterBlockMatch::NeedMore => {}
                        AfterBlockMatch::HeaderComplete => {
                            raw.clear();
                            self.state = State::AfterHeader {
                                raw: CLIXML_HEADER.to_vec(),
                            };
                        }
                        AfterBlockMatch::ObjsStart(objs_start) => {
                            let raw = std::mem::take(raw);
                            self.state = State::InBlock { raw, objs_start };
                        }
                        AfterBlockMatch::Plain => {
                            let mismatch = std::mem::take(raw);
                            self.state = State::Plain {
                                pending: Vec::new(),
                            };
                            // Drop the single line break that terminated the
                            // preceding `</Objs>` line so native stderr does not
                            // inherit a spurious blank line.
                            let trimmed = strip_one_line_ending(&mismatch);
                            self.emit_plain_with_rescan(trimmed, out);
                        }
                    }
                }
            }
        }
    }

    /// Flushes any buffered bytes when stderr reaches EOF.
    pub(crate) fn finish(mut self, out: &mut Vec<u8>) {
        match &mut self.state {
            State::Plain { pending } => out.extend_from_slice(pending),
            State::AfterHeader { raw } | State::InBlock { raw, .. } => {
                out.extend_from_slice(raw);
            }
            State::AfterBlock { raw } => {
                // Drop pure whitespace separators trailing a decoded block.
                if !raw.iter().all(|b| matches!(b, b'\r' | b'\n')) {
                    out.extend_from_slice(strip_one_line_ending(raw));
                }
            }
        }
    }

    /// Emits a mismatched buffer in `Plain` state while still noticing a later
    /// `#< CLIXML` inside that same buffer.
    fn emit_plain_with_rescan(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        // Always advance at least one byte to prevent infinite recursion on
        // the leading `#` that triggered the failed match.
        out.push(bytes[0]);
        if bytes.len() > 1 {
            self.push(&bytes[1..], out);
        }
    }
}

/// Decodes a complete stderr buffer in one call.
#[cfg(test)]
pub(crate) fn decode_clixml(input: &str) -> String {
    let mut decoder = ClixmlDecoder::new();
    let mut out = Vec::with_capacity(input.len());
    decoder.push(input.as_bytes(), &mut out);
    decoder.finish(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

enum HeaderMatch {
    NeedMore,
    ObjsStart(usize),
    NotClixml,
}

fn classify_after_header(raw: &[u8]) -> HeaderMatch {
    if raw.len() > 64 {
        return HeaderMatch::NotClixml;
    }
    let mut i = CLIXML_HEADER.len();
    // PowerShell emits `\r\n` or `\n` right after `#< CLIXML`.
    let mut saw_newline = false;
    while i < raw.len() {
        match raw[i] {
            b'\r' => i += 1,
            b'\n' => {
                saw_newline = true;
                i += 1;
                break;
            }
            _ => return HeaderMatch::NotClixml,
        }
    }
    if !saw_newline {
        return HeaderMatch::NeedMore;
    }
    while i < raw.len() && matches!(raw[i], b'\r' | b'\n') {
        i += 1;
    }
    let rest = &raw[i..];
    if rest.is_empty() {
        return HeaderMatch::NeedMore;
    }
    match match_objs_open(rest) {
        ObjsOpenMatch::Match => HeaderMatch::ObjsStart(i),
        ObjsOpenMatch::NeedMore => HeaderMatch::NeedMore,
        ObjsOpenMatch::NoMatch => HeaderMatch::NotClixml,
    }
}

enum AfterBlockMatch {
    NeedMore,
    HeaderComplete,
    ObjsStart(usize),
    Plain,
}

fn classify_after_block(raw: &[u8]) -> AfterBlockMatch {
    let mut i = 0;
    while i < raw.len() && matches!(raw[i], b'\r' | b'\n') {
        i += 1;
    }
    let rest = &raw[i..];
    if rest.is_empty() {
        return if raw.len() > 64 {
            AfterBlockMatch::Plain
        } else {
            AfterBlockMatch::NeedMore
        };
    }
    if rest[0] == b'#' {
        if CLIXML_HEADER.starts_with(rest) {
            return if rest.len() == CLIXML_HEADER.len() {
                AfterBlockMatch::HeaderComplete
            } else {
                AfterBlockMatch::NeedMore
            };
        }
        return AfterBlockMatch::Plain;
    }
    match match_objs_open(rest) {
        ObjsOpenMatch::Match => AfterBlockMatch::ObjsStart(i),
        ObjsOpenMatch::NeedMore => AfterBlockMatch::NeedMore,
        ObjsOpenMatch::NoMatch => AfterBlockMatch::Plain,
    }
}

enum ObjsOpenMatch {
    Match,
    NeedMore,
    NoMatch,
}

fn match_objs_open(bytes: &[u8]) -> ObjsOpenMatch {
    if bytes.len() <= OBJS_OPEN.len() {
        if OBJS_OPEN.starts_with(bytes) {
            ObjsOpenMatch::NeedMore
        } else {
            ObjsOpenMatch::NoMatch
        }
    } else if bytes.starts_with(OBJS_OPEN)
        && matches!(bytes[OBJS_OPEN.len()], b' ' | b'\t' | b'\r' | b'\n' | b'>')
    {
        ObjsOpenMatch::Match
    } else {
        ObjsOpenMatch::NoMatch
    }
}

fn strip_one_line_ending(bytes: &[u8]) -> &[u8] {
    if let Some(rest) = bytes.strip_prefix(b"\r\n") {
        rest
    } else if let Some(rest) = bytes.strip_prefix(b"\n") {
        rest
    } else {
        bytes
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Decodes one `<Objs ...>...</Objs>` CLIXML block into readable plain text.
///
/// Returns `None` if the block does not look like a PowerShell CLIXML host
/// stream block (so the caller can emit it unchanged). Returns `Some("")` when
/// the block held only ephemeral `<Obj S="progress">` records.
fn decode_objs_block(xml: &str) -> Option<String> {
    let open_end = xml.find('>')?;
    let header = &xml[..=open_end];
    if !header.starts_with("<Objs") {
        return None;
    }
    let body = xml.get(open_end + 1..xml.len().checked_sub(OBJS_CLOSE.len())?)?;
    let mut output = String::new();
    let mut saw_stream_string = false;
    let mut saw_progress = false;
    let mut saw_unhandled_obj = false;
    let mut obj_depth: usize = 0;
    // When a top-level `<Obj S="information">` is open, capture its direct
    // `<ToString>...</ToString>` child rather than silently dropping it.
    let mut active_info_obj_stream: Option<&str> = None;
    let mut active_info_obj_had_text = false;
    let mut pos = 0;

    while let Some(rel_lt) = body[pos..].find('<') {
        let tag_start = pos + rel_lt;
        let Some(rel_gt) = body[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let tag = &body[tag_start + 1..tag_end];
        let trimmed = tag.trim();
        let self_closing = trimmed.ends_with('/');

        if is_open_tag(trimmed, "Obj") {
            if obj_depth == 0 {
                let stream = attribute_value(trimmed, "S");
                if stream.is_some_and(|value| value.eq_ignore_ascii_case("progress")) {
                    saw_progress = true;
                } else if stream.is_some_and(|value| {
                    value.eq_ignore_ascii_case("info") || value.eq_ignore_ascii_case("information")
                }) && !self_closing
                {
                    active_info_obj_stream = stream;
                    active_info_obj_had_text = false;
                } else {
                    saw_unhandled_obj = true;
                }
            }
            if !self_closing {
                obj_depth += 1;
            }
            pos = tag_end + 1;
        } else if is_close_tag(trimmed, "Obj") {
            obj_depth = obj_depth.saturating_sub(1);
            if obj_depth == 0
                && active_info_obj_stream.take().is_some()
                && !active_info_obj_had_text
            {
                saw_unhandled_obj = true;
            }
            pos = tag_end + 1;
        } else if obj_depth == 1
            && let Some(stream) = active_info_obj_stream
            && is_open_tag(trimmed, "ToString")
        {
            if self_closing {
                pos = tag_end + 1;
                continue;
            }
            let content_start = tag_end + 1;
            let Some(rel_close) = body[content_start..].find("</ToString>") else {
                break;
            };
            let content = &body[content_start..content_start + rel_close];
            let decoded = clean_clixml_text(content);
            append_stream_text(&mut output, Some(stream), &decoded);
            saw_stream_string = true;
            active_info_obj_had_text = true;
            pos = content_start + rel_close + "</ToString>".len();
        } else if obj_depth == 0 && is_open_tag(trimmed, "S") {
            saw_stream_string = true;
            let stream = attribute_value(trimmed, "S");
            if self_closing {
                pos = tag_end + 1;
                continue;
            }
            let content_start = tag_end + 1;
            let Some(rel_close) = body[content_start..].find("</S>") else {
                break;
            };
            let content = &body[content_start..content_start + rel_close];
            let decoded = clean_clixml_text(content);
            append_stream_text(&mut output, stream, &decoded);
            pos = content_start + rel_close + 4;
        } else {
            pos = tag_end + 1;
        }
    }

    if !saw_unhandled_obj && (saw_stream_string || saw_progress) {
        Some(output)
    } else {
        None
    }
}

fn is_open_tag(tag: &str, name: &str) -> bool {
    let Some(rest) = tag.strip_prefix(name) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with('/')
        || rest.starts_with(|ch: char| ch.is_ascii_whitespace())
}

fn is_close_tag(tag: &str, name: &str) -> bool {
    let Some(rest) = tag.strip_prefix('/') else {
        return false;
    };
    rest.trim() == name
}

fn attribute_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Advance to next whitespace separating attributes.
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &tag[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let value = &tag[val_start..i];
        i += 1;
        if key == name {
            return Some(value);
        }
    }
    None
}

fn append_stream_text(output: &mut String, stream: Option<&str>, text: &str) {
    let prefix = match stream.map(str::to_ascii_lowercase).as_deref() {
        Some("warning") => Some("WARNING: "),
        Some("verbose") => Some("VERBOSE: "),
        Some("debug") => Some("DEBUG: "),
        _ => None,
    };
    if let Some(prefix) = prefix {
        if !text.starts_with(prefix) {
            output.push_str(prefix);
        }
        output.push_str(text);
        if !text.ends_with('\n') {
            output.push('\n');
        }
    } else if stream
        .is_some_and(|s| s.eq_ignore_ascii_case("info") || s.eq_ignore_ascii_case("information"))
    {
        output.push_str(text);
        if !text.ends_with('\n') {
            output.push('\n');
        }
    } else {
        output.push_str(text);
    }
}

/// Decodes XML entities, PowerShell `_xHHHH_` escapes, strips ANSI escapes,
/// and normalizes CRLF to LF.
fn clean_clixml_text(raw: &str) -> String {
    let xml_unescaped = decode_xml_entities(raw);
    let ps_unescaped = decode_ps_escapes(&xml_unescaped);
    let plain = strip_ansi(&ps_unescaped);
    plain.replace("\r\n", "\n")
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..semi];
        match decode_one_entity(entity) {
            Some(ch) => {
                out.push(ch);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_one_entity(entity: &str) -> Option<char> {
    match entity {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

/// Decodes PowerShell's `_xHHHH_` escapes in a single left-to-right pass so
/// escaped literal `_x005F_x000D_` becomes `_x000D_` rather than `\r`, and
/// adjacent UTF-16 surrogate escapes (`_xD83D__xDE00_`) join into one scalar.
fn decode_ps_escapes(input: &str) -> String {
    if !input.contains("_x") {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(code) = parse_ps_escape(bytes, i) {
            i += 7;
            if (0xD800..=0xDBFF).contains(&code)
                && let Some(low) = parse_ps_escape(bytes, i)
                && (0xDC00..=0xDFFF).contains(&low)
            {
                i += 7;
                let scalar =
                    0x10000 + ((u32::from(code) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                out.push(char::from_u32(scalar).unwrap_or(char::REPLACEMENT_CHARACTER));
                continue;
            }
            out.push(char::from_u32(u32::from(code)).unwrap_or(char::REPLACEMENT_CHARACTER));
        } else {
            let ch = input[i..].chars().next().expect("non-empty slice");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn parse_ps_escape(bytes: &[u8], start: usize) -> Option<u16> {
    if start + 7 > bytes.len() {
        return None;
    }
    if bytes[start] != b'_' || bytes[start + 1] != b'x' || bytes[start + 6] != b'_' {
        return None;
    }
    let hex = std::str::from_utf8(&bytes[start + 2..start + 6]).ok()?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(hex, 16).ok()
}

/// Strips ANSI CSI, OSC, and simple 2-byte ESC control sequences.
fn strip_ansi(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 >= bytes.len() {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    // CSI: ESC [ <param 0x30..=0x3F>* <intermediate 0x20..=0x2F>* <final 0x40..=0x7E>
                    i += 2;
                    while i < bytes.len() && (0x20..=0x3F).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() && (0x40..=0x7E).contains(&bytes[i]) {
                        i += 1;
                    }
                }
                b']' => {
                    // OSC: ESC ] ... (BEL | ESC \)
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                0x40..=0x5F => {
                    i += 2;
                }
                _ => {
                    i += 1;
                }
            }
        } else {
            let ch = input[i..].chars().next().expect("non-empty slice");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_pwsh_7_clixml_error_with_ansi_escapes() {
        let clixml = "#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"Error\">_x001B_[31;1mOut-File: _x001B_[0mCould not find a part of the path 'D:\\dev\\null'._x000D__x000A_</S>\
            </Objs>";
        assert_eq!(
            decode_clixml(clixml),
            "Out-File: Could not find a part of the path 'D:\\dev\\null'.\n"
        );
    }

    #[test]
    fn decodes_windows_powershell_51_multiline_error_and_xml_entities() {
        let clixml = "#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"Error\">Out-File : Could not find a part of the path 'D:\\dev\\null'._x000D__x000A_</S>\
            <S S=\"Error\">+ echo hi 2&gt;/dev/null &amp;&amp; echo &lt;ok&gt;_x000D__x000A_</S>\
            </Objs>";
        assert_eq!(
            decode_clixml(clixml),
            "Out-File : Could not find a part of the path 'D:\\dev\\null'.\n\
             + echo hi 2>/dev/null && echo <ok>\n"
        );
    }

    #[test]
    fn suppresses_progress_only_clixml_and_nested_obj_strings() {
        let clixml = "#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN>\
            <MS><S N=\"Activity\">Preparing modules for first use.</S></MS></Obj>\
            </Objs>";
        assert_eq!(decode_clixml(clixml), "");
    }

    #[test]
    fn handles_multiple_objs_blocks_and_mixed_native_stderr() {
        let mixed = "native error line\n\
            #< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <Obj S=\"progress\" RefId=\"0\"><MS><S N=\"Activity\">Init</S></MS></Obj>\
            </Objs>\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"warning\">deprecated flag</S>\
            <S S=\"Error\">boom_x000D__x000A_</S>\
            </Objs>\r\n\
            trailing native line\n";
        assert_eq!(
            decode_clixml(mixed),
            "native error line\nWARNING: deprecated flag\nboom\ntrailing native line\n"
        );
    }

    #[test]
    fn preserves_plain_stderr_and_false_header_without_objs() {
        assert_eq!(decode_clixml("plain stderr #1\n"), "plain stderr #1\n");
        let false_header = "#< CLIXML\r\nnot xml at all\n";
        assert_eq!(decode_clixml(false_header), false_header);
    }

    #[test]
    fn decodes_escaped_underscores_surrogates_and_osc_links() {
        let clixml = "#< CLIXML\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"Error\">_x001B_]8;;https://example.com_x0007_link_x001B_]8;;_x0007_ literal _x005F_x000D_ _xD83D__xDE00__x000A_</S>\
            </Objs>";
        assert_eq!(decode_clixml(clixml), "link literal _x000D_ 😀\n");
    }

    #[test]
    fn streaming_handles_arbitrary_byte_boundaries() {
        let clixml = "before\n#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"Error\">_x001B_[31;1m失败: _x001B_[0m找不到路径_x000D__x000A_</S>\
            </Objs>\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <S S=\"Error\">second_x000D__x000A_</S>\
            </Objs>";
        for chunk_size in [1, 2, 3, 5, 7, 13] {
            let mut decoder = ClixmlDecoder::new();
            let mut out = Vec::new();
            for chunk in clixml.as_bytes().chunks(chunk_size) {
                decoder.push(chunk, &mut out);
            }
            decoder.finish(&mut out);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                "before\n失败: 找不到路径\nsecond\n",
                "failed for chunk_size={chunk_size}"
            );
        }
    }

    #[test]
    fn plain_stderr_flushes_immediately_without_waiting_for_finish() {
        let mut decoder = ClixmlDecoder::new();
        let mut out = Vec::new();
        decoder.push(b"compiling crate...\n", &mut out);
        assert_eq!(out, b"compiling crate...\n");
    }

    #[test]
    fn decodes_information_obj_and_preserves_unhandled_obj_alongside_progress() {
        let info = "#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <Obj S=\"progress\" RefId=\"0\"><MS><S N=\"Activity\">Init</S></MS></Obj>\
            <Obj S=\"information\" RefId=\"1\"><ToString>hello info</ToString></Obj>\
            </Objs>";
        assert_eq!(decode_clixml(info), "hello info\n");

        let unknown = "#< CLIXML\r\n\
            <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
            <Obj S=\"progress\" RefId=\"0\"><MS><S N=\"Activity\">Init</S></MS></Obj>\
            <Obj S=\"Error\" RefId=\"1\"><MS><S N=\"Message\">structured error</S></MS></Obj>\
            </Objs>";
        assert!(
            decode_clixml(unknown).contains("structured error"),
            "an unrecognized top-level <Obj> must not be silently dropped"
        );
    }

    #[test]
    fn bounds_after_header_newlines_and_iterates_many_blocks_in_one_chunk() {
        let many_newlines = format!("#< CLIXML{}still plain\n", "\r\n".repeat(100));
        assert_eq!(decode_clixml(&many_newlines), many_newlines);

        let mut burst = String::from("#< CLIXML\r\n");
        for _ in 0..2_000 {
            burst.push_str(
                "<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
                 <S S=\"Error\">x_x000A_</S></Objs>",
            );
        }
        assert_eq!(decode_clixml(&burst), "x\n".repeat(2_000));
    }
}
