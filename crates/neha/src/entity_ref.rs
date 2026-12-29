//! Internal entity reference links.
//!
//! An entity reference is a standard Markdown link whose target is the
//! path-rootless URI `neha:<kind>/<uuid>`. The URI has no `//`, so it is
//! physically distinct from the OS deep-link scheme `neha://`, and it names
//! only the closed set of seven entities that have a direct in-product view.

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

/// The longest entity URI accepted, including its `neha:` prefix.
pub const MAX_ENTITY_URI_LEN: usize = 64;

/// The longest display title an entity resolution may carry.
pub const MAX_ENTITY_TITLE_CHARS: usize = 120;

/// The most bare canonical UUIDv7 candidates one Message may submit for
/// auto-linking.
pub const MAX_BARE_ENTITY_REFS_PER_MESSAGE: usize = 16;

/// The closed set of internal entities an inline reference may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum EntityRefKind {
    /// A Group or Board Thread.
    Thread,
    /// A Board Task.
    Task,
    /// A Group or standalone Board.
    Group,
    /// A standalone Board.
    Board,
    /// A Page.
    Page,
    /// A File.
    File,
    /// A Bot.
    Bot,
}

impl EntityRefKind {
    /// Every supported kind, in the public contract's order.
    pub const ALL: [Self; 7] = [
        Self::Thread,
        Self::Task,
        Self::Group,
        Self::Board,
        Self::Page,
        Self::File,
        Self::Bot,
    ];

    /// The wire spelling of this kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Task => "task",
            Self::Group => "group",
            Self::Board => "board",
            Self::Page => "page",
            Self::File => "file",
            Self::Bot => "bot",
        }
    }

    /// Parses the exact lowercase wire spelling.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "thread" => Some(Self::Thread),
            "task" => Some(Self::Task),
            "group" => Some(Self::Group),
            "board" => Some(Self::Board),
            "page" => Some(Self::Page),
            "file" => Some(Self::File),
            "bot" => Some(Self::Bot),
            _ => None,
        }
    }

    /// The plain-text fallback label used when no title is available.
    #[must_use]
    pub const fn default_label(self) -> &'static str {
        match self {
            Self::Thread => "话题",
            Self::Task => "任务",
            Self::Group => "群组",
            Self::Board => "看板",
            Self::Page => "页面",
            Self::File => "文件",
            Self::Bot => "Bot",
        }
    }

    /// The English plain-text fallback label used when no title is available.
    #[must_use]
    pub const fn english_label(self) -> &'static str {
        match self {
            Self::Thread => "Thread",
            Self::Task => "Task",
            Self::Group => "Group",
            Self::Board => "Board",
            Self::Page => "Page",
            Self::File => "File",
            Self::Bot => "Bot",
        }
    }
}

impl fmt::Display for EntityRefKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for EntityRefKind {
    type Err = ();

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw).ok_or(())
    }
}

/// Parses an internal entity URI into its kind and identifier.
///
/// Only the exact lowercase form `neha:<kind>/<uuidv7>` is accepted. `neha://`
/// OS deep links, uppercase or non-v7 UUIDs, query strings, fragments, extra
/// path segments, and any whitespace, control, or bidi character are refused.
#[must_use]
pub fn parse_entity_uri(raw: &str) -> Option<(EntityRefKind, Id)> {
    if raw.is_empty() || raw.len() > MAX_ENTITY_URI_LEN {
        return None;
    }
    if raw.contains("//")
        || raw
            .chars()
            .any(|character| character.is_whitespace() || is_forbidden_display_char(character))
    {
        return None;
    }
    let rest = raw.strip_prefix("neha:")?;
    let (kind_raw, id_raw) = rest.split_once('/')?;
    let kind = EntityRefKind::parse(kind_raw)?;
    let id = id_raw.parse::<Id>().ok()?;
    // Re-rendering is the exact guard against trailing segments, queries,
    // fragments, uppercase hex, and any other extra character.
    (format_entity_uri(kind, id) == raw).then_some((kind, id))
}

/// Formats one internal entity reference URI.
#[must_use]
pub fn format_entity_uri(kind: EntityRefKind, id: Id) -> String {
    format!("neha:{kind}/{id}")
}

/// Returns whether a display string carries a control, bidi, zero-width, or
/// line-separator character that must never reach a title or label.
#[must_use]
pub fn is_forbidden_display_char(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// Cleans one authoritative title: whitespace runs collapse to one space,
/// control/bidi/zero-width characters are dropped, and the result is trimmed
/// and cut to at most `max_chars` Unicode scalar values.
#[must_use]
pub fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::new();
    let mut pending_space = false;
    for character in raw.chars() {
        if character.is_whitespace() {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(character) {
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(character);
    }
    let _ = pending_space;
    cleaned.trim().chars().take(max_chars).collect()
}

/// Extracts canonical lowercase UUIDv7 tokens from prose.
///
/// Matches are bounded by characters that are neither ASCII hex digits nor
/// `-`, so a UUID embedded inside a longer hex run, a file path token, or a
/// hyphenated identifier is never picked up. Duplicate identifiers are
/// returned once, in first-seen order, and `limit` bounds the result.
#[must_use]
pub fn extract_bare_uuidv7s(text: &str, limit: usize) -> Vec<Id> {
    let mut ids = Vec::new();
    if limit == 0 {
        return ids;
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() && ids.len() < limit {
        let Some(length) = uuidv7_at(bytes, index) else {
            index += 1;
            continue;
        };
        if let Ok(id) = text[index..index + length].parse::<Id>()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        index += length;
    }
    ids
}

/// Removes canonical lowercase UUIDv7 tokens from a plain text fragment.
///
/// A token embedded in a longer hex or hyphenated identifier stays untouched.
/// Returns `None` when the fragment carried no bare UUIDv7, so a caller can
/// avoid allocating a replacement for content it does not need to change.
#[must_use]
pub fn strip_bare_uuidv7s(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut index = 0;
    while index < bytes.len() {
        if let Some(length) = uuidv7_at(bytes, index) {
            changed = true;
            index += length;
            continue;
        }
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        out.push(character);
        index += character.len_utf8();
    }
    changed.then_some(out)
}

/// Returns `Some(36)` when `bytes[index..]` is a canonical UUIDv7 token with
/// non-hex, non-hyphen boundaries.
fn uuidv7_at(bytes: &[u8], index: usize) -> Option<usize> {
    const LENGTH: usize = 36;
    let end = index.checked_add(LENGTH)?;
    if end > bytes.len() {
        return None;
    }
    if index > 0 && is_identifier_byte(bytes[index - 1]) {
        return None;
    }
    if end < bytes.len() && is_identifier_byte(bytes[end]) {
        return None;
    }
    let candidate = &bytes[index..end];
    for (offset, byte) in candidate.iter().enumerate() {
        let expected_hyphen = matches!(offset, 8 | 13 | 18 | 23);
        if expected_hyphen {
            if *byte != b'-' {
                return None;
            }
            continue;
        }
        let valid = byte.is_ascii_digit() || (b'a'..=b'f').contains(byte);
        if !valid {
            return None;
        }
    }
    if candidate[14] != b'7' || !matches!(candidate[19], b'8' | b'9' | b'a' | b'b') {
        return None;
    }
    Some(LENGTH)
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_hexdigit() || byte == b'-'
}

/// Converts Markdown internal entity links in a plain-text surface to their
/// readable label without exposing the `neha:` URI. External links, code
/// spans, and fenced code blocks stay untouched. An empty or UUID-like label
/// falls back to the kind's English default word.
#[must_use]
pub fn plain_text_entity_links(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut fence: Option<(char, usize)> = None;
    let mut link_scan = LinkScanState::default();
    let mut unmatched_code_runs = HashSet::<usize>::new();
    while index < chars.len() {
        if index == 0 || chars[index - 1] == '\n' {
            let line_end = chars[index..]
                .iter()
                .position(|character| *character == '\n')
                .map_or(chars.len(), |offset| index + offset);
            let next = if line_end < chars.len() {
                line_end + 1
            } else {
                line_end
            };
            if let Some((marker, length)) = fence {
                if fence_closes(&chars[index..line_end], marker, length) {
                    fence = None;
                }
                out.extend(&chars[index..next]);
                index = next;
                continue;
            }
            if let Some(opening) = fence_opens(&chars[index..line_end]) {
                fence = Some(opening);
                out.extend(&chars[index..next]);
                index = next;
                continue;
            }
        }
        match chars[index] {
            '`' => {
                let run = count_run(&chars, index, '`');
                if !unmatched_code_runs.contains(&run)
                    && let Some(end) = find_code_span_end(&chars, index + run, run)
                {
                    out.extend(&chars[index..end + run]);
                    index = end + run;
                } else {
                    unmatched_code_runs.insert(run);
                    out.extend(&chars[index..index + run]);
                    index += run;
                }
            }
            '\\' if chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_punctuation()) =>
            {
                out.extend(&chars[index..index + 2]);
                index += 2;
            }
            '!' if chars.get(index + 1) == Some(&'[') => {
                if let Some(end) =
                    consume_entity_markdown_link(&chars, index + 1, &mut link_scan, &mut out)
                {
                    index = end;
                } else {
                    out.push('!');
                    index += 1;
                }
            }
            '[' => {
                if let Some(end) =
                    consume_entity_markdown_link(&chars, index, &mut link_scan, &mut out)
                {
                    index = end;
                } else {
                    out.push('[');
                    index += 1;
                }
            }
            character => {
                out.push(character);
                index += 1;
            }
        }
    }
    out
}

#[derive(Default)]
struct LinkScanState {
    skip_brackets_until: usize,
    next_paren: Option<usize>,
}

fn has_neha_scheme(value: &str) -> bool {
    value
        .as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"neha:"))
}

fn has_neha_scheme_chars(chars: &[char]) -> bool {
    chars.len() >= 5
        && chars[0].eq_ignore_ascii_case(&'n')
        && chars[1].eq_ignore_ascii_case(&'e')
        && chars[2].eq_ignore_ascii_case(&'h')
        && chars[3].eq_ignore_ascii_case(&'a')
        && chars[4] == ':'
}

fn consume_entity_markdown_link(
    chars: &[char],
    open: usize,
    link_scan: &mut LinkScanState,
    out: &mut String,
) -> Option<usize> {
    let (close, target, end) = parse_markdown_link(chars, open, link_scan)?;
    if let Some((kind, id)) = parse_entity_uri(&target) {
        let label: String = chars[open + 1..close].iter().collect();
        push_entity_plain_label(out, &label, &target, kind, id);
        return Some(end);
    }
    let label: String = chars[open + 1..close].iter().collect();
    let trimmed = label.trim();
    if !trimmed.is_empty() && trimmed != target && !has_neha_scheme(trimmed) {
        out.push_str(trimmed);
    }
    Some(end)
}

fn push_entity_plain_label(
    out: &mut String,
    label: &str,
    target: &str,
    kind: EntityRefKind,
    id: Id,
) {
    let label = label.trim();
    if label.is_empty()
        || label == target
        || label == id.to_string()
        || extract_bare_uuidv7s(label, 1).len() == 1
        || has_neha_scheme(label)
    {
        out.push_str(kind.english_label());
    } else {
        out.push_str(label);
    }
}

fn fence_opens(line: &[char]) -> Option<(char, usize)> {
    let mut probe = 0;
    while probe < line.len() && line[probe] == ' ' && probe < 4 {
        probe += 1;
    }
    if probe > 3 {
        return None;
    }
    let marker = *line.get(probe)?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let run = line[probe..]
        .iter()
        .take_while(|character| **character == marker)
        .count();
    if run < 3 {
        return None;
    }
    if marker == '`' && line[probe + run..].contains(&'`') {
        return None;
    }
    Some((marker, run))
}

fn fence_closes(line: &[char], marker: char, length: usize) -> bool {
    let mut probe = 0;
    while probe < line.len() && line[probe] == ' ' && probe < 4 {
        probe += 1;
    }
    if probe > 3 {
        return false;
    }
    let run = line[probe..]
        .iter()
        .take_while(|character| **character == marker)
        .count();
    run >= length
        && line[probe + run..]
            .iter()
            .all(|character| character.is_whitespace())
}

fn count_run(chars: &[char], start: usize, target: char) -> usize {
    chars[start..]
        .iter()
        .take_while(|character| **character == target)
        .count()
}

fn find_code_span_end(chars: &[char], start: usize, run: usize) -> Option<usize> {
    let mut index = start;
    while index < chars.len() {
        if chars[index] == '`' {
            let closing = count_run(chars, index, '`');
            if closing == run {
                return Some(index);
            }
            index += closing;
        } else {
            index += 1;
        }
    }
    None
}

fn parse_markdown_link(
    chars: &[char],
    open: usize,
    state: &mut LinkScanState,
) -> Option<(usize, String, usize)> {
    if open < state.skip_brackets_until || chars.get(open) != Some(&'[') {
        return None;
    }
    let Some(close) = find_unescaped(chars, open + 1, ']') else {
        state.skip_brackets_until = chars.len();
        return None;
    };
    if chars.get(close + 1) != Some(&'(') {
        state.skip_brackets_until = close + 1;
        return None;
    }
    let target_close = match state.next_paren {
        Some(paren) if paren >= close + 2 => paren,
        _ => {
            let Some(paren) = find_unescaped(chars, close + 2, ')') else {
                state.skip_brackets_until = chars.len();
                return None;
            };
            state.next_paren = Some(paren);
            paren
        }
    };
    let raw = &chars[close + 2..target_close];
    let start = raw
        .iter()
        .position(|character| !character.is_whitespace())
        .unwrap_or(raw.len());
    let rest = &raw[start..];
    let trim_start = rest
        .iter()
        .position(|character| *character != '<' && *character != '>')
        .unwrap_or(rest.len());
    let after_trim = &rest[trim_start..];
    if !has_neha_scheme_chars(after_trim) {
        state.skip_brackets_until = close + 1;
        return None;
    }
    let end = after_trim
        .iter()
        .position(|character| character.is_whitespace())
        .unwrap_or(after_trim.len());
    let mut token = &after_trim[..end];
    while let Some(&last) = token.last()
        && (last == '<' || last == '>')
    {
        token = &token[..token.len() - 1];
    }
    Some((close, token.iter().collect(), target_close + 1))
}

fn find_unescaped(chars: &[char], start: usize, target: char) -> Option<usize> {
    let mut index = start;
    while index < chars.len() {
        match chars[index] {
            '\\' if chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_punctuation()) =>
            {
                index += 2;
            }
            character if character == target => return Some(index),
            _ => index += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";
    const OTHER: &str = "01890a5d-ac96-774b-bcce-b302099a8058";

    #[test]
    fn parses_and_formats_the_seven_closed_kinds() {
        let id: Id = ID.parse().unwrap();
        for kind in EntityRefKind::ALL {
            let uri = format_entity_uri(kind, id);
            assert_eq!(parse_entity_uri(&uri), Some((kind, id)));
            assert_eq!(kind.as_str().parse::<EntityRefKind>().ok(), Some(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
    }

    #[test]
    fn rejects_deep_links_and_malformed_entity_uris() {
        let cases = [
            format!("neha://thread/{ID}"),
            format!("neha:thread//{ID}"),
            format!("neha:thread/{}", ID.to_uppercase()),
            format!("neha:thread/{}", ID.replace('7', "4")),
            format!("neha:thread/{ID}?x=1"),
            format!("neha:thread/{ID}#frag"),
            format!("neha:thread/{ID}/extra"),
            format!("neha:user/{ID}"),
            format!("neha:thread/{ID}\n"),
            format!(" neha:thread/{ID}"),
            format!("neha:thread/{ID}\u{202e}"),
            format!("neha:thread/{ID} "),
            format!("neha:thread/{ID}{ID}"),
            "neha:thread/not-a-uuid".to_owned(),
        ];
        for raw in cases {
            assert_eq!(parse_entity_uri(&raw), None, "{raw:?} must be refused");
        }
    }

    #[test]
    fn extracts_bounded_bare_uuidv7s_in_first_seen_unique_order() {
        let text = format!(
            "first {ID}, again {ID}, not v4 01890a5d-ac96-474b-bcce-b302099a8057, \
             upper {}, inside a{ID} and {ID}-tail, other {OTHER}.",
            ID.to_uppercase()
        );
        assert_eq!(
            extract_bare_uuidv7s(&text, 16),
            vec![ID.parse().unwrap(), OTHER.parse().unwrap()]
        );
        assert_eq!(extract_bare_uuidv7s(&text, 1), vec![ID.parse().unwrap()]);
        assert!(extract_bare_uuidv7s(&text, 0).is_empty());
        assert!(extract_bare_uuidv7s("no ids here", 16).is_empty());
    }

    #[test]
    fn sanitizes_titles_with_controls_bidi_and_bounds() {
        assert_eq!(
            sanitize_display_text("  Line one\n\tLine\u{202e} two\u{200b}  ", 120),
            "Line one Line two"
        );
        let long = "界".repeat(200);
        assert_eq!(
            sanitize_display_text(&long, MAX_ENTITY_TITLE_CHARS)
                .chars()
                .count(),
            MAX_ENTITY_TITLE_CHARS
        );
    }

    #[test]
    fn plain_text_links_keep_labels_and_hide_internal_uris() {
        let text = format!(
            "Read [Design review](neha:thread/{ID}), [](neha:page/{ID}), \
             [](neha:file/{ID}), ![diagram](neha:file/{ID}) and [docs](https://example.com/a) \
             plus `[x](neha:thread/{ID})`.\n\n~~~md\n[](neha:page/{ID})\n~~~"
        );
        let plain = plain_text_entity_links(&text);
        assert!(plain.contains("Read Design review,"), "{plain}");
        assert!(plain.contains("Page"), "{plain}");
        assert!(plain.contains("File"), "{plain}");
        assert!(plain.contains("diagram"), "{plain}");
        assert!(!plain.contains("!diagram"), "{plain}");
        assert!(plain.contains("[docs](https://example.com/a)"), "{plain}");
        assert!(
            plain.contains(&format!("`[x](neha:thread/{ID})`")),
            "code spans stay verbatim: {plain}"
        );
        assert!(
            plain.contains(&format!("~~~md\n[](neha:page/{ID})\n~~~")),
            "tilde fences stay verbatim: {plain}"
        );
        let without_code = plain.replace(&format!("`[x](neha:thread/{ID})`"), "");
        let without_fence = without_code.replace(&format!("~~~md\n[](neha:page/{ID})\n~~~"), "");
        assert!(!without_fence.contains("neha:"), "{plain}");
    }

    #[test]
    fn plain_text_links_strip_non_canonical_neha_uris() {
        let cases = [
            (format!("[Deep](neha://thread/{ID})"), "Deep"),
            (format!("[](neha://thread/{ID})"), ""),
            (format!("![diagram](neha://file/{ID})"), "diagram"),
            (format!("![](neha://file/{ID})"), ""),
            (format!("[Upper](NEHA:thread/{ID})"), "Upper"),
            (format!("[Bad](neha:user/{ID})"), "Bad"),
            (format!("[neha://thread/{ID}](neha://thread/{ID})"), ""),
            (format!("[NEHA:user/{ID}](neha:user/{ID})"), ""),
        ];
        for (input, expected) in cases {
            let plain = plain_text_entity_links(&input);
            assert_eq!(plain, expected, "{input}");
            assert!(!plain.to_ascii_lowercase().contains("neha:"), "{plain}");
        }
    }

    #[test]
    fn plain_text_links_stay_linear_on_pathological_inputs() {
        let unclosed_brackets = "[".repeat(40_000);
        assert_eq!(
            plain_text_entity_links(&unclosed_brackets),
            unclosed_brackets
        );

        let nested_before_external = format!("{}label](https://example.com)", "[".repeat(30_000));
        assert_eq!(
            plain_text_entity_links(&nested_before_external),
            nested_before_external
        );

        let nested_before_entity = format!("{}a] [Design](neha:thread/{ID})", "[".repeat(30_000));
        assert_eq!(
            plain_text_entity_links(&nested_before_entity),
            format!("{}a] Design", "[".repeat(30_000))
        );

        let unmatched_ticks: String = (1..=200)
            .map(|run| format!("{} ", "`".repeat(run)))
            .collect();
        assert_eq!(plain_text_entity_links(&unmatched_ticks), unmatched_ticks);

        let repeated_spaced_open = format!("{})", "[a](x ".repeat(10_000));
        assert_eq!(
            plain_text_entity_links(&repeated_spaced_open),
            repeated_spaced_open
        );

        let repeated_unspaced_open = format!("{})", "[a](x".repeat(10_000));
        assert_eq!(
            plain_text_entity_links(&repeated_unspaced_open),
            repeated_unspaced_open
        );
    }

    #[test]
    fn strips_bare_uuidv7s_from_plain_text_without_touching_embedded_tokens() {
        let text = format!("See {ID}, not v4 01890a5d-ac96-474b-bcce-b302099a8057 or a{ID}.");
        assert_eq!(
            strip_bare_uuidv7s(&text).as_deref(),
            Some(
                "See , not v4 01890a5d-ac96-474b-bcce-b302099a8057 or a01890a5d-ac96-774b-bcce-b302099a8057."
            )
        );
        assert_eq!(strip_bare_uuidv7s("no ids"), None);
    }
}
