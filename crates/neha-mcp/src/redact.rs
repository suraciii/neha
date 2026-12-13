//! Unified Vault-owned secret scrubbing and detection.
//!
//! [`SecretSet`] is the single authoritative implementation of secret matching
//! and redaction across Neha: Computer action results, MCP tool answers and
//! errors, `ui://` documents, app Cards, `app_context` entries, Model provider
//! errors, and Bot shell write endpoints all delegate here.
//!
//! Callers compile one [`SecretSet`] per scope once and reuse its precompiled
//! Aho-Corasick automatons across every string, JSON node, and byte buffer in
//! that scope.

use std::borrow::Cow;
use std::collections::HashSet;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};
use neha::vault::MIN_SCRUB_BYTES;
use serde_json::Value;

/// The constant marker replacing every matched secret span.
pub const REDACTED: &str = "[redacted]";

/// Maximum rounds of percent-decoding performed when checking for double- or
/// partially-encoded secrets in text.
const MAX_PERCENT_DECODE_ROUNDS: usize = 2;

/// Builder for a compiled [`SecretSet`].
#[derive(Default)]
pub struct SecretSetBuilder {
    /// Secrets receiving full treatment (plain + encoded forms when
    /// `len >= MIN_SCRUB_BYTES`).
    secrets: Vec<String>,
    /// Non-secret connection metadata receiving plain-only matching.
    plain_only: Vec<String>,
}

impl SecretSetBuilder {
    /// Starts an empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one secret with full treatment: plain form always, and base64
    /// (full + 3-phase alignment cores in standard and URL-safe alphabets),
    /// case-insensitive percent-encoding (RFC 3986 + form `+`), and
    /// JSON-escaped forms when `value.len() >= MIN_SCRUB_BYTES`.
    ///
    /// A multiline secret (a private key, a certificate, a kubeconfig) also
    /// registers its normalized and original full text and each meaningful
    /// line after trimming, so a command that prints only `head`/`tail` or a
    /// line range still loses the body. PEM armor lines are fixed template text
    /// and are skipped.
    pub fn add_secret(&mut self, value: &str) -> &mut Self {
        if value.is_empty() {
            return self;
        }
        self.secrets.push(value.to_owned());
        if !value.contains(['\n', '\r']) {
            return self;
        }
        let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
        if normalized != value {
            self.secrets.push(normalized.clone());
        }
        for line in normalized.split('\n') {
            let line = line.trim();
            if line.len() >= MIN_SCRUB_BYTES && !is_armor_line(line) {
                self.secrets.push(line.to_owned());
            }
        }
        self
    }

    /// Adds every secret in `values` with full treatment.
    pub fn extend_secrets<I, S>(&mut self, values: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for value in values {
            self.add_secret(value.as_ref());
        }
        self
    }

    /// Adds a non-secret value (such as connection metadata) for plain-only
    /// matching without expanding encoded forms.
    pub fn add_plain_only(&mut self, value: &str) -> &mut Self {
        if !value.is_empty() {
            self.plain_only.push(value.to_owned());
        }
        self
    }

    /// Compiles the collected secrets into an immutable [`SecretSet`].
    pub fn build(self) -> SecretSet {
        if self.secrets.is_empty() && self.plain_only.is_empty() {
            return SecretSet::empty();
        }

        let mut text_seen = HashSet::new();
        let mut text_patterns = Vec::new();
        let mut percent_seen = HashSet::new();
        let mut percent_patterns = Vec::new();
        let mut long_seen = HashSet::new();
        let mut long_patterns = Vec::new();
        let mut has_short = false;
        let mut has_long_space = false;

        let mut push_text = |pattern: String, is_long: bool| {
            if pattern.is_empty() {
                return;
            }
            if is_long && long_seen.insert(pattern.clone()) {
                long_patterns.push(pattern.clone());
            }
            if text_seen.insert(pattern.clone()) {
                text_patterns.push(pattern);
            }
        };

        for value in &self.secrets {
            let is_long = value.len() >= MIN_SCRUB_BYTES;
            if !is_long {
                has_short = true;
            } else if value.contains(' ') {
                has_long_space = true;
            }
            push_text(value.clone(), is_long);

            if is_long {
                for form in encoded_forms(value) {
                    push_text(form, true);
                }
                for pct in percent_forms(value) {
                    if pct.contains('%') && percent_seen.insert(pct.clone()) {
                        percent_patterns.push(pct.clone());
                    }
                    push_text(pct, true);
                }
                for escaped in json_escaped_forms(value) {
                    push_text(escaped, true);
                }
            }
        }

        for value in &self.plain_only {
            let is_long = value.len() >= MIN_SCRUB_BYTES;
            if !is_long {
                has_short = true;
            } else if value.contains(' ') {
                has_long_space = true;
            }
            push_text(value.clone(), is_long);
        }

        let text_ac = (!text_patterns.is_empty()).then(|| build_ac(&text_patterns));
        let percent_ac = (!percent_patterns.is_empty()).then(|| build_ac(&percent_patterns));
        let long_matcher = if long_patterns.is_empty() {
            LongMatcher::None
        } else if !has_short {
            LongMatcher::ReuseText
        } else {
            LongMatcher::Dedicated(build_ac(&long_patterns))
        };
        let matches_redacted = text_ac
            .as_ref()
            .is_some_and(|ac| ac.is_match(REDACTED.as_bytes()));
        let long_matches_redacted = match &long_matcher {
            LongMatcher::None => false,
            LongMatcher::ReuseText => matches_redacted,
            LongMatcher::Dedicated(ac) => ac.is_match(REDACTED.as_bytes()),
        };

        SecretSet {
            text_ac,
            percent_ac,
            long_matcher,
            matches_redacted,
            long_matches_redacted,
            has_long_space,
            prefixes: PatternPrefixes::new(&text_patterns),
            suffixes: PatternSuffixes::new(&text_patterns),
        }
    }
}

/// How percent-decoded checks match secrets of at least [`MIN_SCRUB_BYTES`].
enum LongMatcher {
    /// No secret is at least [`MIN_SCRUB_BYTES`] bytes long.
    None,
    /// Every entry in `text_ac` is already at least [`MIN_SCRUB_BYTES`] bytes,
    /// so `text_ac` can be reused directly without a second automaton.
    ReuseText,
    /// Short entries exist alongside long ones, so percent-decoded checks use
    /// an automaton containing only the long entries' forms to avoid false
    /// positives on short values in ordinary URLs.
    Dedicated(AhoCorasick),
}

/// The proper prefixes of every pattern one set matches.
///
/// A managed session's output is answered while it is still being written, so
/// the Space must know whether the tail it is about to answer could still grow
/// into a match. Every pattern's proper prefixes are kept as rolling hashes:
/// a hash collision can only make the Space withhold more, never less.
#[derive(Default)]
struct PatternPrefixes {
    /// One polynomial hash per proper prefix, across every pattern.
    hashes: HashSet<u64>,
    /// The longest proper prefix, in bytes.
    longest: usize,
}

impl PatternPrefixes {
    /// Builds the index for every pattern a set matches.
    ///
    /// Two indexes leave no case gap: one holds the patterns as written, and
    /// one holds their ASCII-uppercased forms. The scrubber's percent-encoded
    /// matches are case-insensitive, and anything else a wider index withholds
    /// is only withheld longer, never answered half.
    fn new(patterns: &[String]) -> Self {
        let mut prefixes = Self::default();
        for pattern in patterns {
            let bytes = pattern.as_bytes();
            prefixes.longest = prefixes.longest.max(bytes.len().saturating_sub(1));
            let mut exact = 0u64;
            let mut upper = 0u64;
            for (index, byte) in bytes.iter().enumerate() {
                if index + 1 == bytes.len() {
                    break;
                }
                exact = exact
                    .wrapping_mul(PREFIX_BASE)
                    .wrapping_add(u64::from(*byte));
                upper = upper
                    .wrapping_mul(PREFIX_BASE)
                    .wrapping_add(u64::from(byte.to_ascii_uppercase()));
                prefixes.hashes.insert(exact);
                prefixes.hashes.insert(upper);
            }
        }
        prefixes
    }

    /// Returns the longest suffix of `text` that is a proper prefix of a
    /// pattern, in bytes.
    fn suffix_len(&self, text: &str) -> usize {
        if self.longest == 0 || text.is_empty() {
            return 0;
        }
        let bytes = text.as_bytes();
        let start = bytes.len().saturating_sub(self.longest);
        let tail = &bytes[start..];
        let mut longest = scan_suffix(&self.hashes, tail);
        if tail.iter().any(u8::is_ascii_lowercase) {
            let upper: Vec<u8> = tail.to_ascii_uppercase();
            longest = longest.max(scan_suffix(&self.hashes, &upper));
        }
        longest
    }
}

/// The proper suffixes of every pattern one set matches.
///
/// When a managed session's ring buffer evicts earlier output (`lost_bytes > 0`),
/// the first surviving bytes may be the trailing suffix of a secret whose start
/// was dropped. Every pattern's proper suffixes are kept as left-to-right
/// rolling hashes so the Space can strip any leading partial suffix in
/// `O(min(text.len(), longest))` time.
#[derive(Default)]
struct PatternSuffixes {
    /// One left-to-right polynomial hash per proper suffix, across every pattern.
    hashes: HashSet<u64>,
    /// The proper-suffix byte slices (`pattern[1..]`) used only while a stream
    /// is right after an eviction gap to detect short leading slices that could
    /// still grow into a proper suffix.
    tails: Vec<Vec<u8>>,
    /// The longest proper suffix, in bytes.
    longest: usize,
}

impl PatternSuffixes {
    /// Builds the suffix index for every pattern a set matches.
    ///
    /// Indexes both exact and ASCII-uppercased forms (matching [`PatternPrefixes`])
    /// so lowercase `%xx` percent-encoded suffixes are caught as well.
    fn new(patterns: &[String]) -> Self {
        let mut suffixes = Self::default();
        for pattern in patterns {
            let bytes = pattern.as_bytes();
            if bytes.len() <= 1 {
                continue;
            }
            suffixes.longest = suffixes.longest.max(bytes.len() - 1);
            suffixes.tails.push(bytes[1..].to_vec());
            let mut exact = 0u64;
            let mut upper = 0u64;
            let mut power = 1u64;
            for (index, byte) in bytes[1..].iter().rev().enumerate() {
                if index > 0 {
                    power = power.wrapping_mul(PREFIX_BASE);
                }
                exact = u64::from(*byte).wrapping_mul(power).wrapping_add(exact);
                upper = u64::from(byte.to_ascii_uppercase())
                    .wrapping_mul(power)
                    .wrapping_add(upper);
                suffixes.hashes.insert(exact);
                suffixes.hashes.insert(upper);
            }
        }
        suffixes
    }

    /// Returns whether `text` is a proper prefix of any proper suffix of a
    /// pattern (matching ASCII case-insensitively so lowercase `%xx` slices are
    /// held too).
    fn is_proper_prefix_of_any(&self, text: &str) -> bool {
        let needle = text.as_bytes();
        if needle.is_empty() || needle.len() >= self.longest {
            return false;
        }
        self.tails.iter().any(|tail| {
            // A proper prefix of some suffix `tail[i..]` requires at least one
            // byte of `tail` to follow the match (`tail.len() > needle.len()`).
            tail.len() > needle.len()
                && tail[..tail.len() - 1]
                    .windows(needle.len())
                    .any(|window| window.eq_ignore_ascii_case(needle))
        })
    }

    /// Returns the longest prefix of `text` that is a proper suffix of a
    /// pattern, in bytes on a UTF-8 character boundary.
    fn prefix_len(&self, text: &str) -> usize {
        if self.longest == 0 || text.is_empty() {
            return 0;
        }
        let bytes = text.as_bytes();
        let end = bytes.len().min(self.longest);
        let head = &bytes[..end];
        let mut longest = scan_prefix(&self.hashes, text, head);
        if head.iter().any(u8::is_ascii_lowercase) {
            let upper: Vec<u8> = head.to_ascii_uppercase();
            longest = longest.max(scan_prefix(&self.hashes, text, &upper));
        }
        longest
    }
}

/// Returns the longest prefix of `bytes` whose left-to-right hash is in
/// `hashes` and whose length falls on a UTF-8 character boundary of `text`.
fn scan_prefix(hashes: &HashSet<u64>, text: &str, bytes: &[u8]) -> usize {
    let mut hash = 0u64;
    let mut longest = 0;
    for (index, byte) in bytes.iter().enumerate() {
        hash = hash
            .wrapping_mul(PREFIX_BASE)
            .wrapping_add(u64::from(*byte));
        let len = index + 1;
        if hashes.contains(&hash) && text.is_char_boundary(len) {
            longest = len;
        }
    }
    longest
}

/// The multiplier of the rolling prefix hash.
const PREFIX_BASE: u64 = 0x0000_0100_0000_01b3;

/// Returns the longest suffix of `bytes` whose hash is in `hashes`.
fn scan_suffix(hashes: &HashSet<u64>, bytes: &[u8]) -> usize {
    let mut hash = 0u64;
    let mut power = 1u64;
    let mut longest = 0;
    for (index, byte) in bytes.iter().rev().enumerate() {
        if index > 0 {
            power = power.wrapping_mul(PREFIX_BASE);
        }
        hash = u64::from(*byte).wrapping_mul(power).wrapping_add(hash);
        if hashes.contains(&hash) {
            longest = index + 1;
        }
    }
    longest
}

/// A precompiled set of secrets and their encoded forms.
///
/// One `SecretSet` is compiled per scope and reused across every text, JSON,
/// and byte check in that scope. Every operation is a fast no-op when empty.
pub struct SecretSet {
    /// Matches every plain secret, every encoded form of long secrets, and
    /// every plain-only entry in a single pass.
    text_ac: Option<AhoCorasick>,
    /// Matches uppercase `%XX` percent-encoded forms of long secrets against a
    /// same-length case-normalized copy of inputs containing lowercase `%xx`.
    percent_ac: Option<AhoCorasick>,
    /// Automaton for percent-decoded and text-base64 checks (long secrets only).
    long_matcher: LongMatcher,
    /// Whether `text_ac` matches the literal `[redacted]` marker (e.g. a secret
    /// like `"act"` or `"redacted"`).
    matches_redacted: bool,
    /// Whether `long_ac` matches the literal `[redacted]` marker.
    long_matches_redacted: bool,
    /// Whether any long entry (`>= MIN_SCRUB_BYTES`) contains an ASCII space,
    /// enabling the `+`-as-space pass during percent-decoded checks.
    has_long_space: bool,
    /// The proper prefixes of every pattern, for a tail that may still grow
    /// into a match.
    prefixes: PatternPrefixes,
    /// The proper suffixes of every pattern, for a leading prefix immediately
    /// after evicted output that may complete a dropped secret.
    suffixes: PatternSuffixes,
}

impl Default for SecretSet {
    fn default() -> Self {
        Self::empty()
    }
}

impl SecretSet {
    /// Returns an empty set that matches nothing.
    pub fn empty() -> Self {
        Self {
            text_ac: None,
            percent_ac: None,
            long_matcher: LongMatcher::None,
            matches_redacted: false,
            long_matches_redacted: false,
            has_long_space: false,
            prefixes: PatternPrefixes::default(),
            suffixes: PatternSuffixes::default(),
        }
    }

    /// Starts building a new set.
    pub fn builder() -> SecretSetBuilder {
        SecretSetBuilder::new()
    }

    /// Builds a set containing a single secret with full treatment.
    pub fn single(secret: &str) -> Self {
        let mut builder = Self::builder();
        builder.add_secret(secret);
        builder.build()
    }

    /// Returns whether this set holds no secrets.
    pub fn is_empty(&self) -> bool {
        self.text_ac.is_none()
    }

    /// Replaces every matched secret form in `text` with `[redacted]` in one
    /// pass over the original text.
    ///
    /// Overlapping and touching matches merge into one marker, and inserted
    /// `[redacted]` markers are never scanned again, so short secrets spelled
    /// inside `[redacted]` (such as `"act"` or `"red"`) cannot cause nesting
    /// or unbounded growth.
    pub fn scrub_text(&self, text: &str) -> String {
        if text.is_empty() || self.text_ac.is_none() {
            return text.to_owned();
        }
        let spans = self.match_spans(text);
        replace_spans(text, spans)
    }

    /// Scrubs every string, object key, and scalar (`Number`, `Bool`, `Null`)
    /// in a decoded JSON value using this precompiled set.
    ///
    /// A scalar keeps its type when its textual representation carries no
    /// secret; otherwise it becomes `Value::String("[redacted]")`.
    pub fn scrub_json(&self, value: Value) -> Value {
        if self.is_empty() {
            return value;
        }
        self.scrub_json_inner(value)
    }

    fn scrub_json_inner(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.scrub_text(&text)),
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| self.scrub_json_inner(item))
                    .collect(),
            ),
            Value::Object(entries) => Value::Object(
                entries
                    .into_iter()
                    .map(|(key, entry)| (self.scrub_text(&key), self.scrub_json_inner(entry)))
                    .collect(),
            ),
            Value::Number(number) => self.scrub_scalar(&number.to_string(), Value::Number(number)),
            Value::Bool(flag) => self.scrub_scalar(&flag.to_string(), Value::Bool(flag)),
            Value::Null => self.scrub_scalar("null", Value::Null),
        }
    }

    fn scrub_scalar(&self, text: &str, value: Value) -> Value {
        if self.scrub_text(text) == text {
            value
        } else {
            Value::String(REDACTED.to_owned())
        }
    }

    /// Returns whether `text` carries any secret in plain form, any compiled
    /// encoded form, case-insensitive `%xx` form, or percent-decoded form
    /// (covering partial encodings such as `encodeURI` and double-encoding).
    pub fn contains_in_text(&self, text: &str) -> bool {
        let Some(text_ac) = &self.text_ac else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        if text_ac.is_match(text.as_bytes()) {
            return true;
        }
        if let Some(percent_ac) = &self.percent_ac
            && let Cow::Owned(normalized) = normalize_percent_hex(text)
            && percent_ac.is_match(normalized.as_bytes())
        {
            return true;
        }
        if let Some(long_ac) = self.long_ac()
            && self.percent_decoded_matches(text.as_bytes(), long_ac)
        {
            return true;
        }
        false
    }

    /// Returns whether raw bytes spell any secret, encoded form, or
    /// percent-decoded long secret (such as `base64(percent_encode(secret))`).
    pub fn contains_in_bytes(&self, bytes: &[u8]) -> bool {
        let Some(text_ac) = &self.text_ac else {
            return false;
        };
        if bytes.is_empty() {
            return false;
        }
        if text_ac.is_match(bytes) {
            return true;
        }
        if let Some(percent_ac) = &self.percent_ac
            && let Some(normalized) = normalize_percent_hex_bytes(bytes)
            && percent_ac.is_match(&normalized)
        {
            return true;
        }
        if let Some(long_ac) = self.long_ac()
            && self.percent_decoded_matches(bytes, long_ac)
        {
            return true;
        }
        false
    }

    /// Returns whether raw bytes carry any secret of at least [`MIN_SCRUB_BYTES`]
    /// bytes in plain, compiled encoded, case-insensitive `%xx`, or
    /// percent-decoded form.
    fn contains_long_in_bytes(&self, bytes: &[u8]) -> bool {
        let Some(long_ac) = self.long_ac() else {
            return false;
        };
        if bytes.is_empty() {
            return false;
        }
        if long_ac.is_match(bytes) {
            return true;
        }
        if let Some(percent_ac) = &self.percent_ac
            && let Some(normalized) = normalize_percent_hex_bytes(bytes)
            && percent_ac.is_match(&normalized)
        {
            return true;
        }
        self.percent_decoded_matches(bytes, long_ac)
    }

    /// Returns whether `payload` decodes as standard or URL-safe base64
    /// (ignoring `\r`/`\n` line wraps and trailing `=` padding) to bytes
    /// carrying any secret of at least [`MIN_SCRUB_BYTES`] bytes.
    ///
    /// Restricting decoded text/JSON checks to long secrets prevents ordinary
    /// base64-shaped words (`"object"`, `"boolean"`, `"type"`) from tripping
    /// on 1–5 byte secrets; explicit binary wire blobs (`Audio.data`,
    /// `Resource.blob`) use [`Self::contains_in_wire_base64`].
    pub fn contains_in_base64(&self, payload: &str) -> bool {
        if payload.is_empty() || self.long_ac().is_none() {
            return false;
        }
        decode_base64_any(payload).is_some_and(|bytes| self.contains_long_in_bytes(&bytes))
    }

    /// Returns whether an explicit wire-base64 binary field (`Audio.data`,
    /// `Resource.blob`) decodes to bytes carrying any secret in this set,
    /// including short secrets under [`MIN_SCRUB_BYTES`].
    pub fn contains_in_wire_base64(&self, payload: &str) -> bool {
        if payload.is_empty() || self.is_empty() {
            return false;
        }
        decode_base64_any(payload).is_some_and(|bytes| self.contains_in_bytes(&bytes))
    }

    /// Returns whether any string, object key, or scalar in `value` carries a
    /// secret in text or base64 form.
    pub fn contains_in_json(&self, value: &Value) -> bool {
        if self.is_empty() {
            return false;
        }
        match value {
            Value::String(text) => self.contains_in_text(text) || self.contains_in_base64(text),
            Value::Array(items) => items.iter().any(|item| self.contains_in_json(item)),
            Value::Object(entries) => entries.iter().any(|(key, entry)| {
                self.contains_in_text(key)
                    || self.contains_in_base64(key)
                    || self.contains_in_json(entry)
            }),
            Value::Number(number) => self.contains_in_text(&number.to_string()),
            Value::Bool(flag) => self.contains_in_text(&flag.to_string()),
            Value::Null => self.contains_in_text("null"),
        }
    }

    /// Returns whether any string or object key in `value` is a base64 payload
    /// that decodes to bytes carrying a secret in this set.
    pub fn contains_in_json_base64(&self, value: &Value) -> bool {
        if self.is_empty() {
            return false;
        }
        match value {
            Value::String(text) => self.contains_in_base64(text),
            Value::Array(items) => items.iter().any(|item| self.contains_in_json_base64(item)),
            Value::Object(entries) => entries.iter().any(|(key, entry)| {
                self.contains_in_base64(key) || self.contains_in_json_base64(entry)
            }),
            Value::Null | Value::Bool(_) | Value::Number(_) => false,
        }
    }

    /// Returns whether a post-scrub string still carries an unredacted secret.
    ///
    /// When no secret in this set matches the literal `[redacted]` marker,
    /// checks the unsplit string directly (catching secrets that themselves
    /// contain `[redacted]`). Only when a secret matches `[redacted]` (such as
    /// `"act"` or `"redacted"`) does it split on `[redacted]` to avoid false
    /// positives on inserted markers, while still checking `long_ac` unsplit
    /// whenever long secrets do not themselves match `[redacted]`.
    pub fn contains_unredacted_in_text(&self, scrubbed: &str) -> bool {
        if scrubbed.is_empty() || self.is_empty() {
            return false;
        }
        if !self.matches_redacted {
            return self.contains_in_text(scrubbed) || self.contains_in_base64(scrubbed);
        }
        if self.contains_in_base64(scrubbed) {
            return true;
        }
        if !self.long_matches_redacted
            && let Some(long_ac) = self.long_ac()
        {
            if long_ac.is_match(scrubbed.as_bytes())
                || self.percent_decoded_matches(scrubbed.as_bytes(), long_ac)
            {
                return true;
            }
            if let Some(percent_ac) = &self.percent_ac
                && let Cow::Owned(normalized) = normalize_percent_hex(scrubbed)
                && percent_ac.is_match(normalized.as_bytes())
            {
                return true;
            }
        }
        scrubbed.split(REDACTED).any(|segment| {
            !segment.is_empty()
                && (self.contains_in_text(segment) || self.contains_in_base64(segment))
        })
    }

    /// Returns whether a post-scrub JSON value still carries any unredacted
    /// secret in any string, object key, or surviving scalar.
    pub fn contains_unredacted_in_json(&self, scrubbed: &Value) -> bool {
        if self.is_empty() {
            return false;
        }
        match scrubbed {
            Value::String(text) => self.contains_unredacted_in_text(text),
            Value::Array(items) => items
                .iter()
                .any(|item| self.contains_unredacted_in_json(item)),
            Value::Object(entries) => entries.iter().any(|(key, entry)| {
                self.contains_unredacted_in_text(key) || self.contains_unredacted_in_json(entry)
            }),
            Value::Number(number) => self.contains_in_text(&number.to_string()),
            Value::Bool(flag) => self.contains_in_text(&flag.to_string()),
            Value::Null => self.contains_in_text("null"),
        }
    }

    /// Returns the longest suffix of `text` that could still become a match.
    ///
    /// A managed session answers output while it is still being written, so a
    /// caller that withholds this many trailing bytes never answers the start
    /// of a secret before the rest of it arrives. The answer covers every form
    /// this set matches, and a case-insensitive comparison can only make the
    /// answer longer, never shorter.
    pub fn partial_suffix_len(&self, text: &str) -> usize {
        self.prefixes.suffix_len(text)
    }

    /// Returns the longest prefix of `text` that is a non-empty proper suffix
    /// of any pattern this set matches, on a UTF-8 character boundary.
    ///
    /// When earlier output was dropped (`lost_bytes > 0`), stripping this
    /// leading prefix ensures the trailing `L - 1` bytes of a cut secret are
    /// never emitted in plaintext.
    pub fn leading_partial_len(&self, text: &str) -> usize {
        self.suffixes.prefix_len(text)
    }

    /// Returns whether a streaming window immediately after an eviction gap
    /// (`lost_bytes > 0`) still needs more bytes before resolving its leading
    /// partial suffix.
    ///
    /// Returns `false` immediately when no secrets are configured or when `text`
    /// cannot be extended into a proper suffix (or into a full match straddling
    /// one), so ordinary short output after a gap answers without stalling.
    pub fn needs_more_post_gap(&self, text: &str) -> bool {
        if self.suffixes.longest == 0 {
            return false;
        }
        let mut rest = text;
        loop {
            if rest.is_empty() || self.suffixes.is_proper_prefix_of_any(rest) {
                return true;
            }
            let leading = self.leading_partial_len(rest);
            if leading == 0 {
                return false;
            }
            let mut cut = leading;
            for (start, end) in self.match_spans(rest) {
                if end <= cut {
                    continue;
                }
                if start >= cut {
                    break;
                }
                cut = end;
            }
            if self.partial_suffix_len(rest) > rest.len().saturating_sub(cut) {
                return true;
            }
            // Draining `..cut` creates a fresh cut boundary; re-check the
            // surviving tail in case `cut` severed an overlapping secret.
            rest = &rest[cut..];
            if rest.is_empty() {
                return false;
            }
        }
    }

    /// Returns the merged, ordered, disjoint byte spans of every match in `text`.
    pub fn match_spans(&self, text: &str) -> Vec<(usize, usize)> {
        let Some(text_ac) = &self.text_ac else {
            return Vec::new();
        };
        let primary = ac_spans(text_ac, text.as_bytes());
        if let Some(percent_ac) = &self.percent_ac
            && let Cow::Owned(normalized) = normalize_percent_hex(text)
        {
            let secondary = ac_spans(percent_ac, normalized.as_bytes());
            if !secondary.is_empty() {
                return merge_span_lists(&primary, &secondary);
            }
        }
        primary
    }

    fn long_ac(&self) -> Option<&AhoCorasick> {
        match &self.long_matcher {
            LongMatcher::None => None,
            LongMatcher::ReuseText => self.text_ac.as_ref(),
            LongMatcher::Dedicated(ac) => Some(ac),
        }
    }

    fn percent_decoded_matches(&self, bytes: &[u8], ac: &AhoCorasick) -> bool {
        if percent_decode_matches_mode(bytes, false, ac) {
            return true;
        }
        if self.has_long_space
            && bytes.contains(&b'+')
            && percent_decode_matches_mode(bytes, true, ac)
        {
            return true;
        }
        false
    }
}

/// Builds a standard overlapping-capable Aho-Corasick automaton.
fn build_ac(patterns: &[String]) -> AhoCorasick {
    AhoCorasickBuilder::new()
        .match_kind(MatchKind::Standard)
        .build(patterns)
        .expect("SecretSet Aho-Corasick automaton fits in memory")
}

/// Collects every overlapping match from `ac` into ordered, disjoint spans in
/// `O(|haystack| + |matches|)` time and `O(|haystack|)` space.
///
/// `find_overlapping_iter` yields matches in non-decreasing `end` order, so
/// popping any trailing spans whose `end >= start` maintains a sorted, disjoint
/// invariant with `O(1)` amortized work per match.
fn ac_spans(ac: &AhoCorasick, haystack: &[u8]) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for matched in ac.find_overlapping_iter(haystack) {
        let mut start = matched.start();
        let end = matched.end();
        while let Some(&(last_start, last_end)) = spans.last() {
            if last_end >= start {
                start = start.min(last_start);
                spans.pop();
            } else {
                break;
            }
        }
        spans.push((start, end));
    }
    spans
}

/// Merges two ordered, disjoint span lists into one in a single linear sweep.
fn merge_span_lists(first: &[(usize, usize)], second: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(first.len() + second.len());
    let mut left = first.iter().copied().peekable();
    let mut right = second.iter().copied().peekable();
    loop {
        let next = match (left.peek(), right.peek()) {
            (Some(left_span), Some(right_span)) if left_span.0 <= right_span.0 => left.next(),
            (Some(_), Some(_)) => right.next(),
            (Some(_), None) => left.next(),
            (None, Some(_)) => right.next(),
            (None, None) => break,
        };
        let (start, end) = next.expect("the merge names one of its sides");
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Builds one text with every disjoint span replaced by `[redacted]`.
fn replace_spans(text: &str, spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        output.push_str(&text[cursor..start]);
        output.push_str(REDACTED);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

/// Base64 encodings of a secret of at least [`MIN_SCRUB_BYTES`] bytes:
/// full standard and URL-safe encodings (padded and unpadded) plus the
/// 3-phase byte-alignment cores for offsets 0, 1, and 2 across both alphabets.
fn encoded_forms(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut forms = Vec::with_capacity(10);
    forms.push(BASE64_STANDARD.encode(bytes));
    forms.push(BASE64_STANDARD_NO_PAD.encode(bytes));
    forms.push(BASE64_URL_SAFE.encode(bytes));
    forms.push(BASE64_URL_SAFE_NO_PAD.encode(bytes));
    for offset in 0..3 {
        forms.push(base64_phase_core(bytes, offset, &BASE64_STANDARD_NO_PAD));
        forms.push(base64_phase_core(bytes, offset, &BASE64_URL_SAFE_NO_PAD));
    }
    forms
}

/// Returns the base64 substring that is invariant whenever `secret` appears at
/// `byte_position % 3 == offset` inside any larger byte stream.
///
/// Prefix and suffix partial 6-bit characters that mix bits with neighboring
/// bytes are stripped. At `secret.len() >= 6` this yields at least 7 base64
/// characters (42 bits), catching both embedded base64 (`user:secret`) and
/// offset-0 trailing-byte mutation when `secret.len() % 3 != 0`.
fn base64_phase_core(
    secret: &[u8],
    offset: usize,
    engine: &base64::engine::GeneralPurpose,
) -> String {
    debug_assert!(secret.len() >= MIN_SCRUB_BYTES);
    debug_assert!(offset < 3);
    let mut buf = Vec::with_capacity(offset + secret.len());
    buf.resize(offset, 0);
    buf.extend_from_slice(secret);
    let encoded = engine.encode(&buf);
    let start = (offset * 8).div_ceil(6);
    let end = ((offset + secret.len()) * 8) / 6;
    encoded[start..end].to_owned()
}

/// Returns the percent-encoded forms a URL or form payload may carry `value` in:
/// RFC 3986 uppercase `%XX` and (when `value` contains spaces) the form-encoded
/// space-as-`+` variant.
fn percent_forms(value: &str) -> Vec<String> {
    let rfc = percent_encoded(value);
    if !value.contains(' ') {
        return vec![rfc];
    }
    let form = form_percent_encoded(value);
    if form == rfc {
        vec![rfc]
    } else {
        vec![rfc, form]
    }
}

/// Returns the RFC 3986 percent-encoded form a URL would carry `value` in.
pub fn percent_encoded(value: &str) -> String {
    percent_encode_with(value, false)
}

fn form_percent_encoded(value: &str) -> String {
    percent_encode_with(value, true)
}

fn percent_encode_with(value: &str, space_as_plus: bool) -> String {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    if value.bytes().all(unchanged) {
        return value.to_owned();
    }
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if unchanged(byte) {
            encoded.push(char::from(byte));
        } else if space_as_plus && byte == b' ' {
            encoded.push('+');
        } else {
            encoded.push('%');
            encoded.push(hex_upper(byte >> 4));
            encoded.push(hex_upper(byte & 0x0F));
        }
    }
    encoded
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => unreachable!("nibble is 0..=15"),
    }
}

/// Returns JSON-escaped interior spellings when `value` contains control bytes,
/// `"`, `\`, or `/`.
fn json_escaped_forms(value: &str) -> Vec<String> {
    if !value
        .bytes()
        .any(|b| b < 0x20 || matches!(b, b'"' | b'\\' | b'/'))
    {
        return Vec::new();
    }
    let Ok(quoted) = serde_json::to_string(value) else {
        return Vec::new();
    };
    let interior = &quoted[1..quoted.len() - 1];
    let mut forms = Vec::new();
    if interior != value {
        forms.push(interior.to_owned());
    }
    if value.contains('/') {
        let slash_escaped = interior.replace('/', r"\/");
        if slash_escaped != value && slash_escaped != interior {
            forms.push(slash_escaped);
        }
    }
    forms
}

/// Uppercases `%[0-9a-fA-F]{2}` hex escapes on an equal-byte-length copy of
/// `text`, returning `Cow::Borrowed` with zero allocation when no lowercase
/// `%xx` escape is present.
fn normalize_percent_hex(text: &str) -> Cow<'_, str> {
    match normalize_percent_hex_bytes(text.as_bytes()) {
        Some(bytes) => {
            // Only ASCII `a..=f` bytes were replaced with ASCII `A..=F`, so
            // UTF-8 validity and every byte boundary are strictly preserved.
            Cow::Owned(String::from_utf8(bytes).expect("ASCII hex uppercasing preserves UTF-8"))
        }
        None => Cow::Borrowed(text),
    }
}

/// Uppercases `%[0-9a-fA-F]{2}` hex escapes in `bytes`, returning `None` when
/// no lowercase hex escape is present.
fn normalize_percent_hex_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut needs_norm = false;
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'%' && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit()
        {
            if bytes[i + 1].is_ascii_lowercase() || bytes[i + 2].is_ascii_lowercase() {
                needs_norm = true;
                break;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    if !needs_norm {
        return None;
    }
    let mut normalized = bytes.to_vec();
    let mut i = 0;
    while i + 2 < normalized.len() {
        if normalized[i] == b'%'
            && normalized[i + 1].is_ascii_hexdigit()
            && normalized[i + 2].is_ascii_hexdigit()
        {
            normalized[i + 1] = normalized[i + 1].to_ascii_uppercase();
            normalized[i + 2] = normalized[i + 2].to_ascii_uppercase();
            i += 3;
        } else {
            i += 1;
        }
    }
    Some(normalized)
}

/// Returns whether a line is fixed PEM armor rather than secret body.
fn is_armor_line(line: &str) -> bool {
    (line.starts_with("-----BEGIN ") || line.starts_with("-----END ")) && line.ends_with("-----")
}

/// Runs up to [`MAX_PERCENT_DECODE_ROUNDS`] rounds of percent-decoding and
/// checks whether any decoded result matches `ac`.
fn percent_decode_matches_mode(bytes: &[u8], plus_as_space: bool, ac: &AhoCorasick) -> bool {
    let mut current: Cow<'_, [u8]> = Cow::Borrowed(bytes);
    for _ in 0..MAX_PERCENT_DECODE_ROUNDS {
        let Some(decoded) = percent_decode_once(&current, plus_as_space) else {
            return false;
        };
        if ac.is_match(&decoded) {
            return true;
        }
        current = Cow::Owned(decoded);
    }
    false
}

/// Decodes `%XX` (and optionally `+` -> ` `) once, returning `None` if nothing
/// changed.
fn percent_decode_once(bytes: &[u8], plus_as_space: bool) -> Option<Vec<u8>> {
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && hex_value(bytes[i + 1]).is_some()
            && hex_value(bytes[i + 2]).is_some()
        {
            changed = true;
            break;
        }
        if plus_as_space && bytes[i] == b'+' {
            changed = true;
            break;
        }
        i += 1;
    }
    if !changed {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else if plus_as_space && bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes standard or URL-safe base64 after stripping `\r`/`\n` line wraps
/// and trailing `=` padding. Rejects spaces, tabs, mixed alphabets, and
/// non-base64 inputs without allocating.
fn decode_base64_any(payload: &str) -> Option<Vec<u8>> {
    let bytes = payload.as_bytes();
    let mut has_line_wrap = false;
    let mut has_std_only = false;
    let mut has_url_only = false;
    let mut non_ws_len = 0usize;
    for &byte in bytes {
        match byte {
            b'\r' | b'\n' => has_line_wrap = true,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'=' => non_ws_len += 1,
            b'+' | b'/' => {
                has_std_only = true;
                non_ws_len += 1;
            }
            b'-' | b'_' => {
                has_url_only = true;
                non_ws_len += 1;
            }
            _ => return None,
        }
    }
    if non_ws_len == 0 || (has_std_only && has_url_only) {
        return None;
    }
    let cleaned: Cow<'_, str> = if has_line_wrap {
        let mut stripped = String::with_capacity(non_ws_len);
        for &byte in bytes {
            if !matches!(byte, b'\r' | b'\n') {
                stripped.push(char::from(byte));
            }
        }
        Cow::Owned(stripped)
    } else {
        Cow::Borrowed(payload)
    };
    let trimmed = cleaned.trim_end_matches('=');
    let pad_count = cleaned.len() - trimmed.len();
    if trimmed.is_empty() || pad_count > 2 {
        return None;
    }
    if has_url_only {
        BASE64_URL_SAFE_NO_PAD.decode(trimmed).ok()
    } else {
        BASE64_STANDARD_NO_PAD.decode(trimmed).ok()
    }
}

/// Adds one MCP server's credential, address, and configured header values.
pub fn add_connection<'a>(
    builder: &mut SecretSetBuilder,
    credential: Option<&str>,
    url: Option<&str>,
    headers: impl IntoIterator<Item = &'a str>,
) {
    if let Some(credential) = credential {
        builder.add_secret(credential);
    }
    if let Some(url) = url {
        builder.add_secret(url);
    }
    for value in headers {
        builder.add_secret(value);
    }
}

/// Adds the run token and the Vault values one Run holds.
pub fn add_run(builder: &mut SecretSetBuilder, token: Option<&str>, values: &[String]) {
    if let Some(token) = token {
        builder.add_secret(token);
    }
    builder.extend_secrets(values);
}

/// Builds the set covering one Run's token and Vault values.
#[must_use]
pub fn run(token: Option<&str>, values: &[String]) -> SecretSet {
    let mut builder = SecretSet::builder();
    add_run(&mut builder, token, values);
    builder.build()
}

/// Adds non-secret connection metadata for plain-only matching.
pub fn add_plain_connection<'a>(
    builder: &mut SecretSetBuilder,
    values: impl IntoIterator<Item = &'a str>,
) {
    for value in values {
        builder.add_plain_only(value);
    }
}

/// The distinct plain and encoded forms one slice of Vault values produces.
#[cfg(any(test, feature = "test-support"))]
pub fn distinct_forms(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut forms = Vec::new();
    for value in values {
        if value.is_empty() {
            continue;
        }
        if seen.insert(value.clone()) {
            forms.push(value.clone());
        }
        if value.len() >= MIN_SCRUB_BYTES {
            for form in encoded_forms(value)
                .into_iter()
                .chain(percent_forms(value))
                .chain(json_escaped_forms(value))
            {
                if seen.insert(form.clone()) {
                    forms.push(form);
                }
            }
        }
    }
    forms
}

/// The merged byte spans of every secret form of `values` in `text`.
#[cfg(any(test, feature = "test-support"))]
pub fn redaction_spans(text: &str, values: &[String]) -> Vec<(usize, usize)> {
    let mut builder = SecretSet::builder();
    builder.extend_secrets(values);
    builder.build().match_spans(text)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use serde_json::json;

    use super::{REDACTED, SecretSet, percent_encoded};

    #[test]
    fn a_tail_is_measured_against_every_matched_form() {
        use super::distinct_forms;

        let set = SecretSet::single("supersecretvalue");
        assert_eq!(set.partial_suffix_len("value is "), 0);
        assert_eq!(
            set.partial_suffix_len("value is super"),
            5,
            "a tail that could still become the secret is withheld"
        );
        assert_eq!(
            set.partial_suffix_len("value is SUPERS"),
            6,
            "a case-insensitive comparison can only withhold more"
        );
        assert_eq!(
            set.partial_suffix_len("supersecretvalue"),
            0,
            "a complete match is not a proper prefix"
        );

        // Every encoded form is recognised by its own prefix, and a lowercase
        // percent form is recognised through the same case folding.
        let value = "abcdefghijklmnop";
        let set = SecretSet::single(value);
        let forms = distinct_forms(&[value.to_owned()]);
        assert!(forms.len() > 1, "the value has encoded forms");
        for form in &forms {
            let tail = &form[..form.len().saturating_sub(1)];
            assert_eq!(
                set.partial_suffix_len(tail),
                tail.len(),
                "the tail of {form:?} is withheld"
            );
        }
        let percent = super::percent_encoded(value);
        let lower = percent.to_ascii_lowercase();
        assert_eq!(
            set.partial_suffix_len(&lower[..lower.len() - 1]),
            lower.len() - 1,
            "a lowercase percent form is withheld too"
        );
    }

    #[test]
    fn a_leading_partial_is_measured_against_every_matched_form() {
        use super::distinct_forms;

        let set = SecretSet::single("supersecretvalue");
        assert_eq!(set.leading_partial_len("xxxx"), 0);
        assert_eq!(
            set.leading_partial_len("upersecretvalue rest"),
            15,
            "a leading prefix that is a proper suffix of the secret is stripped"
        );
        assert_eq!(
            set.leading_partial_len("secretvalue!"),
            11,
            "a shorter proper suffix is stripped"
        );
        assert_eq!(
            set.leading_partial_len("supersecretvalue"),
            0,
            "a complete match is not a proper suffix"
        );

        let value = "sk/live+secret=1";
        let set = SecretSet::single(value);
        let forms = distinct_forms(&[value.to_owned()]);
        assert!(forms.len() > 1, "the value has encoded forms");
        for form in &forms {
            let head = &form[1..];
            assert!(
                set.leading_partial_len(&format!("{head} trailing")) >= head.len(),
                "the proper suffix of {form:?} must be recognised"
            );
        }
        let lower = super::percent_encoded(value).to_ascii_lowercase();
        let lower_suffix = &lower[1..];
        assert!(
            set.leading_partial_len(&format!("{lower_suffix} trailing")) >= lower_suffix.len(),
            "a lowercase percent-encoded suffix is recognised too"
        );
    }

    #[test]
    fn three_phase_base64_catches_all_offsets_and_alphabets() {
        // Test lengths 6, 7, 8 (covering len % 3 == 0, 1, 2) across all
        // prefix alignments (0, 1, 2) and both standard and URL-safe base64.
        for secret in ["ab/c+d", "tok/en+1", "sk-live/a+b"] {
            let set = SecretSet::single(secret);
            for prefix in [b"" as &[u8], b"a", b"ab", b"user:", b"prefix ", b"012345"] {
                for suffix in [b"" as &[u8], b"z", b"yz", b":tail", b"\xff\xff"] {
                    let mut raw = Vec::new();
                    raw.extend_from_slice(prefix);
                    raw.extend_from_slice(secret.as_bytes());
                    raw.extend_from_slice(suffix);

                    for encoded in [
                        STANDARD.encode(&raw),
                        STANDARD_NO_PAD.encode(&raw),
                        URL_SAFE.encode(&raw),
                        URL_SAFE_NO_PAD.encode(&raw),
                    ] {
                        let text = format!("payload={encoded};");
                        let scrubbed = set.scrub_text(&text);
                        assert!(
                            scrubbed.contains(REDACTED),
                            "missed secret={secret:?} prefix={prefix:?} suffix={suffix:?} encoded={encoded}"
                        );
                        assert!(
                            !scrubbed.contains(&encoded),
                            "left whole encoded payload intact: {scrubbed}"
                        );
                        assert!(
                            set.contains_in_text(&text),
                            "contains_in_text missed embedded base64: {text}"
                        );
                        assert!(
                            set.contains_in_base64(&encoded),
                            "contains_in_base64 missed: {encoded}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn case_insensitive_percent_and_form_plus_scrub_with_exact_spans() {
        let secret = "sk/live+a b?c=1";
        let set = SecretSet::single(secret);

        let upper = percent_encoded(secret);
        let lower = upper.to_ascii_lowercase();
        let mixed = upper.replacen("%2F", "%2f", 1).replacen("%2B", "%2b", 1);
        let form_lower = lower.replace("%20", "+");

        for encoded in [&upper, &lower, &mixed, &form_lower] {
            let text = format!("prefix {encoded} suffix");
            assert_eq!(
                set.scrub_text(&text),
                "prefix [redacted] suffix",
                "failed for {encoded}"
            );
            assert!(set.contains_in_text(&text), "missed {encoded}");
        }

        // Multibyte UTF-8 surrounding lowercase `%xx` preserves char boundaries.
        let utf8 = format!("前缀{lower}后缀");
        assert_eq!(set.scrub_text(&utf8), "前缀[redacted]后缀");

        // Partial encoding (encodeURI leaves `/`, `?`, `=` unencoded) and
        // double-encoding are detected by `contains_in_text` and
        // `contains_unredacted_in_text`.
        let partial = "url=sk/live+a%20b?c=1";
        assert!(set.contains_in_text(partial));
        let double = upper.replace('%', "%25");
        assert!(set.contains_in_text(&double));
        assert!(set.contains_unredacted_in_text(&set.scrub_text(&double)));
    }

    #[test]
    fn json_escaped_forms_are_scrubbed_from_plain_text() {
        let secret = r#"sk"live\key/123"#;
        let set = SecretSet::single(secret);

        let raw_json = serde_json::to_string(&json!({"k": secret})).unwrap();
        let scrubbed = set.scrub_text(&raw_json);
        assert_eq!(scrubbed, r#"{"k":"[redacted]"}"#);

        let slash_escaped = raw_json.replace('/', r"\/");
        let scrubbed_slash = set.scrub_text(&slash_escaped);
        assert_eq!(scrubbed_slash, r#"{"k":"[redacted]"}"#);

        // Control characters such as `\t` are JSON-escaped too.
        let tab_secret = "sk-tab\tsecret";
        let tab_set = SecretSet::single(tab_secret);
        let tab_json = serde_json::to_string(&json!({"k": tab_secret})).unwrap();
        assert_eq!(tab_set.scrub_text(&tab_json), r#"{"k":"[redacted]"}"#);
    }

    #[test]
    fn short_secrets_and_redacted_substrings_do_not_nest_or_false_positive() {
        let mut builder = SecretSet::builder();
        builder
            .add_secret("act")
            .add_secret("red")
            .add_secret("redacted")
            .add_secret("sk-live-secret-99");
        let set = builder.build();

        assert_eq!(
            set.scrub_text("act red redacted"),
            "[redacted] [redacted] [redacted]"
        );
        let scrubbed = set.scrub_text("value sk-live-secret-99 and act");
        assert_eq!(scrubbed, "value [redacted] and [redacted]");
        assert!(
            !set.contains_unredacted_in_text(&scrubbed),
            "inserted [redacted] markers must not trigger false positives"
        );
        // Short secret `< MIN_SCRUB_BYTES` is NOT scrubbed in base64 prose and
        // does not match free-text `contains_in_base64`, but IS caught in
        // explicit binary wire-base64 fields (`Audio.data`, `Resource.blob`).
        let short_b64 = STANDARD.encode("act");
        assert_eq!(
            set.scrub_text(&format!("word {short_b64}")),
            format!("word {short_b64}")
        );
        assert!(!set.contains_in_base64(&short_b64));
        assert!(set.contains_in_wire_base64(&short_b64));
        // Short secret does not false-positive on percent-decoding ordinary URLs.
        assert!(!set.contains_in_text("https://example.com/%61ct"));
    }

    #[test]
    fn redacted_marker_inside_secret_is_not_blinded() {
        let target = "tok-[redacted]-99";
        let partial = "tok-[redacted]-%39%39";

        // Alone: `matches_redacted == false`, checked unsplit.
        let alone = SecretSet::single(target);
        assert!(alone.contains_unredacted_in_text(partial));
        assert_eq!(alone.scrub_text(&format!("k={target}")), "k=[redacted]");
        assert!(!alone.contains_unredacted_in_text("k=[redacted]"));

        // Alongside a short secret `"act"` that matches `[redacted]`:
        // `long_matches_redacted == false`, so `long_ac` still checks unsplit.
        let mut builder = SecretSet::builder();
        builder.add_secret("act").add_secret(target);
        let combined = builder.build();
        assert!(combined.contains_unredacted_in_text(partial));
        assert!(combined.contains_unredacted_in_text(target));
        let clean = combined.scrub_text("ok act");
        assert_eq!(clean, "ok [redacted]");
        assert!(!combined.contains_unredacted_in_text(&clean));
    }

    #[test]
    fn base64_wrapped_percent_encoded_secrets_are_detected_in_bytes_and_base64() {
        let token = "4gp4FDdkkcjxhgZVwOKGh6Q6mO11PmZ-H7AcyOaHax0";
        let secret = "sk/live+a b?c=1";
        let mut builder = SecretSet::builder();
        builder.add_secret(token).add_secret(secret);
        let set = builder.build();

        let full_hex_token: String = token.bytes().map(|b| format!("%{b:02x}")).collect();
        let partial_secret = "url=sk/live+a%20b?c=1";
        let form_plus_secret = "sk/live%2Ba+b?c=1";

        for wrapped in [full_hex_token.as_str(), partial_secret, form_plus_secret] {
            assert!(
                set.contains_in_bytes(wrapped.as_bytes()),
                "contains_in_bytes missed {wrapped}"
            );
            let b64 = STANDARD.encode(wrapped);
            assert!(
                set.contains_in_base64(&b64),
                "contains_in_base64 missed base64({wrapped})"
            );
            assert!(
                set.contains_in_wire_base64(&b64),
                "contains_in_wire_base64 missed base64({wrapped})"
            );
        }
    }

    #[test]
    fn short_secrets_do_not_false_positive_on_prose_or_schema_keywords_in_base64() {
        let mut builder = SecretSet::builder();
        builder.add_secret("r").add_secret("+").add_secret("*");
        let set = builder.build();

        // Ordinary JSON schema keywords and English prose must never falsely
        // match 1-byte secrets through base64 decoding (e.g. `"type"` decodes
        // to `[0xb7, 0x2a, 0x5e]` containing `'*'`, and `"helloworld"` decodes
        // to bytes containing `'+'`).
        for benign in [
            "object",
            "boolean",
            "type",
            "additionalProperties",
            "hello world",
        ] {
            assert!(
                !set.contains_in_base64(benign),
                "false positive on {benign:?} in contains_in_base64"
            );
        }
        // When `"r"` is not literally present in the string, post-scrub
        // residual checks also stay clean (no base64 false positive).
        let punct = {
            let mut b = SecretSet::builder();
            b.add_secret("+").add_secret("*");
            b.build()
        };
        for benign in [
            "object",
            "boolean",
            "type",
            "additionalProperties",
            "hello world",
        ] {
            assert!(
                !punct.contains_unredacted_in_text(benign),
                "false positive on {benign:?} in contains_unredacted_in_text"
            );
        }

        // Spaces, tabs, and mixed standard/URL-safe alphabets are rejected by
        // `decode_base64_any` without decoding.
        let long_set = SecretSet::single("mcp-secret-token");
        let b64 = STANDARD.encode("mcp-secret-token");
        let spaced = format!("{} {}", &b64[..8], &b64[8..]);
        let tabbed = format!("{}\t{}", &b64[..8], &b64[8..]);
        assert!(!long_set.contains_in_base64(&spaced));
        assert!(!long_set.contains_in_base64(&tabbed));
        assert!(super::decode_base64_any("ab+c-d==").is_none());
    }

    #[test]
    fn line_wrapped_and_url_safe_base64_are_detected() {
        let secret = "mcp-secret-token";
        let set = SecretSet::single(secret);

        let b64 = STANDARD.encode(format!("prefix {secret}"));
        let wrapped = format!("{}\r\n{}\n", &b64[..8], &b64[8..]);
        assert!(set.contains_in_base64(&wrapped));
        assert!(set.contains_in_base64(&URL_SAFE_NO_PAD.encode(format!("x:{secret}"))));
        assert!(!set.contains_in_base64("not base64!"));
        assert!(!set.contains_in_base64("===="));
    }

    #[test]
    fn json_scrubbing_handles_strings_keys_and_scalars() {
        let mut builder = SecretSet::builder();
        builder.add_secret("sk-secret-value").add_secret("1234");
        let set = builder.build();

        let value = json!({
            "key-sk-secret-value": {
                "plain": "use sk-secret-value",
                "pin": 1234,
                "count": 42,
                "flag": true,
            }
        });
        let scrubbed = set.scrub_json(value);
        assert_eq!(
            scrubbed,
            json!({
                "key-[redacted]": {
                    "plain": "use [redacted]",
                    "pin": "[redacted]",
                    "count": 42,
                    "flag": true,
                }
            })
        );
        assert!(!set.contains_unredacted_in_json(&scrubbed));
    }

    #[test]
    fn hundreds_of_secrets_over_multi_mib_payload_scrubs_rapidly() {
        let mut builder = SecretSet::builder();
        let secrets: Vec<String> = (0..500)
            .map(|i| format!("sk-live-secret-{i:04}-a/b+c"))
            .collect();
        builder.extend_secrets(&secrets);
        let set = builder.build();

        // Build a ~4.4 MiB payload with embedded plain, base64, and lowercase `%xx` secrets.
        let mut payload = "ordinary output line without secrets\n".repeat(120_000);
        payload.push_str(&secrets[0]);
        payload.push('\n');
        payload.push_str(&STANDARD.encode(format!("user:{}", secrets[250])));
        payload.push('\n');
        payload.push_str(&percent_encoded(&secrets[499]).to_ascii_lowercase());
        assert!(payload.len() > 4 * 1024 * 1024);

        let started = std::time::Instant::now();
        let scrubbed = set.scrub_text(&payload);
        let elapsed = started.elapsed();

        assert!(!scrubbed.contains(&secrets[0]));
        assert!(!scrubbed.contains(&secrets[250]));
        assert!(!scrubbed.contains(&secrets[499]));
        assert_eq!(scrubbed.matches(REDACTED).count(), 3);
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "500 secrets over 4 MiB took {elapsed:?}"
        );
    }

    #[test]
    fn plain_only_metadata_matches_literally_without_expanding_encoded_forms() {
        let mut builder = SecretSet::builder();
        builder.add_plain_only("https://internal.example:8443/mcp");
        let set = builder.build();

        assert_eq!(
            set.scrub_text("endpoint https://internal.example:8443/mcp failed"),
            "endpoint [redacted] failed"
        );
        let b64 = STANDARD.encode("https://internal.example:8443/mcp");
        assert_eq!(
            set.scrub_text(&format!("literal {b64}")),
            format!("literal {b64}"),
            "plain-only metadata does not expand into base64 patterns"
        );
    }

    #[test]
    fn arbitrary_percent_encoded_alphanumeric_secret_is_detected_by_residual_check() {
        let token = "4gp4FDdkkcjxhgZVwOKGh6Q6mO11PmZ-H7AcyOaHax0";
        let set = SecretSet::single(token);
        let fully_hex_encoded: String = token.bytes().map(|byte| format!("%{byte:02x}")).collect();
        let html = format!("<h1>{fully_hex_encoded}</h1>");
        let scrubbed = set.scrub_text(&html);
        assert!(set.contains_unredacted_in_text(&scrubbed));
    }

    #[test]
    fn a_multiline_secret_scrubs_each_body_line_and_both_newline_forms() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
                   b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB\n\
                   AAAzF2NvbnRlbnQtdGhhdC1pcy1zZWNyZXQtYm9keS1saW5l\n\
                   -----END OPENSSH PRIVATE KEY-----";
        let mut builder = SecretSet::builder();
        builder.add_secret(key);
        let set = builder.build();

        // `head`, `tail`, and a line range print only body lines.
        let body = "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB";
        assert!(
            !set.scrub_text(&format!("prefix {body} suffix"))
                .contains(body)
        );
        let trimmed = "  AAAzF2NvbnRlbnQtdGhhdC1pcy1zZWNyZXQtYm9keS1saW5l  ";
        assert!(!set.scrub_text(trimmed).contains(trimmed.trim()));
        // The CRLF form of the whole key is the same secret.
        let crlf = key.replace('\n', "\r\n");
        assert!(
            !set.scrub_text(&format!("key {crlf} done"))
                .contains("b3BlbnNzaC1rZXktdjE")
        );
    }
}

#[cfg(test)]
mod proptests {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{REDACTED, SecretSet, percent_encoded};

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 96,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_002a),
            ..ProptestConfig::default()
        }
    }

    /// Secrets of at least `MIN_SCRUB_BYTES` (6) bytes containing printable
    /// ASCII, spaces, punctuation, quotes, and slashes to exercise plain,
    /// base64, percent, and JSON-escaped forms.
    fn long_secret() -> impl Strategy<Value = String> {
        "[a-zA-Z0-9_:/+= ?&\"\\\\-]{8,36}".prop_filter("avoid literal marker substring", |s| {
            !REDACTED.contains(s.as_str())
        })
    }

    fn benign_padding() -> impl Strategy<Value = String> {
        "[0-9a-zA-Z .,_-]{0,16}"
    }

    /// Re-cases each `%XX` escape using bits from `mask`.
    fn mix_percent_case(encoded: &str, mask: u64) -> String {
        let bytes = encoded.as_bytes();
        let mut out = String::with_capacity(encoded.len());
        let mut i = 0;
        let mut bit = 0_u32;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                out.push('%');
                let lower = ((mask >> (bit % 64)) & 1) == 1;
                bit += 1;
                let h1 = char::from(bytes[i + 1]);
                let h2 = char::from(bytes[i + 2]);
                if lower {
                    out.push(h1.to_ascii_lowercase());
                    out.push(h2.to_ascii_lowercase());
                } else {
                    out.push(h1.to_ascii_uppercase());
                    out.push(h2.to_ascii_uppercase());
                }
                i += 3;
            } else {
                out.push(char::from(bytes[i]));
                i += 1;
            }
        }
        out
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn multi_encoding_secrets_never_leak_through_scrub_or_detect(
            secret in long_secret(),
            prefix in benign_padding(),
            suffix in benign_padding(),
            align in prop::collection::vec(b'a'..=b'z', 0..=2),
            case_mask in any::<u64>(),
        ) {
            let set = SecretSet::single(&secret);

            // 1. Plain form.
            let plain_hay = format!("{prefix}{secret}{suffix}");
            prop_assert!(set.contains_in_text(&plain_hay));
            let scrubbed_plain = set.scrub_text(&plain_hay);
            prop_assert!(!scrubbed_plain.contains(&secret));
            prop_assert!(!set.contains_unredacted_in_text(&scrubbed_plain));

            // 2. Standard and URL-safe base64 across all 3 byte alignments (0, 1, 2).
            let mut framed = align;
            framed.extend_from_slice(secret.as_bytes());
            framed.extend_from_slice(b"!!");
            for encoded in [
                STANDARD.encode(&framed),
                STANDARD_NO_PAD.encode(&framed),
                URL_SAFE.encode(&framed),
                URL_SAFE_NO_PAD.encode(&framed),
            ] {
                let hay = format!("{prefix}{encoded}{suffix}");
                prop_assert!(set.contains_in_text(&hay), "missed base64 form: {}", encoded);
                let scrubbed = set.scrub_text(&hay);
                prop_assert!(scrubbed.contains(REDACTED));
                prop_assert!(!set.contains_unredacted_in_text(&scrubbed));
            }

            // 3. Mixed-case RFC 3986 percent-encoding.
            let pct = mix_percent_case(&percent_encoded(&secret), case_mask);
            let pct_hay = format!("{prefix}{pct}{suffix}");
            prop_assert!(set.contains_in_text(&pct_hay), "missed mixed-case pct: {}", pct);
            let scrubbed_pct = set.scrub_text(&pct_hay);
            prop_assert!(!scrubbed_pct.contains(&pct));
            prop_assert!(!set.contains_unredacted_in_text(&scrubbed_pct));

            // 4. JSON-escaped representation inside a JSON string.
            let json_encoded = serde_json::to_string(&secret).unwrap();
            let inner = &json_encoded[1..json_encoded.len() - 1];
            let json_hay = format!("{{\"k\":\"{prefix}{inner}{suffix}\"}}");
            prop_assert!(set.contains_in_text(&json_hay));
            let scrubbed_json = set.scrub_text(&json_hay);
            prop_assert!(!scrubbed_json.contains(inner));
            prop_assert!(!set.contains_unredacted_in_text(&scrubbed_json));
        }

        #[test]
        fn multiline_pem_body_lines_are_scrubbed_individually_and_across_crlf(
            line1 in "[A-Za-z0-9+/]{12,32}",
            line2 in "[A-Za-z0-9+/]{12,32}",
            use_crlf in any::<bool>(),
        ) {
            let nl = if use_crlf { "\r\n" } else { "\n" };
            let pem = format!(
                "-----BEGIN PRIVATE KEY-----{nl}{line1}{nl}{line2}{nl}-----END PRIVATE KEY-----"
            );
            let set = SecretSet::single(&pem);
            for fragment in [line1.as_str(), line2.as_str(), pem.as_str()] {
                let scrubbed = set.scrub_text(&format!("out: {fragment} end"));
                prop_assert!(!scrubbed.contains(&line1));
                prop_assert!(!scrubbed.contains(&line2));
                prop_assert!(!set.contains_unredacted_in_text(&scrubbed));
            }
        }

        #[test]
        fn chunked_streaming_with_partial_suffix_never_emits_secret(
            secret in "[A-Za-z0-9_/-]{8,24}"
                .prop_filter("avoid literal marker substring", |s| !REDACTED.contains(s.as_str())),
            prefix in "[a-z0-9 ]{0,12}",
            suffix in "[a-z0-9 ]{0,12}",
            chunk_sizes in prop::collection::vec(1_usize..=7, 1..=32),
        ) {
            let set = SecretSet::single(&secret);
            // Non-prefix sentinel text must not be over-withheld.
            prop_assert_eq!(set.partial_suffix_len("!!!"), 0);
            let stream = format!("{prefix}{secret}{suffix}");
            let mut pending = String::new();
            let mut emitted = String::new();
            let mut pos = 0;
            let mut idx = 0;
            while pos < stream.len() {
                let step = chunk_sizes[idx % chunk_sizes.len()];
                idx += 1;
                let end = (pos + step).min(stream.len());
                pending.push_str(&stream[pos..end]);
                pos = end;

                // Mirror managed session streaming (`PrefixScrubber::scrub_prefix`):
                // match against the FULL pending buffer, never cut a match crossing
                // `safe_end`, and emit only complete matches + plain prefix before it.
                let hold = set.partial_suffix_len(&pending);
                let safe_end = pending.len().saturating_sub(hold);
                if safe_end > 0 {
                    let spans = set.match_spans(&pending);
                    let mut cursor = 0;
                    let mut stop = safe_end;
                    for (start, end) in spans {
                        if start >= stop {
                            break;
                        }
                        if end > safe_end {
                            stop = start;
                            break;
                        }
                        emitted.push_str(&pending[cursor..start]);
                        emitted.push_str(REDACTED);
                        cursor = end;
                    }
                    if cursor < stop {
                        emitted.push_str(&pending[cursor..stop]);
                        cursor = stop;
                    }
                    pending.drain(..cursor);
                }
            }
            if !pending.is_empty() {
                emitted.push_str(&set.scrub_text(&pending));
            }
            prop_assert!(!emitted.contains(&secret), "secret leaked across chunks: {:?}", emitted);
            prop_assert!(!set.contains_unredacted_in_text(&emitted));
        }

        #[test]
        fn scrub_text_never_nests_redacted_marker(
            short in prop::sample::select(vec!["a", "red", "act", "redacted", "[redacted]"]),
            text in "[a-z ]{0,48}",
        ) {
            let set = SecretSet::single(short);
            let once = set.scrub_text(&text);
            prop_assert!(
                once.len() <= text.len().saturating_mul(REDACTED.len()).saturating_add(REDACTED.len()),
                "unexpected expansion: {:?}",
                once
            );
            // Single-pass replacement never re-scans inserted `[redacted]` markers.
            prop_assert!(!once.contains("[[redacted]"));
            prop_assert!(!once.contains("[redacted]]"));
            for part in once.split(REDACTED) {
                prop_assert!(
                    !part.contains(short),
                    "unredacted {:?} remained in {:?} (output {:?})",
                    short,
                    part,
                    once
                );
            }
        }
    }
}
