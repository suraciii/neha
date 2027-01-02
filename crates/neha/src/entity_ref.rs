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

/// The longest same-origin Space Thread deep link accepted.
const MAX_SPACE_URL_LEN: usize = 512;

/// Sentence punctuation that may immediately follow a bare Space URL in prose.
const TRAILING_URL_PUNCTUATION: &[char] = &[
    '.', ',', ';', ':', '!', '?', ')', ']', '}', '。', '，', '；', '：', '！', '？', '）', '】',
    '》',
];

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

/// Removes canonical bare `neha:<kind>/<uuidv7>` URIs from a plain text
/// fragment.
///
/// A URI embedded in a longer identifier stays untouched. Returns `None` when
/// the fragment carried no bare entity URI, so a caller can avoid allocating a
/// replacement for content it does not need to change.
#[must_use]
pub fn strip_bare_entity_uris(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut index = 0;
    while index < text.len() {
        if let Some((_, _, end, _)) = bare_entity_uri_at(text, index) {
            changed = true;
            index = end;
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

/// Parses one same-origin Space Thread deep link.
///
/// The URL must match one of `allowed_origins` (scheme and host compared
/// case-insensitively, port compared exactly with the scheme's default), use
/// the root path, carry no fragment, and carry exactly the canonical lowercase
/// UUIDv7 `chat` and `thread` query parameters. Returns `(container_id,
/// thread_id)`.
#[must_use]
pub fn parse_space_thread_url(raw: &str, allowed_origins: &[&str]) -> Option<(Id, Id)> {
    let raw = trim_trailing_url_punctuation(raw);
    if raw.is_empty() || raw.len() > MAX_SPACE_URL_LEN {
        return None;
    }
    if raw
        .chars()
        .any(|character| character.is_whitespace() || is_forbidden_display_char(character))
    {
        return None;
    }
    let (scheme, scheme_len) = if raw
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        ("https", 8)
    } else if raw
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        ("http", 7)
    } else {
        return None;
    };
    let rest = &raw[scheme_len..];
    let (authority, remainder) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    let expected = parse_origin_with_scheme(scheme, authority)?;
    let allowed = allowed_origins
        .iter()
        .any(|candidate| parse_origin(candidate).is_some_and(|origin| origin == expected));
    if !allowed {
        return None;
    }
    if remainder.contains('#') {
        return None;
    }
    let (path, query) = match remainder.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (remainder, None),
    };
    if !path.is_empty() && path != "/" {
        return None;
    }
    let query = query?;
    let mut chat: Option<Id> = None;
    let mut thread: Option<Id> = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "chat" if chat.is_none() => chat = Some(parse_canonical_id(value)?),
            "thread" if thread.is_none() => thread = Some(parse_canonical_id(value)?),
            _ => return None,
        }
    }
    Some((chat?, thread?))
}

#[derive(Clone, PartialEq, Eq)]
struct NormalizedOrigin {
    scheme: &'static str,
    host: String,
    port: u16,
}

fn parse_origin(raw: &str) -> Option<NormalizedOrigin> {
    let raw = raw.trim_end_matches('/');
    let (scheme, authority) = raw.split_once("://")?;
    let scheme = if scheme.eq_ignore_ascii_case("https") {
        "https"
    } else if scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        return None;
    };
    parse_origin_with_scheme(scheme, authority)
}

fn parse_origin_with_scheme(scheme: &'static str, authority: &str) -> Option<NormalizedOrigin> {
    if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
        return None;
    }
    let (host, port) = split_host_port(authority)?;
    let host = host.to_ascii_lowercase();
    if !valid_host(&host) {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    Some(NormalizedOrigin {
        scheme,
        host,
        port: port.unwrap_or(default_port),
    })
}

fn split_host_port(authority: &str) -> Option<(String, Option<u16>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() || host.contains(['[', ']']) {
            return None;
        }
        let host = format!("[{host}]");
        if after.is_empty() {
            return Some((host, None));
        }
        let port = after.strip_prefix(':')?;
        return parse_port(port).map(|port| (host, Some(port)));
    }
    if let Some((host, port)) = authority.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return None;
        }
        return parse_port(port).map(|port| (host.to_owned(), Some(port)));
    }
    Some((authority.to_owned(), None))
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return None;
    }
    let port: u16 = raw.parse().ok()?;
    (port > 0).then_some(port)
}

fn valid_host(host: &str) -> bool {
    if host.starts_with('[') {
        return host.ends_with(']')
            && host[1..host.len() - 1]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.');
    }
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn parse_canonical_id(raw: &str) -> Option<Id> {
    let id: Id = raw.parse().ok()?;
    (id.to_string() == raw).then_some(id)
}

/// Extracts bare `neha:<kind>/<uuidv7>` URIs from prose outside code spans
/// and fenced code blocks.
///
/// Duplicate targets are returned once in first-seen order and `limit` bounds
/// the result.
#[must_use]
pub fn extract_inline_entity_uris(text: &str, limit: usize) -> Vec<(EntityRefKind, Id)> {
    let mut found = Vec::new();
    if limit == 0 {
        return found;
    }
    let mut scanner = InlineScanner::new(text, &[]);
    while let Some(token) = scanner.next_token() {
        if let InlineToken::EntityUri(kind, id) = token
            && !found.contains(&(kind, id))
        {
            found.push((kind, id));
            if found.len() >= limit {
                break;
            }
        }
    }
    found
}

/// Extracts bare `neha:<kind>/<uuidv7>` URIs from already-plain text without
/// interpreting Markdown code spans, links, or escapes.
///
/// Duplicate targets are returned once in first-seen order and `limit` bounds
/// the result.
#[must_use]
pub fn extract_bare_entity_uris(text: &str, limit: usize) -> Vec<(EntityRefKind, Id)> {
    let mut found = Vec::new();
    if limit == 0 {
        return found;
    }
    let mut index = 0;
    while index < text.len() {
        if let Some((kind, id, end, _)) = bare_entity_uri_at(text, index) {
            if !found.contains(&(kind, id)) {
                found.push((kind, id));
                if found.len() >= limit {
                    break;
                }
            }
            index = end;
            continue;
        }
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        index += character.len_utf8();
    }
    found
}

/// Extracts unique Thread identifiers referenced in prose by explicit
/// `[label](neha:thread/<id>)` links, bare `neha:thread/<id>` URIs, or
/// same-origin Space Thread deep links.
///
/// Code spans and fenced code blocks are skipped, duplicate Thread ids are
/// returned once in first-seen order, and `limit` bounds the result.
#[must_use]
pub fn extract_thread_references(text: &str, allowed_origins: &[&str], limit: usize) -> Vec<Id> {
    let mut found = Vec::new();
    if limit == 0 {
        return found;
    }
    let mut scanner = InlineScanner::new(text, allowed_origins);
    while let Some(token) = scanner.next_token() {
        let thread = match token {
            InlineToken::ExplicitEntityUri(EntityRefKind::Thread, id) => Some(id),
            InlineToken::EntityUri(EntityRefKind::Thread, id) => Some(id),
            InlineToken::SpaceThreadUrl(id) => Some(id),
            _ => None,
        };
        if let Some(id) = thread
            && !found.contains(&id)
        {
            found.push(id);
            if found.len() >= limit {
                break;
            }
        }
    }
    found
}

enum InlineToken {
    ExplicitEntityUri(EntityRefKind, Id),
    EntityUri(EntityRefKind, Id),
    SpaceThreadUrl(Id),
}

struct InlineScanner<'a> {
    text: &'a str,
    index: usize,
    allowed_origins: &'a [&'a str],
    fence: Option<(char, usize)>,
    unmatched_code_runs: HashSet<usize>,
    skip_brackets_until: usize,
    next_paren: Option<usize>,
}

impl<'a> InlineScanner<'a> {
    fn new(text: &'a str, allowed_origins: &'a [&'a str]) -> Self {
        Self {
            text,
            index: 0,
            allowed_origins,
            fence: None,
            unmatched_code_runs: HashSet::new(),
            skip_brackets_until: 0,
            next_paren: None,
        }
    }

    fn next_token(&mut self) -> Option<InlineToken> {
        let bytes = self.text.as_bytes();
        while self.index < bytes.len() {
            if self.index == 0 || bytes[self.index - 1] == b'\n' {
                let line_end = self.text[self.index..]
                    .find('\n')
                    .map_or(self.text.len(), |offset| self.index + offset);
                let next = if line_end < self.text.len() {
                    line_end + 1
                } else {
                    line_end
                };
                if let Some((marker, length)) = self.fence {
                    if str_fence_closes(&self.text[self.index..line_end], marker, length) {
                        self.fence = None;
                    }
                    self.index = next;
                    continue;
                }
                if let Some(opening) = str_fence_opens(&self.text[self.index..line_end]) {
                    self.fence = Some(opening);
                    self.index = next;
                    continue;
                }
            }
            let Some(character) = self.text[self.index..].chars().next() else {
                break;
            };
            match character {
                '`' => {
                    let run = self.text[self.index..]
                        .bytes()
                        .take_while(|byte| *byte == b'`')
                        .count();
                    if !self.unmatched_code_runs.contains(&run)
                        && let Some(end) = str_find_code_span_end(self.text, self.index + run, run)
                    {
                        self.index = end + run;
                    } else {
                        self.unmatched_code_runs.insert(run);
                        self.index += run;
                    }
                    continue;
                }
                '\\' => {
                    let next = self.text[self.index + 1..].chars().next();
                    if next.is_some_and(|next| next.is_ascii_punctuation()) {
                        self.index += 1 + next.map_or(0, char::len_utf8);
                    } else {
                        self.index += 1;
                    }
                    continue;
                }
                '!' if bytes.get(self.index + 1) == Some(&b'[') => {
                    if let Some((_target, end, _close)) = self.parse_markdown_link(self.index + 1) {
                        self.index = end;
                    } else {
                        self.index += 1;
                    }
                    continue;
                }
                '[' => {
                    if let Some((target, end, close)) = self.parse_markdown_link(self.index) {
                        if let Some(token) = self.classify_target(target) {
                            self.index = end;
                            return Some(token);
                        }
                        self.skip_brackets_until = close + 1;
                        self.index = end;
                    } else {
                        self.index += 1;
                    }
                    continue;
                }
                'h' | 'H' if self.is_url_start() => {
                    let end = url_candidate_end(self.text, self.index);
                    let candidate = trim_trailing_url_punctuation(&self.text[self.index..end]);
                    let token = parse_space_thread_url(candidate, self.allowed_origins)
                        .map(|(_, thread)| InlineToken::SpaceThreadUrl(thread));
                    self.index = end;
                    if token.is_some() {
                        return token;
                    }
                    continue;
                }
                'n' if self.is_token_start() && self.text[self.index..].starts_with("neha:") => {
                    if let Some((kind, id, end, _)) = bare_entity_uri_at(self.text, self.index) {
                        self.index = end;
                        return Some(InlineToken::EntityUri(kind, id));
                    }
                    self.index += 1;
                    continue;
                }
                _ => {
                    self.index += character.len_utf8();
                }
            }
        }
        None
    }

    fn is_url_start(&self) -> bool {
        if !self.is_token_start() {
            return false;
        }
        let rest = &self.text[self.index..];
        let bytes = rest.as_bytes();
        (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
            || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
    }

    fn is_token_start(&self) -> bool {
        self.text[..self.index]
            .chars()
            .next_back()
            .is_none_or(|previous| !(previous.is_ascii_alphanumeric() || previous == '_'))
    }

    fn classify_target(&self, target: &str) -> Option<InlineToken> {
        if let Some((kind, id)) = parse_entity_uri(target) {
            return Some(InlineToken::ExplicitEntityUri(kind, id));
        }
        parse_space_thread_url(target, self.allowed_origins)
            .map(|(_, thread)| InlineToken::SpaceThreadUrl(thread))
    }

    /// Parses `[label](target)` starting at `open` and returns the trimmed
    /// target, the byte index just past the closing `)`, and the index of the
    /// closing `]`.
    fn parse_markdown_link(&mut self, open: usize) -> Option<(&'a str, usize, usize)> {
        if open < self.skip_brackets_until || self.text.as_bytes().get(open) != Some(&b'[') {
            return None;
        }
        let Some(close) = find_unescaped_char(self.text, open + 1, self.text.len(), ']') else {
            self.skip_brackets_until = self.text.len();
            return None;
        };
        if self.text.as_bytes().get(close + 1) != Some(&b'(') {
            self.skip_brackets_until = close + 1;
            return None;
        }
        let search_end = close
            .saturating_add(2)
            .saturating_add(MAX_SPACE_URL_LEN + 2)
            .min(self.text.len());
        let target_close = match self.next_paren {
            Some(paren) if paren >= close + 2 && paren <= search_end => paren,
            _ => {
                let Some(paren) = find_unescaped_char(self.text, close + 2, search_end, ')') else {
                    self.skip_brackets_until = close + 1;
                    return None;
                };
                self.next_paren = Some(paren);
                paren
            }
        };
        let raw_slice = &self.text[close + 2..target_close];
        if raw_slice.contains('\n') {
            self.skip_brackets_until = close + 1;
            return None;
        }
        let raw = raw_slice.trim();
        let target = if let Some(inner) = raw.strip_prefix('<').and_then(|r| r.strip_suffix('>')) {
            inner
        } else {
            raw.split_whitespace().next().unwrap_or("")
        };
        Some((target, target_close + 1, close))
    }
}

fn find_unescaped_char(text: &str, start: usize, end: usize, target: char) -> Option<usize> {
    let mut index = start;
    let mut end = end.min(text.len());
    while end > index && !text.is_char_boundary(end) {
        end -= 1;
    }
    while index < end {
        let character = text[index..].chars().next()?;
        if character == '\\' {
            let next = text[index + 1..].chars().next();
            if next.is_some_and(|next| next.is_ascii_punctuation()) {
                index += 1 + next.map_or(0, char::len_utf8);
                continue;
            }
        }
        if character == target {
            return Some(index);
        }
        index += character.len_utf8();
    }
    None
}

fn str_find_code_span_end(text: &str, start: usize, run: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = start;
    while index < bytes.len() {
        if bytes[index] == b'`' {
            let closing = bytes[index..]
                .iter()
                .take_while(|byte| **byte == b'`')
                .count();
            if closing == run {
                return Some(index);
            }
            index += closing;
        } else {
            let character = text[index..].chars().next()?;
            index += character.len_utf8();
        }
    }
    None
}

fn url_candidate_end(text: &str, start: usize) -> usize {
    let mut end = start;
    while end < text.len() {
        let Some(character) = text[end..].chars().next() else {
            break;
        };
        if character.is_whitespace()
            || is_forbidden_display_char(character)
            || !character.is_ascii()
            || matches!(character, '<' | '>' | '"' | '\'' | '\\')
        {
            break;
        }
        end += character.len_utf8();
    }
    end
}

fn trim_trailing_url_punctuation(candidate: &str) -> &str {
    candidate.trim_end_matches(TRAILING_URL_PUNCTUATION)
}

/// Parses one bare `neha:<kind>/<uuidv7>` starting exactly at `start`.
///
/// Returns the parsed kind and id, the byte offset just past the URI, and the
/// URI slice. A preceding identifier character or a trailing identifier,
/// path, query, or fragment character keeps an embedded token from matching.
#[must_use]
pub fn bare_entity_uri_at(text: &str, start: usize) -> Option<(EntityRefKind, Id, usize, &str)> {
    if start > 0 {
        let previous = text[..start].chars().next_back()?;
        if previous.is_ascii_alphanumeric() || previous == '_' {
            return None;
        }
    }
    let rest = text.get(start..)?;
    let after_scheme = rest.strip_prefix("neha:")?;
    let slash = after_scheme
        .as_bytes()
        .iter()
        .take(7)
        .position(|byte| *byte == b'/')?;
    let kind = EntityRefKind::parse(after_scheme.get(..slash)?)?;
    let id_start = start + "neha:".len() + slash + 1;
    let id_end = id_start.checked_add(36)?;
    let uri = text.get(start..id_end)?;
    let id_raw = text.get(id_start..id_end)?;
    let id: Id = id_raw.parse().ok()?;
    if id.to_string() != id_raw {
        return None;
    }
    let after = text[id_end..].chars().next();
    if after.is_some_and(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '/' | '?' | '#')
    }) {
        return None;
    }
    Some((kind, id, id_end, uri))
}

fn str_fence_opens(line: &str) -> Option<(char, usize)> {
    let probe = line
        .bytes()
        .take(4)
        .take_while(|byte| *byte == b' ')
        .count();
    if probe > 3 {
        return None;
    }
    let rest = line.get(probe..)?;
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let run = rest
        .chars()
        .take_while(|character| *character == marker)
        .count();
    if run < 3 {
        return None;
    }
    if marker == '`' && rest[run..].contains('`') {
        return None;
    }
    Some((marker, run))
}

fn str_fence_closes(line: &str, marker: char, length: usize) -> bool {
    let probe = line
        .bytes()
        .take(4)
        .take_while(|byte| *byte == b' ')
        .count();
    if probe > 3 {
        return false;
    }
    let Some(rest) = line.get(probe..) else {
        return false;
    };
    let run = rest
        .chars()
        .take_while(|character| *character == marker)
        .count();
    run >= length
        && rest[run..]
            .chars()
            .all(|character| character.is_whitespace())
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
    let mut link_scan = LinkScanState::new(&chars);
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

struct LinkScanState {
    skip_brackets_until: usize,
    next_paren: Option<usize>,
    /// Precomputed `\n` positions keep multiline target rejection sublinear.
    newlines: Vec<usize>,
}

impl LinkScanState {
    fn new(chars: &[char]) -> Self {
        Self {
            skip_brackets_until: 0,
            next_paren: None,
            newlines: chars
                .iter()
                .enumerate()
                .filter_map(|(index, character)| (*character == '\n').then_some(index))
                .collect(),
        }
    }

    fn range_contains_newline(&self, start: usize, end: usize) -> bool {
        let next = self.newlines.partition_point(|&newline| newline < start);
        self.newlines
            .get(next)
            .is_some_and(|&newline| newline < end)
    }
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
    if state.range_contains_newline(close + 2, target_close) {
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
    fn plain_text_links_reject_multiline_targets() {
        for input in [
            format!("[label](neha:thread/{ID}\nmore)"),
            format!("[label](\nneha:thread/{ID})"),
            format!("[label](neha:thread/{ID}\n)"),
        ] {
            assert_eq!(plain_text_entity_links(&input), input);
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

        let repeated_multiline_open = format!("{}\n)", "[a](x ".repeat(10_000));
        assert_eq!(
            plain_text_entity_links(&repeated_multiline_open),
            repeated_multiline_open
        );

        let repeated_multiline_neha_open = format!("{}\n)", "[a](neha:x ".repeat(10_000));
        assert_eq!(
            plain_text_entity_links(&repeated_multiline_neha_open),
            repeated_multiline_neha_open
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

    #[test]
    fn parses_same_origin_space_thread_urls_and_strips_sentence_punctuation() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let url = format!("https://neha.example/?chat={chat}&thread={thread}");
        assert_eq!(
            parse_space_thread_url(&url, &["https://neha.example"]),
            Some((chat, thread))
        );
        assert_eq!(
            parse_space_thread_url(
                &format!("HTTPS://NEHA.Example/?thread={thread}&chat={chat}"),
                &["https://neha.example"],
            ),
            Some((chat, thread)),
            "scheme, host, and query order are normalized"
        );
        assert_eq!(
            parse_space_thread_url(
                &format!("https://neha.example:443/?chat={chat}&thread={thread}"),
                &["https://neha.example"],
            ),
            Some((chat, thread)),
            "the default port matches an omitted port"
        );
        for suffix in [".", ",", ")", "。", "，", "？", "）", "》"] {
            assert_eq!(
                parse_space_thread_url(&format!("{url}{suffix}"), &["https://neha.example"],),
                Some((chat, thread)),
                "trailing {suffix:?} stays outside the link"
            );
        }
        let local = format!("http://neha-a1b2.localhost:54321/?chat={chat}&thread={thread}");
        assert_eq!(
            parse_space_thread_url(&local, &["http://neha-a1b2.localhost:54321"]),
            Some((chat, thread))
        );
    }

    #[test]
    fn rejects_cross_origin_malformed_and_non_thread_space_urls() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let allowed = ["https://neha.example"];
        let valid = format!("https://neha.example/?chat={chat}&thread={thread}");
        let cases = [
            format!("https://other.example/?chat={chat}&thread={thread}"),
            format!("http://neha.example/?chat={chat}&thread={thread}"),
            format!("https://neha.example:8443/?chat={chat}&thread={thread}"),
            format!("https://neha.example/chat/?chat={chat}&thread={thread}"),
            format!("https://neha.example/?chat={chat}&thread={thread}#frag"),
            format!("https://neha.example/?chat={chat}"),
            format!("https://neha.example/?thread={thread}"),
            format!("https://neha.example/?chat={chat}&thread={thread}&extra=1"),
            format!("https://neha.example/?chat={chat}&chat={chat}&thread={thread}"),
            format!(
                "https://neha.example/?chat={chat}&thread={}",
                thread.to_string().to_uppercase()
            ),
            format!(
                "https://neha.example/?chat={chat}&thread=01890a5d-ac96-474b-bcce-b302099a8057"
            ),
            format!("https://user@neha.example/?chat={chat}&thread={thread}"),
            format!("neha://thread/{thread}"),
            format!("{valid} trailing"),
        ];
        for raw in cases {
            assert_eq!(
                parse_space_thread_url(&raw, &allowed),
                None,
                "{raw:?} must be refused"
            );
        }
        assert_eq!(
            parse_space_thread_url(&valid, &["https://other.example"]),
            None
        );
    }

    #[test]
    fn extracts_bare_entity_uris_outside_code_spans_and_fences() {
        let text = format!(
            "See neha:thread/{ID} and neha:page/{OTHER}, again neha:thread/{ID}, \
             not `neha:thread/{OTHER}` or:\n\n```\nneha:thread/{OTHER}\n```\n\n\
             and [label](neha:task/{OTHER})."
        );
        let found = extract_inline_entity_uris(&text, 16);
        assert_eq!(
            found,
            vec![
                (EntityRefKind::Thread, ID.parse().unwrap()),
                (EntityRefKind::Page, OTHER.parse().unwrap()),
            ],
            "bare URIs are deduplicated; code and explicit links are skipped"
        );
        assert_eq!(extract_inline_entity_uris(&text, 1).len(), 1);
        assert!(extract_inline_entity_uris(&format!("neha:thread/{ID}"), 0).is_empty());
        assert!(extract_inline_entity_uris(&format!("xneha:thread/{ID}"), 16).is_empty());
        assert!(extract_inline_entity_uris(&format!("neha:thread/{ID}extra"), 16).is_empty());
    }

    #[test]
    fn extracts_thread_references_from_explicit_bare_and_same_origin_links() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let text = format!(
            "Read [label](neha:thread/{ID}), https://neha.example/?chat={chat}&thread={ID}。 \
             and neha:thread/{OTHER} plus `neha:thread/{OTHER}`.\n\n\
             ```\nneha:thread/{OTHER}\n```\n"
        );
        assert_eq!(
            extract_thread_references(&text, &["https://neha.example"], 8),
            vec![thread, OTHER.parse().unwrap()]
        );
        assert_eq!(
            extract_thread_references(&text, &[], 8),
            vec![thread, OTHER.parse().unwrap()],
            "a cross-origin URL is not extracted but bare and explicit links are"
        );
        assert_eq!(
            extract_thread_references(&text, &["https://neha.example"], 1),
            vec![thread]
        );
        assert!(
            extract_thread_references(
                &format!("https://other.example/?chat={chat}&thread={thread}"),
                &["https://neha.example"],
                8,
            )
            .is_empty()
        );
    }

    #[test]
    fn extracts_http_and_chinese_adjacent_space_thread_urls() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let local_origin = "http://neha-a1b2.localhost:54321";
        let local = format!("{local_origin}/?chat={chat}&thread={thread}");
        assert_eq!(
            extract_thread_references(&local, &[local_origin], 8),
            vec![thread]
        );
        let https_origin = "https://neha.example";
        let url = format!("{https_origin}/?chat={chat}&thread={thread}");
        for text in [
            format!("请看{url}，帮我看看"),
            format!("看{url}这个话题"),
            format!("{url}，帮我看看"),
        ] {
            assert_eq!(
                extract_thread_references(&text, &[https_origin], 8),
                vec![thread],
                "{text:?}"
            );
        }
    }

    #[test]
    fn rejects_repeated_malformed_space_thread_query_parameters() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let allowed = ["https://neha.example"];
        for raw in [
            format!("https://neha.example/?chat=evil&chat={chat}&thread={thread}"),
            format!("https://neha.example/?chat={chat}&thread=evil&thread={thread}"),
        ] {
            assert_eq!(parse_space_thread_url(&raw, &allowed), None, "{raw}");
            assert!(
                extract_thread_references(&raw, &allowed, 8).is_empty(),
                "{raw}"
            );
        }
    }

    #[test]
    fn inline_extractors_stay_linear_on_pathological_inputs() {
        let repeated_prefix = "neha:".repeat(50_000);
        assert!(extract_inline_entity_uris(&repeated_prefix, 16).is_empty());
        assert!(extract_thread_references(&repeated_prefix, &[], 8).is_empty());
        assert!(extract_bare_entity_uris(&repeated_prefix, 16).is_empty());

        let nested_before_external = format!("{}a](https://example.com)", "[".repeat(30_000));
        assert!(
            extract_thread_references(&nested_before_external, &["https://neha.example"], 8)
                .is_empty()
        );
        assert!(extract_inline_entity_uris(&nested_before_external, 16).is_empty());

        let repeated_open = format!("{})", "[a](x".repeat(10_000));
        assert!(extract_thread_references(&repeated_open, &["https://neha.example"], 8).is_empty());
        assert!(extract_inline_entity_uris(&repeated_open, 16).is_empty());
    }

    #[test]
    fn skips_image_links_and_multiline_link_targets() {
        let chat: Id = OTHER.parse().unwrap();
        let thread: Id = ID.parse().unwrap();
        let image = format!("![diagram](neha:thread/{ID})");
        assert!(extract_thread_references(&image, &[], 8).is_empty());
        assert!(extract_inline_entity_uris(&image, 16).is_empty());

        let multiline = format!(
            "[label](https://example.com\nhttps://neha.example/?chat={chat}&thread={thread})"
        );
        assert_eq!(
            extract_thread_references(&multiline, &["https://neha.example"], 8),
            vec![thread]
        );
    }

    #[test]
    fn extracts_bare_entity_uris_from_already_plain_text() {
        let text = format!("`neha:thread/{ID}` and neha:page/{OTHER}");
        assert_eq!(
            extract_bare_entity_uris(&text, 16),
            vec![
                (EntityRefKind::Thread, ID.parse().unwrap()),
                (EntityRefKind::Page, OTHER.parse().unwrap()),
            ]
        );
        assert!(extract_inline_entity_uris(&format!("`neha:thread/{ID}`"), 16).is_empty());
        assert!(extract_bare_entity_uris(&text, 0).is_empty());
    }
}
