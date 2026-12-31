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
use std::ops::Range;

use crate::vault::MIN_SCRUB_BYTES;
use crate::vault::SecretString;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};
use serde_json::Value;
use zeroize::Zeroizing;

/// The constant marker replacing every matched secret span.
pub const REDACTED: &str = "[redacted]";

/// The shortest token after an auth scheme word that still counts as a secret.
const MIN_SCHEME_TOKEN: usize = 8;

/// The shortest run after a vendor key prefix (`sk-`, `glpat-`, `github_pat_`)
/// that still counts as a key.
const MIN_VENDOR_KEY: usize = 20;

/// The shortest alphanumeric run after a GitHub classic/app token prefix
/// (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`) that still counts as a key.
const MIN_GITHUB_TOKEN: usize = 30;

/// The shortest Slack token after its `xox?-` prefix.
const MIN_SLACK_TOKEN: usize = 20;

/// The shortest Google API key body after its `AIza` prefix.
const MIN_GOOGLE_API_KEY: usize = 30;

/// High-confidence vendor secret prefixes recognized by the API-key and
/// partial-token scrubbers in this module.
pub const VENDOR_KEY_PREFIXES: &[&str] = &[
    "sk-",
    "glpat-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxa-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "AIza",
    "AKIA",
];

/// Additional credential-shaped prefixes (publishable/restricted keys, vendor
/// tokens, AWS temporary keys, and JWT headers) excluded from sensitive-term
/// extraction such as voice dictation hotwords without relaxing full-text
/// redaction thresholds.
const EXTRA_CREDENTIAL_PREFIXES: &[&str] =
    &["pk-", "rk-", "hf_", "shpat_", "dop_v1_", "ASIA", "eyJ"];

/// Returns whether `term` starts with any known vendor key or credential
/// prefix (matched case-insensitively).
#[must_use]
pub fn has_credential_prefix(term: &str) -> bool {
    VENDOR_KEY_PREFIXES
        .iter()
        .chain(EXTRA_CREDENTIAL_PREFIXES.iter())
        .any(|prefix| {
            term.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        })
}

/// The longest URL userinfo one scan follows before giving up.
const MAX_USERINFO: usize = 512;

/// Maximum rounds of percent-decoding performed when checking for double- or
/// partially-encoded secrets in text.
const MAX_PERCENT_DECODE_ROUNDS: usize = 2;

/// Builder for a compiled [`SecretSet`].
#[derive(Default)]
pub struct SecretSetBuilder {
    /// Secrets receiving full treatment (plain + encoded forms when
    /// `len >= MIN_SCRUB_BYTES`).
    secrets: Vec<SecretString>,
    /// Non-secret connection metadata receiving plain-only matching.
    plain_only: Vec<SecretString>,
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
        self.secrets.push(SecretString::from(value));
        if !value.contains(['\n', '\r']) {
            return self;
        }
        let normalized = SecretString::new(value.replace("\r\n", "\n").replace('\r', "\n"));
        if normalized.as_str() != value {
            self.secrets.push(normalized.clone());
        }
        for line in normalized.as_str().split('\n') {
            let line = line.trim();
            if line.len() >= MIN_SCRUB_BYTES && !is_armor_line(line) {
                self.secrets.push(SecretString::from(line));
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
            self.plain_only.push(SecretString::from(value));
        }
        self
    }

    /// Compiles the collected secrets into an immutable [`SecretSet`].
    ///
    /// The default set holds only the Aho-Corasick automatons: it matches,
    /// scrubs, and detects secrets, but carries no streaming prefix/suffix
    /// index and no plaintext tail buffers. The high-confidence vendor
    /// secret-token fallback applies in every build mode, including an empty
    /// set. A caller that answers a managed session's output while it is still
    /// being written asks for [`Self::build_streaming`] instead.
    pub fn build(self) -> SecretSet {
        self.build_inner(false)
    }

    /// Compiles the collected secrets with the streaming prefix/suffix index.
    ///
    /// Only the managed-session window (`ProcessSessions::windowed`) reads a
    /// session's output through [`SecretSet::partial_suffix_len`],
    /// [`SecretSet::leading_partial_len`], and
    /// [`SecretSet::needs_more_post_gap`], so only that scope needs the extra
    /// index and its zeroizing pattern-tail copies. Everything else builds
    /// with [`Self::build`] and never allocates them.
    pub fn build_streaming(self) -> SecretSet {
        self.build_inner(true)
    }

    /// Compiles the collected secrets, optionally with the streaming index.
    fn build_inner(self, streaming: bool) -> SecretSet {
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

        let mut push_text = |pattern: SecretString, is_long: bool| {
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
                for form in encoded_forms(value.as_str()) {
                    push_text(form, true);
                }
                for pct in percent_forms(value.as_str()) {
                    if pct.contains('%') && percent_seen.insert(pct.clone()) {
                        percent_patterns.push(pct.clone());
                    }
                    push_text(pct, true);
                }
                for escaped in json_escaped_forms(value.as_str()) {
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

        let streaming = streaming.then(|| StreamingIndex {
            prefixes: PatternPrefixes::new(&text_patterns),
            suffixes: PatternSuffixes::new(&text_patterns),
        });
        SecretSet {
            text_ac,
            percent_ac,
            long_matcher,
            matches_redacted,
            long_matches_redacted,
            has_long_space,
            streaming,
        }
    }
}

/// The proper-prefix and proper-suffix indexes a streaming set carries.
///
/// They are compiled only by [`SecretSetBuilder::build_streaming`], for the
/// managed-session streaming path. A set built by [`SecretSetBuilder::build`]
/// carries none: it holds no zeroizing plaintext pattern tails and spends no
/// time hashing every proper prefix and suffix of every pattern.
struct StreamingIndex {
    /// The proper prefixes of every pattern, for a tail that may still grow
    /// into a match.
    prefixes: PatternPrefixes,
    /// The proper suffixes of every pattern, for a leading prefix immediately
    /// after evicted output that may complete a dropped secret.
    suffixes: PatternSuffixes,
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
    fn new(patterns: &[SecretString]) -> Self {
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
    tails: Vec<Zeroizing<Vec<u8>>>,
    /// The longest proper suffix, in bytes.
    longest: usize,
}

impl PatternSuffixes {
    /// Builds the suffix index for every pattern a set matches.
    ///
    /// Indexes both exact and ASCII-uppercased forms (matching [`PatternPrefixes`])
    /// so lowercase `%xx` percent-encoded suffixes are caught as well.
    fn new(patterns: &[SecretString]) -> Self {
        let mut suffixes = Self::default();
        for pattern in patterns {
            let bytes = pattern.as_bytes();
            if bytes.len() <= 1 {
                continue;
            }
            suffixes.longest = suffixes.longest.max(bytes.len() - 1);
            suffixes.tails.push(Zeroizing::new(bytes[1..].to_vec()));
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
/// and byte check in that scope. An empty set skips Aho-Corasick matching
/// while still applying the high-confidence vendor secret-token fallback on
/// text, JSON, and streaming suffix checks. A set built by
/// [`SecretSetBuilder::build`] holds only the automatons; a set built by
/// [`SecretSetBuilder::build_streaming`] additionally carries the streaming
/// prefix/suffix index.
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
    /// The streaming indexes, present only on a set built with
    /// [`SecretSetBuilder::build_streaming`].
    streaming: Option<StreamingIndex>,
}

impl Default for SecretSet {
    fn default() -> Self {
        Self::empty()
    }
}

impl SecretSet {
    /// Returns a set with no explicitly registered secrets.
    ///
    /// Text, JSON, and streaming checks still apply the high-confidence vendor
    /// secret-token fallback (`sk-`, `ghp_`, `xox*-`, `AIza`, `AKIA`, `glpat-`).
    pub fn empty() -> Self {
        Self {
            text_ac: None,
            percent_ac: None,
            long_matcher: LongMatcher::None,
            matches_redacted: false,
            long_matches_redacted: false,
            has_long_space: false,
            streaming: None,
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

    /// Returns whether this set carries the streaming prefix/suffix index.
    pub fn is_streaming(&self) -> bool {
        self.streaming.is_some()
    }

    /// Replaces every matched secret form and high-confidence vendor secret
    /// token in `text` with `[redacted]` in one pass over the original text.
    ///
    /// Overlapping and touching matches merge into one marker, and inserted
    /// `[redacted]` markers are never scanned again, so short secrets spelled
    /// inside `[redacted]` (such as `"act"` or `"red"`) cannot cause nesting
    /// or unbounded growth.
    pub fn scrub_text(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let spans = self.match_spans(text);
        replace_spans(text, spans)
    }

    /// Scrubs every string, object key, and scalar (`Number`, `Bool`, `Null`)
    /// in a decoded JSON value using this precompiled set and the fallback
    /// high-confidence vendor secret-token scanner.
    ///
    /// A scalar keeps its type when its textual representation carries no
    /// secret; otherwise it becomes `Value::String("[redacted]")`.
    pub fn scrub_json(&self, value: Value) -> Value {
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
            Value::Number(number) if !self.is_empty() => {
                self.scrub_scalar(&number.to_string(), Value::Number(number))
            }
            Value::Bool(flag) if !self.is_empty() => {
                self.scrub_scalar(&flag.to_string(), Value::Bool(flag))
            }
            Value::Null if !self.is_empty() => self.scrub_scalar("null", Value::Null),
            other => other,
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
    /// encoded form, case-insensitive `%xx` form, percent-decoded form
    /// (covering partial encodings such as `encodeURI` and double-encoding),
    /// or any high-confidence vendor secret token.
    pub fn contains_in_text(&self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        if let Some(text_ac) = &self.text_ac {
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
        }
        has_api_key(text)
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
    /// secret in text or base64 form, or a high-confidence vendor secret token.
    pub fn contains_in_json(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.contains_in_text(text) || self.contains_in_base64(text),
            Value::Array(items) => items.iter().any(|item| self.contains_in_json(item)),
            Value::Object(entries) => entries.iter().any(|(key, entry)| {
                self.contains_in_text(key)
                    || self.contains_in_base64(key)
                    || self.contains_in_json(entry)
            }),
            Value::Number(number) if !self.is_empty() => self.contains_in_text(&number.to_string()),
            Value::Bool(flag) if !self.is_empty() => self.contains_in_text(&flag.to_string()),
            Value::Null if !self.is_empty() => self.contains_in_text("null"),
            Value::Number(_) | Value::Bool(_) | Value::Null => false,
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
    /// Checks both explicitly registered secrets and high-confidence vendor
    /// secret tokens. When no secret in this set matches the literal
    /// `[redacted]` marker, checks the unsplit string directly (catching
    /// secrets that themselves contain `[redacted]`). Only when a secret
    /// matches `[redacted]` (such as `"act"` or `"redacted"`) does it split on
    /// `[redacted]` to avoid false positives on inserted markers, while still
    /// checking `long_ac` unsplit whenever long secrets do not themselves match
    /// `[redacted]`.
    pub fn contains_unredacted_in_text(&self, scrubbed: &str) -> bool {
        if scrubbed.is_empty() {
            return false;
        }
        if has_api_key(scrubbed) {
            return true;
        }
        if self.is_empty() {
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
        match scrubbed {
            Value::String(text) => self.contains_unredacted_in_text(text),
            Value::Array(items) => items
                .iter()
                .any(|item| self.contains_unredacted_in_json(item)),
            Value::Object(entries) => entries.iter().any(|(key, entry)| {
                self.contains_unredacted_in_text(key) || self.contains_unredacted_in_json(entry)
            }),
            Value::Number(number) if !self.is_empty() => self.contains_in_text(&number.to_string()),
            Value::Bool(flag) if !self.is_empty() => self.contains_in_text(&flag.to_string()),
            Value::Null if !self.is_empty() => self.contains_in_text("null"),
            Value::Number(_) | Value::Bool(_) | Value::Null => false,
        }
    }

    /// Returns the longest suffix of `text` that could still become a match.
    ///
    /// A managed session answers output while it is still being written, so a
    /// caller that withholds this many trailing bytes never answers the start
    /// of a secret before the rest of it arrives. The answer covers every form
    /// this set matches as well as any partial or still-growing high-confidence
    /// vendor secret token, and a case-insensitive comparison can only make the
    /// answer longer, never shorter.
    ///
    /// A non-empty set built without [`SecretSetBuilder::build_streaming`]
    /// cannot know which tail could still grow into a pattern, so it withholds
    /// the whole text: a caller then answers nothing until the output closes,
    /// never a partial secret. The high-confidence vendor secret-token
    /// fallback applies at every build mode, including an empty or
    /// non-streaming set.
    pub fn partial_suffix_len(&self, text: &str) -> usize {
        let patterns = match &self.streaming {
            Some(streaming) => streaming.prefixes.suffix_len(text),
            None if self.is_empty() => 0,
            None => text.len(),
        };
        patterns.max(secret_token_partial_suffix_len(text))
    }

    /// Returns the longest prefix of `text` that is a non-empty proper suffix
    /// of any pattern this set matches, on a UTF-8 character boundary.
    ///
    /// When earlier output was dropped (`lost_bytes > 0`), stripping this
    /// leading prefix ensures the trailing `L - 1` bytes of a cut secret are
    /// never emitted in plaintext.
    ///
    /// A non-empty set built without [`SecretSetBuilder::build_streaming`]
    /// cannot know which leading bytes could complete a dropped secret, so it
    /// strips the whole text rather than risk answering a partial secret.
    pub fn leading_partial_len(&self, text: &str) -> usize {
        match &self.streaming {
            Some(streaming) => streaming.suffixes.prefix_len(text),
            None if self.is_empty() => 0,
            None => text.len(),
        }
    }

    /// Returns whether a streaming window immediately after an eviction gap
    /// (`lost_bytes > 0`) still needs more bytes before resolving its leading
    /// partial suffix.
    ///
    /// Returns `false` immediately when no secrets are configured or when `text`
    /// cannot be extended into a proper suffix (or into a full match straddling
    /// one), so ordinary short output after a gap answers without stalling.
    ///
    /// A non-empty set built without [`SecretSetBuilder::build_streaming`]
    /// cannot resolve the question, so it reports that more bytes are needed
    /// and holds the output instead of answering a partial secret.
    pub fn needs_more_post_gap(&self, text: &str) -> bool {
        let Some(streaming) = &self.streaming else {
            return !self.is_empty();
        };
        if streaming.suffixes.longest == 0 {
            return false;
        }
        let mut rest = text;
        loop {
            if rest.is_empty() || streaming.suffixes.is_proper_prefix_of_any(rest) {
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
        let mut spans = if let Some(text_ac) = &self.text_ac {
            let primary = ac_spans(text_ac, text.as_bytes());
            if let Some(percent_ac) = &self.percent_ac
                && let Cow::Owned(normalized) = normalize_percent_hex(text)
            {
                let secondary = ac_spans(percent_ac, normalized.as_bytes());
                if !secondary.is_empty() {
                    merge_span_lists(&primary, &secondary)
                } else {
                    primary
                }
            } else {
                primary
            }
        } else {
            Vec::new()
        };
        let fallback = secret_token_spans(text);
        if !fallback.is_empty() {
            spans = if spans.is_empty() {
                fallback
            } else {
                merge_span_lists(&spans, &fallback)
            };
        }
        spans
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
fn build_ac(patterns: &[SecretString]) -> AhoCorasick {
    AhoCorasickBuilder::new()
        .match_kind(MatchKind::Standard)
        .build(patterns.iter().map(SecretString::as_bytes))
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
fn encoded_forms(value: &str) -> Vec<SecretString> {
    let bytes = value.as_bytes();
    let mut forms = Vec::with_capacity(10);
    forms.push(SecretString::from(BASE64_STANDARD.encode(bytes)));
    forms.push(SecretString::from(BASE64_STANDARD_NO_PAD.encode(bytes)));
    forms.push(SecretString::from(BASE64_URL_SAFE.encode(bytes)));
    forms.push(SecretString::from(BASE64_URL_SAFE_NO_PAD.encode(bytes)));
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
) -> SecretString {
    debug_assert!(secret.len() >= MIN_SCRUB_BYTES);
    debug_assert!(offset < 3);
    let mut buf = Zeroizing::new(Vec::with_capacity(offset + secret.len()));
    buf.resize(offset, 0);
    buf.extend_from_slice(secret);
    let encoded = Zeroizing::new(engine.encode(&buf));
    let start = (offset * 8).div_ceil(6);
    let end = ((offset + secret.len()) * 8) / 6;
    SecretString::from(&encoded[start..end])
}

/// Returns the percent-encoded forms a URL or form payload may carry `value` in:
/// RFC 3986 uppercase `%XX` and (when `value` contains spaces) the form-encoded
/// space-as-`+` variant.
fn percent_forms(value: &str) -> Vec<SecretString> {
    let rfc = percent_encoded_secret(value);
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
    percent_encoded_secret(value).as_str().to_owned()
}

fn percent_encoded_secret(value: &str) -> SecretString {
    percent_encode_with(value, false)
}

fn form_percent_encoded(value: &str) -> SecretString {
    percent_encode_with(value, true)
}

fn percent_encode_with(value: &str, space_as_plus: bool) -> SecretString {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    if value.bytes().all(unchanged) {
        return SecretString::from(value);
    }
    let mut encoded = Zeroizing::new(String::with_capacity(value.len() * 3));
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
    SecretString::from(encoded)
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
fn json_escaped_forms(value: &str) -> Vec<SecretString> {
    if !value
        .bytes()
        .any(|b| b < 0x20 || matches!(b, b'"' | b'\\' | b'/'))
    {
        return Vec::new();
    }
    let Ok(quoted) = serde_json::to_string(value) else {
        return Vec::new();
    };
    let quoted = Zeroizing::new(quoted);
    let interior = &quoted[1..quoted.len() - 1];
    let mut forms = Vec::new();
    if interior != value {
        forms.push(SecretString::from(interior));
    }
    if value.contains('/') {
        let slash_escaped = Zeroizing::new(interior.replace('/', r"\/"));
        if slash_escaped.as_str() != value && slash_escaped.as_str() != interior {
            forms.push(SecretString::from(slash_escaped));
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
pub fn add_run(builder: &mut SecretSetBuilder, token: Option<&str>, values: &[impl AsRef<str>]) {
    if let Some(token) = token {
        builder.add_secret(token);
    }
    builder.extend_secrets(values.iter().map(AsRef::as_ref));
}

/// Builds the set covering one Run's token and Vault values.
#[must_use]
pub fn run(token: Option<&str>, values: &[impl AsRef<str>]) -> SecretSet {
    let mut builder = SecretSet::builder();
    add_run(&mut builder, token, values);
    builder.build()
}

/// Returns whether `text` could carry `secret` in any form a [`SecretSet`]
/// built from `secret` matches, or a high-confidence vendor secret token the
/// set's fallback scanner matches, without compiling an automaton.
///
/// This is a conservative probe for an occasional log-only value (a provider
/// host, a short classification string): a `false` answer guarantees that a
/// set compiled from `secret` would neither rewrite `text` nor report a
/// residual secret, including the vendor secret-token fallback that applies
/// even when the set is empty or `secret` is empty, so a hot path that only
/// needs to scrub when a secret is present can skip compiling the set. A
/// `true` answer only says the set may match; the caller still compiles it and
/// applies the authoritative rules.
pub fn might_contain_secret(secret: &str, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    // The vendor fallback redacts high-confidence tokens in `text` regardless
    // of the set's registered secrets.
    if has_api_key(text) {
        return true;
    }
    if secret.is_empty() {
        return false;
    }
    // Multiline secrets register each body line as its own pattern; let the
    // authoritative set decide rather than duplicate that rule here.
    if secret.contains(['\n', '\r']) {
        return true;
    }
    if text.contains(secret) {
        return true;
    }
    // Only secrets of at least `MIN_SCRUB_BYTES` register encoded forms; a
    // shorter secret matches its plain spelling alone.
    if secret.len() < MIN_SCRUB_BYTES {
        return false;
    }
    if encoded_forms(secret)
        .into_iter()
        .chain(percent_forms(secret))
        .chain(json_escaped_forms(secret))
        .any(|form| text.contains(form.as_str()))
    {
        return true;
    }
    // A percent escape can normalize or decode into the secret, and the form
    // encoding of a spaced secret can turn `+` into a space.
    if text.contains('%') || (text.contains('+') && secret.contains(' ')) {
        return true;
    }
    // A bare base64 token can decode into the secret. An ordinary host name
    // carries a dot or a colon, which no base64 payload admits.
    !text.contains('.') && !text.contains(':')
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
                let form = form.as_str().to_owned();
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

/// Returns `text` with every recognized credential replaced by one marker.
pub fn mask(text: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(found) = find(text, cursor) {
        masked.push_str(&text[cursor..found.start]);
        masked.push_str(REDACTED);
        cursor = found.end;
    }
    masked.push_str(&text[cursor..]);

    masked
}

/// Returns the ordered, disjoint byte ranges of every recognized credential
/// in `text`.
///
/// The scan follows the same rules as [`mask`]: it resumes at the end of each
/// match, so a range never overlaps the previous one. A caller that needs the
/// matched bytes (for example a template secret scan that classifies the
/// credential) reads `&text[range]`; the range always stops at the matched
/// credential, never including surrounding prose.
#[must_use]
pub fn credential_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut cursor = 0;
    while let Some(found) = find(text, cursor) {
        cursor = found.end;
        spans.push(found);
    }
    spans
}

/// Returns whether `text` carries a PEM private-key block.
pub fn has_private_key(text: &str) -> bool {
    find_at(text, 0, private_key_at).is_some()
}

/// Returns whether `text` carries a high-confidence API-key prefix.
pub fn has_api_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut cache = VendorRunCache::default();
    let mut at = 0;
    while at < bytes.len() {
        if matches!(bytes[at], b's' | b'g' | b'x' | b'A')
            && api_key_at_with_cache(text, at, &mut cache).is_some()
        {
            return true;
        }
        at += 1;
    }
    false
}

/// Returns whether the entire `text` is a single high-confidence vendor API key.
#[must_use]
pub fn is_api_key(text: &str) -> bool {
    !text.is_empty()
        && api_key_at_with_cache(text, 0, &mut VendorRunCache::default()) == Some(0..text.len())
}

/// Cached summary of the current contiguous `is_vendor_key_byte` run
/// `[start..end)` so repeated prefix checks inside one run (such as
/// `"-sk-".repeat(65_536)`) stay `O(1)` per byte instead of `O(n^2)`.
#[derive(Default)]
struct VendorRunCache {
    start: usize,
    end: usize,
    last_upper_or_digit: Option<usize>,
}

impl VendorRunCache {
    /// Returns `(run_end, last_upper_or_digit)` for the contiguous
    /// `is_vendor_key_byte` run containing `at`, scanning each run once.
    fn run_for(&mut self, bytes: &[u8], at: usize) -> (usize, Option<usize>) {
        if at >= self.start && at < self.end {
            return (self.end, self.last_upper_or_digit);
        }
        let mut end = at;
        let mut last_upper_or_digit = None;
        while end < bytes.len() && is_vendor_key_byte(bytes[end]) {
            if bytes[end].is_ascii_uppercase() || bytes[end].is_ascii_digit() {
                last_upper_or_digit = Some(end);
            }
            end += 1;
        }
        self.start = at;
        self.end = end;
        self.last_upper_or_digit = last_upper_or_digit;
        (end, last_upper_or_digit)
    }
}

/// Returns ordered, disjoint `(start, end)` byte spans for every high-confidence
/// vendor secret token in `text`.
///
/// Every vendor key starts with one of four ASCII bytes (`s`, `g`, `x`, `A`),
/// and [`VendorRunCache`] scans each contiguous vendor-key run at most once,
/// guaranteeing strictly `O(n)` worst-case time with zero allocations when
/// nothing matches.
fn secret_token_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut cache = VendorRunCache::default();
    let mut at = 0;
    while at < bytes.len() {
        if matches!(bytes[at], b's' | b'g' | b'x' | b'A')
            && let Some(found) = api_key_at_with_cache(text, at, &mut cache)
        {
            spans.push((found.start, found.end));
            at = found.end;
            continue;
        }
        at += 1;
    }
    spans
}

/// Returns the longest suffix of `text` that could still become or extend a
/// high-confidence vendor secret token once more streaming bytes arrive.
///
/// Returns `0` immediately in `O(1)` when `text` does not end on a vendor key
/// byte (`[A-Za-z0-9_-]`), so ordinary line-delimited output (`ready\n`,
/// `Listening on :3000\n`) and prose never stall. Records the rightmost `-`
/// and `_` positions during the single backward scan so every prefix check in
/// the forward pass is `O(1)` (strictly `O(n)` worst case).
fn secret_token_partial_suffix_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let Some(&last) = bytes.last() else {
        return 0;
    };
    if !is_vendor_key_byte(last) {
        return 0;
    }
    let mut run_start = bytes.len();
    let mut last_hyphen = None;
    let mut last_underscore = None;
    while run_start > 0 && is_vendor_key_byte(bytes[run_start - 1]) {
        run_start -= 1;
        match bytes[run_start] {
            b'-' if last_hyphen.is_none() => last_hyphen = Some(run_start),
            b'_' if last_underscore.is_none() => last_underscore = Some(run_start),
            _ => {}
        }
    }
    let mut pos = run_start;
    while pos < bytes.len() {
        if word_start(text, pos)
            && matches!(bytes[pos], b's' | b'g' | b'x' | b'A')
            && is_partial_or_growing_vendor_key(text, pos, last_hyphen, last_underscore)
        {
            return bytes.len() - pos;
        }
        pos += 1;
    }
    0
}

/// Returns whether `&text[pos..]` (already verified to contain only vendor-key
/// bytes) is a proper prefix of a vendor key prefix or a still-growing vendor
/// key token whose body has not yet terminated. Runs in `O(1)` time.
fn is_partial_or_growing_vendor_key(
    text: &str,
    pos: usize,
    last_hyphen: Option<usize>,
    last_underscore: Option<usize>,
) -> bool {
    let tail = &text[pos..];
    if VENDOR_KEY_PREFIXES
        .iter()
        .any(|prefix| prefix.len() > tail.len() && prefix.starts_with(tail))
    {
        return true;
    }
    if tail.starts_with("sk-") || tail.starts_with("glpat-") || tail.starts_with("AIza") {
        // Every byte in `tail` is already in `[A-Za-z0-9_-]`.
        return true;
    }
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        if tail.starts_with(prefix) {
            let body_start = pos + prefix.len();
            return !last_hyphen.is_some_and(|idx| idx >= body_start)
                && !last_underscore.is_some_and(|idx| idx >= body_start);
        }
    }
    if tail.starts_with("github_pat_") {
        let body_start = pos + "github_pat_".len();
        return !last_hyphen.is_some_and(|idx| idx >= body_start);
    }
    for prefix in ["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"] {
        if tail.starts_with(prefix) {
            let body_start = pos + prefix.len();
            return !last_underscore.is_some_and(|idx| idx >= body_start);
        }
    }
    if let Some(rest) = tail.strip_prefix("AKIA") {
        // Hold up to the exact 16-byte body so one more byte (or stream end)
        // can confirm the trailing non-alphanumeric boundary.
        return rest.len() <= 16
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    }
    false
}

/// Returns whether `byte` belongs to the union of all vendor secret-token
/// alphabets (`[A-Za-z0-9_-]`).
fn is_vendor_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

/// Returns whether a `remember` write carries a credential the Vault owns.
pub fn has_credential(text: &str) -> bool {
    has_private_key(text) || has_api_key(text)
}

/// Returns the first recognized credential at or after `from`.
fn find(text: &str, from: usize) -> Option<Range<usize>> {
    let mut cache = VendorRunCache::default();
    text[from..].char_indices().find_map(|(offset, _)| {
        let at = from + offset;
        private_key_at(text, at)
            .or_else(|| url_credentials_at(text, at))
            .or_else(|| authorization_at(text, at))
            .or_else(|| scheme_token_at(text, at))
            .or_else(|| api_key_at_with_cache(text, at, &mut cache))
    })
}

/// Returns the first range one `matcher` recognizes in `text[from..]`.
fn find_at(
    text: &str,
    from: usize,
    matcher: impl Fn(&str, usize) -> Option<Range<usize>>,
) -> Option<Range<usize>> {
    text[from..]
        .char_indices()
        .find_map(|(offset, _)| matcher(text, from + offset))
}

/// Returns a PEM private-key block.
///
/// A block whose END marker is missing masks the rest of the text: an
/// unterminated key is never left behind. A `-----END` header that names
/// another kind does not end a private-key block, so the scan keeps looking.
///
/// A BEGIN or END header must close with `-----` on its own line, within
/// [`MAX_HEADER_BYTES`]. Each marker therefore checks a fixed window rather
/// than rescanning the rest of the text.
fn private_key_at(text: &str, at: usize) -> Option<Range<usize>> {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    const DASHES: &str = "-----";
    if !text[at..].starts_with(BEGIN) {
        return None;
    }
    let header_start = at + BEGIN.len();
    let header_end = header_start + line_dashes(text, header_start)?;
    if !text[header_start..header_end].contains("PRIVATE KEY") {
        return None;
    }
    let mut search = header_end;
    while let Some(found) = text[search..].find(END) {
        let end_header_start = search + found + END.len();
        let Some(header_len) = line_dashes(text, end_header_start) else {
            return Some(at..text.len());
        };
        let end_header_end = end_header_start + header_len;
        if text[end_header_start..end_header_end].contains("PRIVATE KEY") {
            return Some(at..(end_header_end + DASHES.len()));
        }
        search = end_header_end + DASHES.len();
    }

    Some(at..text.len())
}

/// The bounded header window one PEM marker checks.
const MAX_HEADER_BYTES: usize = 128;

/// Returns the offset of the first `-----` at or after `from` on its line.
///
/// A header's dashes never cross a line break, so the lookup stops at the
/// first newline or at the end of its fixed [`MAX_HEADER_BYTES`] window.
fn line_dashes(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let end = (from + MAX_HEADER_BYTES).min(bytes.len());
    let mut at = from;
    while at < end {
        if matches!(bytes[at], b'\n' | b'\r') {
            return None;
        }
        if bytes[at..].starts_with(b"-----") {
            return Some(at - from);
        }
        at += 1;
    }

    None
}

/// Returns a URL's embedded `user:password` when one precedes its host.
///
/// Userinfo follows RFC 3986 §3.2.1 exactly: percent-encoded or the unreserved
/// and sub-delim bytes. Anything else — a quote, a brace, whitespace, or the
/// authority's `/`, `?`, `#` — means this is not one URL, so the scan returns
/// none and never redacts across a JSON document or a shell keyword.
fn url_credentials_at(text: &str, at: usize) -> Option<Range<usize>> {
    const SCHEME_END: &str = "://";
    if !text[at..].starts_with(SCHEME_END) {
        return None;
    }
    let start = at + SCHEME_END.len();
    let bytes = text.as_bytes();
    let mut separator = None;
    let mut cursor = start;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b'@' {
            let separator = separator?;
            return (separator > start && cursor > separator + 1).then_some(start..cursor);
        }
        if !is_userinfo_byte(byte) {
            return None;
        }
        if byte == b'%'
            && !(bytes.get(cursor + 1).copied().is_some_and(is_ascii_hex)
                && bytes.get(cursor + 2).copied().is_some_and(is_ascii_hex))
        {
            // A percent sign is only userinfo as a complete `%HH` escape.
            return None;
        }
        if byte == b':' && separator.is_none() {
            separator = Some(cursor);
        }
        cursor += 1;
        if cursor - start > MAX_USERINFO {
            return None;
        }
    }

    None
}

/// Returns whether one byte is an ASCII hexadecimal digit.
fn is_ascii_hex(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// Returns whether one byte belongs to RFC 3986 userinfo.
fn is_userinfo_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'%'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
        )
}

/// Returns an `Authorization` header's whole value.
///
/// The header context is itself high confidence: whatever the value's length
/// or shape, it is a credential, so the value is redacted without a threshold.
/// Bare `Bearer`/`Basic` text elsewhere keeps the heuristic scan.
///
/// A header quoted before its name, as in the shell form
/// `curl -H 'Authorization: Bearer tok' https://host`, stops before its own
/// closing quote so the URL and the rest of the command stay visible to Auto
/// Review. The JSON form `{"Authorization":"Bearer tok"}` keeps its own value
/// quote and is handled the same way it was.
fn authorization_at(text: &str, at: usize) -> Option<Range<usize>> {
    const KEYWORD: &str = "authorization";
    if !word_start(text, at) || !starts_with_ignore_ascii_case(text, at, KEYWORD) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut cursor = at + KEYWORD.len();
    // A JSON key closes with a quote before its colon, as in
    // `"Authorization":"Bearer x"`. The same quote must not be mistaken for a
    // shell delimiter around the header later.
    let key_quoted = matches!(bytes.get(cursor), Some(b'"' | b'\''));
    if key_quoted {
        cursor += 1;
    }
    cursor = skip_horizontal_spaces(bytes, cursor);
    if !matches!(bytes.get(cursor), Some(b':' | b'=')) {
        return None;
    }
    cursor = skip_horizontal_spaces(bytes, cursor + 1);
    // A quoted value ends at the same, unescaped quote that opened it.
    if let Some(quote) = bytes
        .get(cursor)
        .copied()
        .filter(|byte| matches!(byte, b'"' | b'\''))
    {
        let start = cursor + 1;
        let end = header_value_end(text, start, Some(quote));
        return (end > start).then_some(cursor..end);
    }
    // The header itself may sit between quotes, as a shell argument does.
    // Only the header value is redacted; the closing quote and everything
    // after it stay in the review text.
    let outer = if !key_quoted && at > 0 {
        bytes
            .get(at - 1)
            .copied()
            .filter(|byte| matches!(byte, b'"' | b'\''))
    } else {
        None
    };
    if let Some(outer) = outer {
        let end = quoted_argument_end(text, cursor, outer);
        return (end > cursor).then_some(cursor..end);
    }
    let end = header_value_end(text, cursor, None);
    (end > cursor).then_some(cursor..end)
}

/// Returns the end of one value that sits inside an outer shell quote.
///
/// The closing quote is excluded, so the quote and whatever follows it remain
/// in the review text. A value without its closing quote stops at the line end.
/// The delimiter follows POSIX shell quoting: a single quote closes at the
/// first `'` with no escape, while a double-quoted `\"` and `\\` are escapes
/// and any other backslash is a literal.
fn quoted_argument_end(text: &str, start: usize, quote: u8) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() {
        match bytes[end] {
            b'\n' | b'\r' => break,
            byte if byte == quote => break,
            b'\\'
                if quote == b'"'
                    && end + 1 < bytes.len()
                    && matches!(bytes[end + 1], b'"' | b'\\') =>
            {
                end += 2;
            }
            _ => end += 1,
        }
    }

    end
}

/// Returns the end of one `Authorization` value.
///
/// A quoted value ends at the same, unescaped quote that opened it, through
/// the closing quote; when it has none, the scan stops at the line end. An
/// unquoted value runs to the line end, because a quote inside an unquoted
/// header value is data, not a boundary.
fn header_value_end(text: &str, start: usize, quote: Option<u8>) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    match quote {
        Some(quote) => {
            while end < bytes.len() {
                match bytes[end] {
                    b'\n' | b'\r' => break,
                    b'\\' if end + 1 < bytes.len() && !matches!(bytes[end + 1], b'\n' | b'\r') => {
                        // A quoted-pair escapes the byte that follows it.
                        end += 2;
                    }
                    byte if byte == quote => {
                        end += 1;
                        break;
                    }
                    _ => end += 1,
                }
            }
        }
        None => {
            while end < bytes.len() && !matches!(bytes[end], b'\n' | b'\r') {
                end += 1;
            }
        }
    }

    end
}

/// Returns a `Bearer <token>` or `Basic <token>` credential value.
fn scheme_token_at(text: &str, at: usize) -> Option<Range<usize>> {
    if !word_start(text, at) {
        return None;
    }
    let bytes = text.as_bytes();
    for scheme in ["bearer", "basic"] {
        if starts_with_ignore_ascii_case(text, at, scheme) {
            let after = at + scheme.len();
            if !matches!(bytes.get(after), Some(b' ' | b'\t')) {
                return None;
            }
            let token = scheme_token(text, skip_horizontal_spaces(bytes, after))?;
            return (scheme != "basic" || looks_like_token(&text[token.clone()])).then_some(token);
        }
    }

    None
}

/// Returns the token that starts at `start`, when it looks like a credential.
///
/// A sentence period or comma after the token is not part of it, so
/// `Basic configuration.` stays ordinary prose.
fn scheme_token(text: &str, start: usize) -> Option<Range<usize>> {
    let mut end = token_end(text, start);
    while end > start && matches!(text.as_bytes()[end - 1], b'.' | b',' | b';') {
        end -= 1;
    }
    (end - start >= MIN_SCHEME_TOKEN).then_some(start..end)
}

/// Returns a high-confidence vendor API key at `at`, reusing `cache` across
/// contiguous `is_vendor_key_byte` runs for `O(1)` per-position checks.
fn api_key_at_with_cache(
    text: &str,
    at: usize,
    cache: &mut VendorRunCache,
) -> Option<Range<usize>> {
    if !word_start(text, at) {
        return None;
    }
    let bytes = text.as_bytes();
    // Provider `sk-` API keys (`sk-cp-...`, `sk-proj-...`, `sk-ant-...`,
    // `sk-live-...`, OpenAI/DeepSeek/Anthropic/etc.). A real key mixes case,
    // carries digits, or begins with a vendor-specific sub-prefix, so an
    // ordinary hyphenated phrase such as `sk-learn-is-a-popular-library` is
    // left untouched.
    if text[at..].starts_with("sk-") {
        let start = at + "sk-".len();
        let (end, last_upper_or_digit) = cache.run_for(bytes, at);
        let token = &text[start..end];
        let has_entropy = last_upper_or_digit.is_some_and(|idx| idx >= start)
            || token.starts_with("ant-")
            || token.starts_with("proj-")
            || token.starts_with("cp-");
        return (token.len() >= MIN_VENDOR_KEY && has_entropy).then_some(at..end);
    }
    // GitLab personal access tokens.
    if text[at..].starts_with("glpat-") {
        let start = at + "glpat-".len();
        let (end, _) = cache.run_for(bytes, at);
        return (end - start >= MIN_VENDOR_KEY).then_some(at..end);
    }
    // GitHub classic/OAuth/app/refresh tokens (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`).
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        if text[at..].starts_with(prefix) {
            let start = at + prefix.len();
            let end = run_end(text, start, |byte| byte.is_ascii_alphanumeric());
            return (end - start >= MIN_GITHUB_TOKEN).then_some(at..end);
        }
    }
    // GitHub fine-grained personal access tokens.
    if text[at..].starts_with("github_pat_") {
        let start = at + "github_pat_".len();
        let end = run_end(text, start, |byte| {
            byte.is_ascii_alphanumeric() || byte == b'_'
        });
        return (end - start >= MIN_VENDOR_KEY).then_some(at..end);
    }
    // Slack tokens: xoxb-, xoxa-, xoxp-, xoxr-, and xoxs-.
    if text[at..].starts_with("xox") {
        let kind = bytes.get(at + 3);
        if matches!(kind, Some(b'b' | b'a' | b'p' | b'r' | b's'))
            && bytes.get(at + 4) == Some(&b'-')
        {
            let start = at + 5;
            let end = run_end(text, start, |byte| {
                byte.is_ascii_alphanumeric() || byte == b'-'
            });
            return (end - start >= MIN_SLACK_TOKEN).then_some(at..end);
        }
        return None;
    }
    // Google API keys: `AIza` followed by at least 30 `[0-9A-Za-z_-]` bytes.
    if text[at..].starts_with("AIza") {
        let start = at + 4;
        let (end, _) = cache.run_for(bytes, at);
        return (end - start >= MIN_GOOGLE_API_KEY).then_some(at..end);
    }
    // AWS access key identifiers: AKIA and sixteen uppercase alphanumerics.
    if text[at..].starts_with("AKIA") {
        let start = at + 4;
        let body = bytes.get(start..start + 16)?;
        let all_valid = body
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
        let bounded = bytes
            .get(start + 16)
            .is_none_or(|byte| !byte.is_ascii_alphanumeric());
        return (all_valid && bounded).then_some(at..start + 16);
    }

    None
}

/// Returns whether `at` begins a word, so a prefix inside a longer word is not
/// a credential.
fn word_start(text: &str, at: usize) -> bool {
    at == 0 || !text.as_bytes()[at - 1].is_ascii_alphanumeric()
}

/// Returns whether `text[at..]` begins with `word`, ignoring ASCII case.
fn starts_with_ignore_ascii_case(text: &str, at: usize, word: &str) -> bool {
    text.as_bytes()
        .get(at..at + word.len())
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(word.as_bytes()))
}

/// Returns whether one token carries the shape of a credential rather than an
/// ordinary word: a digit, a separator, or mixed case.
fn looks_like_token(token: &str) -> bool {
    let has_digit = token.bytes().any(|byte| byte.is_ascii_digit());
    let has_upper = token.bytes().any(|byte| byte.is_ascii_uppercase());
    let has_lower = token.bytes().any(|byte| byte.is_ascii_lowercase());
    let has_separator = token
        .bytes()
        .any(|byte| matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=' | b':'));

    has_digit || has_separator || (has_upper && has_lower)
}

/// Returns the first byte after the horizontal spaces that begin at `at`.
///
/// A line break is never skipped: an `Authorization:` or scheme word at the
/// end of one line must not redact text on the next.
fn skip_horizontal_spaces(bytes: &[u8], at: usize) -> usize {
    let mut cursor = at;
    while matches!(bytes.get(cursor), Some(b' ' | b'\t')) {
        cursor += 1;
    }

    cursor
}

/// Returns the first byte after the credential characters that begin at `at`.
fn token_end(text: &str, at: usize) -> usize {
    run_end(text, at, |byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
    })
}

/// Returns the first byte after the bytes from `at` that `allowed` accepts.
fn run_end(text: &str, at: usize, allowed: impl Fn(u8) -> bool) -> usize {
    let bytes = text.as_bytes();
    let mut end = at;
    while end < bytes.len() && allowed(bytes[end]) {
        end += 1;
    }

    end
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use serde_json::json;

    use super::{REDACTED, SecretSet, percent_encoded};

    /// Compiles a secret set with the streaming prefix/suffix index.
    fn streaming_set(secret: &str) -> SecretSet {
        let mut builder = SecretSet::builder();
        builder.add_secret(secret);
        builder.build_streaming()
    }

    #[test]
    fn a_tail_is_measured_against_every_matched_form() {
        use super::distinct_forms;

        let set = streaming_set("supersecretvalue");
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
        let set = streaming_set(value);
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

        let set = streaming_set("supersecretvalue");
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
        let set = streaming_set(value);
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
    fn default_build_skips_the_streaming_index_and_withholds_conservatively() {
        let secret = "sk-live+secret=1";
        let mut builder = SecretSet::builder();
        builder.add_secret(secret);
        let default = builder.build();
        let mut builder = SecretSet::builder();
        builder.add_secret(secret);
        let streaming = builder.build_streaming();

        assert!(!default.is_streaming());
        assert!(streaming.is_streaming());
        for text in [
            format!("call {secret} now"),
            "call sk-live+sec".to_owned(),
            "plain text".to_owned(),
            String::new(),
        ] {
            assert_eq!(
                default.scrub_text(&text),
                streaming.scrub_text(&text),
                "build modes agree on scrubbing {text:?}"
            );
            assert_eq!(
                default.contains_in_text(&text),
                streaming.contains_in_text(&text),
                "build modes agree on detection in {text:?}"
            );
            assert_eq!(
                default.match_spans(&text),
                streaming.match_spans(&text),
                "build modes agree on spans in {text:?}"
            );
        }

        // A non-empty set without the streaming index cannot name which tail
        // or leading prefix could grow into a pattern, so it withholds the
        // whole text rather than risk answering a partial secret.
        assert_eq!(default.partial_suffix_len("plain text"), "plain text".len());
        assert_eq!(
            default.leading_partial_len("plain text"),
            "plain text".len()
        );
        assert!(default.needs_more_post_gap("plain text"));

        // An empty set has nothing to withhold in either build mode.
        let empty = SecretSet::empty();
        assert!(!empty.is_streaming());
        assert_eq!(empty.partial_suffix_len("plain"), 0);
        assert_eq!(empty.leading_partial_len("plain"), 0);
        assert!(!empty.needs_more_post_gap("plain"));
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

    #[test]
    fn builder_holders_and_secret_strings_clear_on_drop() {
        use super::SecretSetBuilder;
        use crate::vault::SecretString;
        use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

        fn clearing<T: Zeroize + ZeroizeOnDrop>() {}
        clearing::<SecretString>();

        let mut builder = SecretSetBuilder::new();
        builder.add_secret("simple-secret-value");
        builder.add_secret("line-one-secret\nline-two-secret");
        builder.add_plain_only("https://internal.example:8443/mcp");
        fn owners(values: &[SecretString]) {
            let _ = values;
        }
        owners(&builder.secrets);
        owners(&builder.plain_only);
        assert_eq!(builder.secrets[0].as_str(), "simple-secret-value");

        // The default build keeps no streaming index and no zeroizing pattern
        // tails; only the streaming build carries them.
        let default_set = builder.build();
        assert!(!default_set.is_streaming());
        assert!(default_set.streaming.is_none());

        let mut builder = SecretSetBuilder::new();
        builder.add_secret("simple-secret-value");
        builder.add_secret("line-one-secret\nline-two-secret");
        builder.add_plain_only("https://internal.example:8443/mcp");
        let set = builder.build_streaming();
        assert!(set.is_streaming());
        fn clearing_tails(_: &[Zeroizing<Vec<u8>>]) {}
        clearing_tails(
            &set.streaming
                .as_ref()
                .expect("a streaming set carries its index")
                .suffixes
                .tails,
        );
        assert!(
            !set.streaming
                .as_ref()
                .expect("a streaming set carries its index")
                .suffixes
                .tails
                .is_empty()
        );
        let scrubbed =
            set.scrub_text("simple-secret-value line-two-secret https://internal.example:8443/mcp");
        assert!(!scrubbed.contains("simple-secret-value"), "{scrubbed}");
        assert!(!scrubbed.contains("line-two-secret"), "{scrubbed}");
        assert!(!scrubbed.contains("internal.example"), "{scrubbed}");
        assert!(scrubbed.contains(REDACTED));

        let mut secret = SecretString::from("in-place-value");
        secret.zeroize();
        assert!(secret.as_str().is_empty());
    }

    #[test]
    fn fallback_secret_prefixes_are_scrubbed_in_text_and_json_even_when_empty() {
        let set = SecretSet::empty();
        let tokens = [
            "sk-cp-1234567890abcdefghij1234",
            "sk-proj-Abc123defGHI456jkl012345",
            "sk-ant-api03-AbcDef1234567890_xyz-99",
            "sk-live-ABCDEFGH123456789012",
            "sk-abc123def456ghi789jkl012",
            "ghp_0123456789abcdefghijklmnopqrstuvwxyz",
            "gho_0123456789abcdefghijklmnopqrstuvwxyz",
            "ghu_0123456789abcdefghijklmnopqrstuvwxyz",
            "ghs_0123456789abcdefghijklmnopqrstuvwxyz",
            "ghr_0123456789abcdefghijklmnopqrstuvwxyz",
            "github_pat_11ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789",
            "xoxb-1234567890-1234567890-abcdefghij",
            "xoxa-1234567890-1234567890-abcdefghij",
            "xoxp-1234567890-1234567890-abcdefghij",
            "xoxr-1234567890-1234567890-abcdefghij",
            "xoxs-1234567890-1234567890-abcdefghij",
            "AIzaSyA1234567890abcdefghijklmnopqr_st",
            "AKIAIOSFODNN7EXAMPLE",
            "glpat-abcdefghijklmnopqrst",
        ];

        for token in tokens {
            let line = format!("API_KEY={token}.");
            let scrubbed = set.scrub_text(&line);
            assert_eq!(scrubbed, "API_KEY=[redacted].", "plain scrub for {token}");
            assert!(set.contains_in_text(&line), "contains_in_text for {token}");
            assert!(
                !set.contains_unredacted_in_text(&scrubbed),
                "residual check for {token}"
            );

            let payload = json!({
                token: {
                    "nested": [format!("bearer={token}")],
                    "count": 42,
                    "ok": true,
                    "none": null,
                }
            });
            assert!(
                set.contains_in_json(&payload),
                "contains_in_json for {token}"
            );
            let scrubbed_json = set.scrub_json(payload);
            assert_eq!(
                scrubbed_json,
                json!({
                    "[redacted]": {
                        "nested": ["bearer=[redacted]"],
                        "count": 42,
                        "ok": true,
                        "none": null,
                    }
                }),
                "json scrub for {token}"
            );
            assert!(
                !set.contains_unredacted_in_json(&scrubbed_json),
                "json residual check for {token}"
            );
        }

        // Overlapping registered and fallback matches merge into a single marker.
        let combined = SecretSet::single("prefix-sk-cp");
        assert_eq!(
            combined.scrub_text("prefix-sk-cp-1234567890abcdefghij1234"),
            REDACTED
        );
    }

    #[test]
    fn fallback_secret_scanner_has_zero_false_positives_on_ordinary_inputs() {
        let set = SecretSet::empty();
        for benign in [
            "id 550e8400-e29b-41d4-a716-446655440000",
            "commit da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "digest 2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            "https://github.com/org/repo/commit/da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "/tmp/disk-check-12345678901234567890",
            "/var/log/task-2026-plan-0123456789abcdef/output.log",
            "risk-management-framework-2026-01",
            "sk-learn-is-a-popular-library",
            "sk-short123",
            "ghp_short1234567890123456789",
            "github_pat_short123",
            "xoxb-short123456789",
            "AIzaShort1234567890123456789",
            "AKIA1234567890",
            "AKIAIOSFODNN7EXAMPLEX",
            "XAKIAIOSFODNN7EXAMPLE",
            "ready\nListening on :3000\n",
        ] {
            assert_eq!(
                set.scrub_text(benign),
                benign,
                "false positive on {benign:?}"
            );
            assert!(
                !set.contains_in_text(benign),
                "contains_in_text false positive on {benign:?}"
            );
            assert!(
                !set.contains_unredacted_in_text(benign),
                "contains_unredacted_in_text false positive on {benign:?}"
            );
        }
        assert_eq!(set.partial_suffix_len("ready\n"), 0);
        assert_eq!(set.partial_suffix_len("Listening on :3000\n"), 0);
        assert_eq!(
            set.partial_suffix_len("/tmp/disk-check-12345678901234567890"),
            0
        );
    }

    #[test]
    fn fallback_secret_scanning_and_partial_suffix_stay_linear_on_adversarial_runs() {
        let set = SecretSet::empty();

        // Nested match inside a hyphenated `sk-` run still matches the inner vendor key.
        assert_eq!(
            set.scrub_text("sk-learn-sk-cp-abcdefghijklmnopqrst"),
            "sk-learn-[redacted]"
        );

        let repeated_sk = "-sk-".repeat(65_536);
        let repeated_xoxb = format!("{}_", "-xoxb-".repeat(43_690));
        let repeated_pat = format!("{}-", "_github_pat_".repeat(21_845));

        let started = std::time::Instant::now();
        assert!(!set.contains_in_text(&repeated_sk));
        assert_eq!(set.scrub_text(&repeated_sk), repeated_sk);
        assert_eq!(super::mask(&repeated_sk), repeated_sk);
        // `repeated_sk` ends in `-sk-` (a valid growing `sk-` tail starting at index 1).
        assert_eq!(set.partial_suffix_len(&repeated_sk), repeated_sk.len() - 1);

        // Trailing `_` invalidates every `-xoxb-` body in O(1); trailing `-` invalidates
        // every `_github_pat_` body in O(1).
        assert_eq!(set.partial_suffix_len(&repeated_xoxb), 0);
        assert_eq!(set.partial_suffix_len(&repeated_pat), 0);
        assert!(set.contains_in_text(&repeated_xoxb));
        assert!(set.contains_in_text(&repeated_pat));
        assert_eq!(set.scrub_text(&repeated_xoxb), "-[redacted]_");
        assert_eq!(set.scrub_text(&repeated_pat), "_[redacted]-");

        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "adversarial 256 KiB fallback scans took {elapsed:?} (expected linear time)"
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
            let mut builder = SecretSet::builder();
            builder.add_secret(&secret);
            let set = builder.build_streaming();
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

                // Mirror managed session streaming (`Scrubbed::scrub_prefix`):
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
        fn default_and_streaming_builds_agree_on_scrubbing_and_detection(
            secret in "[A-Za-z0-9_/+=-]{8,24}"
                .prop_filter("avoid literal marker substring", |s| !REDACTED.contains(s.as_str())),
            hay in ".*",
        ) {
            let mut builder = SecretSet::builder();
            builder.add_secret(&secret);
            let default = builder.build();
            let mut builder = SecretSet::builder();
            builder.add_secret(&secret);
            let streaming = builder.build_streaming();
            prop_assert_eq!(default.scrub_text(&hay), streaming.scrub_text(&hay));
            prop_assert_eq!(default.contains_in_text(&hay), streaming.contains_in_text(&hay));
            prop_assert_eq!(
                default.contains_unredacted_in_text(&hay),
                streaming.contains_unredacted_in_text(&hay)
            );
            prop_assert_eq!(default.match_spans(&hay), streaming.match_spans(&hay));
        }

        #[test]
        fn the_cheap_secret_probe_never_misses_a_compiled_single_match(
            secret in "[A-Za-z0-9_/+=.-]{4,24}",
            hay in ".*",
        ) {
            let set = SecretSet::single(&secret);
            let scrubbed = set.scrub_text(&hay);
            let residual = set.contains_unredacted_in_text(&scrubbed);
            if !super::might_contain_secret(&secret, &hay) {
                prop_assert_eq!(&scrubbed, &hay, "a probe false positive asked for the set");
                prop_assert!(!residual, "a probe false negative left a secret: {scrubbed:?}");
            }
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

        #[test]
        fn fallback_secret_tokens_never_leak_across_text_json_or_chunked_streams(
            token in prop_oneof![
                "sk-cp-[A-Za-z0-9_-]{20,36}",
                "sk-ant-[A-Za-z0-9_-]{20,36}",
                "sk-proj-[A-Za-z0-9_-]{20,36}",
                "sk-live-[A-Z0-9][A-Za-z0-9_-]{19,35}",
                "glpat-[A-Za-z0-9_-]{20,36}",
                "(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,40}",
                "github_pat_[A-Za-z0-9_]{30,44}",
                "xox[baprs]-[A-Za-z0-9-]{20,36}",
                "AIza[0-9A-Za-z_-]{30,39}",
                "AKIA[0-9A-Z]{16}",
            ],
            prefix in "[a-z0-9 :=]{0,10} ",
            suffix in " [a-z0-9 .,]{0,10}",
            chunk_sizes in prop::collection::vec(1_usize..=7, 1..=32),
        ) {
            let set = SecretSet::empty();
            let stream = format!("{prefix}{token}{suffix}");
            let expected = format!("{prefix}{REDACTED}{suffix}");

            prop_assert!(set.contains_in_text(&stream));
            let scrubbed = set.scrub_text(&stream);
            prop_assert_eq!(&scrubbed, &expected);
            prop_assert!(!set.contains_unredacted_in_text(&scrubbed));

            let json_val = serde_json::json!({"out": stream});
            let scrubbed_json = set.scrub_json(json_val);
            prop_assert_eq!(scrubbed_json["out"].as_str(), Some(expected.as_str()));
            prop_assert!(!set.contains_unredacted_in_json(&scrubbed_json));

            // Arbitrary chunk boundaries never emit any part of the secret and
            // match whole-string scrubbing identically.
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
            prop_assert_eq!(&emitted, &expected, "streamed fallback mismatch");
            prop_assert!(!set.contains_unredacted_in_text(&emitted));
        }

        #[test]
        fn uuids_git_shas_and_disk_paths_never_trigger_fallback_redaction(
            uuid in "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
            sha in "[0-9a-f]{40}",
            slug in "[a-z0-9_-]{20,36}",
        ) {
            let set = SecretSet::empty();
            let text = format!(
                "uuid={uuid} sha={sha} path=/tmp/disk-{slug} url=https://example.com/commits/{sha}"
            );
            prop_assert_eq!(set.scrub_text(&text), text.as_str());
            prop_assert!(!set.contains_in_text(&text));
        }
    }
}

#[cfg(test)]
mod credential_scan_tests {
    use super::{credential_spans, has_credential, has_private_key, mask};

    #[test]
    fn a_scheme_credential_is_masked() {
        // An `Authorization` header redacts its whole value, whatever its
        // length or shape: the header context is the high-confidence signal.
        let masked = mask("curl -H 'Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIx'");
        assert!(!masked.contains("eyJhbGciOiJIUzI1NiJ9"), "{masked}");
        assert!(masked.contains("Authorization: [redacted]"), "{masked}");

        for text in [
            "Authorization: abc123",
            "authorization=Bearer abcdefgh",
            "Authorization: Basic abcdefgh",
            "Authorization: Basic dXNlcjpwYXNz",
            "Authorization: opaque-token-1234",
        ] {
            let masked = mask(text);
            assert!(masked.contains("[redacted]"), "{text}: {masked}");
            for secret in [
                "abc123",
                "abcdefgh",
                "Basic",
                "dXNlcjpwYXNz",
                "opaque-token-1234",
            ] {
                assert!(!masked.contains(secret), "{secret}: {text}: {masked}");
            }
        }

        // A bare scheme word keeps the heuristic, so a realistic token is
        // masked while `Basic configuration.` stays prose.
        let masked = mask("curl -u user --header 'Basic dXNlcjpwYXNz'");
        assert!(!masked.contains("dXNlcjpwYXNz"), "{masked}");
        assert!(masked.contains("Basic [redacted]"), "{masked}");
    }

    #[test]
    fn an_authorization_value_ends_at_its_own_unescaped_quote() {
        // The quote that opened the value decides where it ends: a quote of
        // the other kind inside the value is data.
        for text in [
            "Authorization: \"opa'que-token\"",
            "Authorization: 'opa\"que-token'",
            "Authorization: \"Bearer \\\"x\\\" y\"",
            "Authorization: '\"quoted\"'",
        ] {
            let masked = mask(text);
            assert!(masked.contains("[redacted]"), "{text}: {masked}");
            for secret in ["opa", "que-token", "Bearer", "quoted", "x"] {
                assert!(!masked.contains(secret), "{secret}: {text}: {masked}");
            }
        }

        // An unclosed quote scans to the line end rather than leaking the
        // rest of the value.
        for text in [
            "Authorization: \"Bearer x",
            "Authorization: 'Bearer x",
            "Authorization: \"Bearer \\\"x\"",
        ] {
            let masked = mask(text);
            assert!(masked.contains("[redacted]"), "{text}: {masked}");
            assert!(!masked.contains("Bearer"), "{text}: {masked}");
        }

        // An unquoted value runs to the line end: an apostrophe is data, not
        // a boundary.
        let masked = mask("Authorization: opa'que-token");
        assert_eq!(masked, "Authorization: [redacted]");

        // A JSON document keeps its structure after the value's closing
        // quote; the mask never swallows the rest of the object.
        let masked = mask(r#"{"headers":{"Authorization":"Bearer x"},"other":"keep"}"#);
        assert_eq!(
            masked, r#"{"headers":{"Authorization":[redacted]},"other":"keep"}"#,
            "the mask ends at the value's closing quote"
        );
    }

    #[test]
    fn a_shell_quoted_header_keeps_the_url_and_arguments_visible() {
        // The header sits inside the shell's own quotes: only the value is
        // masked, and the URL plus the rest of the command stay readable.
        let masked = mask(
            "curl -H 'Authorization: Bearer abc123456789' \
             https://alice:hunter2@example.com/x --data @foo",
        );
        assert_eq!(
            masked,
            "curl -H 'Authorization: [redacted]' \
             https://[redacted]@example.com/x --data @foo"
        );

        let masked =
            mask("curl -H \"Authorization: Bearer tok\" https://example.com/x --data @foo");
        assert_eq!(
            masked,
            "curl -H \"Authorization: [redacted]\" https://example.com/x --data @foo"
        );

        // A single-quoted shell argument has no escape: the first `'` closes
        // it, and only the header value is hidden.
        let masked =
            mask("curl -H 'Authorization: Bearer tok\\' https://example.com/x --data @foo");
        assert_eq!(
            masked,
            "curl -H 'Authorization: [redacted]' https://example.com/x --data @foo"
        );

        // Double quotes keep `\\"` as an escaped quote; the real closing quote
        // still ends the value and leaves the URL visible.
        let masked =
            mask("curl -H \"Authorization: Bearer \\\"tok\\\"\" https://example.com/x --data @foo");
        assert_eq!(
            masked,
            "curl -H \"Authorization: [redacted]\" https://example.com/x --data @foo"
        );
    }

    #[test]
    fn a_json_document_with_urls_and_emails_is_left_whole() {
        let text = r#"{"url":"https://localhost:8080","email":"alice@example.com"}"#;
        assert_eq!(mask(text), text);

        // A quote inside userinfo means this is not one URL, so nothing is
        // redacted across it either.
        let text = "https://alice:pa\"ss@example.com/x";
        assert_eq!(mask(text), text);

        // A percent sign is userinfo only as a complete `%HH` escape.
        for text in [
            "https://alice:pa%2@example.com/x",
            "https://alice:pa%zz@example.com/x",
        ] {
            assert_eq!(mask(text), text, "{text}");
        }
    }

    #[test]
    fn a_header_does_not_cross_a_line_break() {
        for text in [
            "Authorization:\nKeep this",
            "Authorization: \nKeep this",
            "Basic\nKeepThis1",
            "Bearer\nabc123456789",
        ] {
            assert_eq!(mask(text), text, "{text}");
        }
    }

    #[test]
    fn a_private_key_header_stays_on_its_line() {
        // A `-----` on the next line cannot close a BEGIN header, so this is
        // not a private-key block and the rest of the text is untouched.
        let text = "-----BEGIN PRIVATE KEY\n----- not a header";
        assert_eq!(mask(text), text);

        // Each marker checks only its own fixed header window, so many
        // unclosed markers stay bounded.
        let text = "-----BEGIN ".repeat(8_000);
        assert_eq!(mask(&text), text);
        assert!(!has_private_key(&text));
    }

    #[test]
    fn a_url_password_is_masked_but_a_host_and_port_are_kept() {
        // RFC 3986 userinfo keeps the sub-delims and percent-encoding, so a
        // password with a comma, a semicolon, a quote, or a parenthesis is
        // still one credential.
        for url in [
            "https://alice:hunter2@example.com/repo.git",
            "https://alice:pa)ss@example.com/repo.git",
            "https://alice:pa,ss;word@example.com/repo.git",
            "https://alice:pa'ss@example.com/repo.git",
            "https://alice:pa%20ss@example.com/repo.git",
        ] {
            let masked = mask(&format!("git clone {url}"));
            let userinfo = url
                .split_once("://")
                .and_then(|(_, rest)| rest.split_once('@'))
                .map(|(userinfo, _)| userinfo)
                .expect("a userinfo URL");
            assert!(!masked.contains(userinfo), "{url}: {masked}");
            assert!(
                masked.contains("https://[redacted]@example.com"),
                "{url}: {masked}"
            );
        }

        let plain = "http://localhost:8080/path";
        assert_eq!(mask(plain), plain);
    }

    #[test]
    fn a_private_key_block_is_masked_as_a_whole() {
        let key =
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----";
        let masked = mask(&format!("the key is\n{key}\nkeep this"));
        assert!(!masked.contains("MIIEowIBAAKCAQEA"), "{masked}");
        assert!(!masked.contains("BEGIN RSA PRIVATE KEY"), "{masked}");
        assert!(masked.contains("keep this"), "{masked}");

        // An unterminated block masks the rest of the text, never half a key.
        let masked = mask("-----BEGIN PRIVATE KEY-----\nMIIEowIBAAKCAQEA");
        assert_eq!(masked, "[redacted]");
    }

    #[test]
    fn a_vendor_key_prefix_is_masked() {
        for key in [
            "sk-proj-Abc123defGHI456jkl",
            "sk-abc123def456ghi789jkl012",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "gho_abcdefghijklmnopqrstuvwxyz0123456789",
            "ghs_abcdefghijklmnopqrstuvwxyz0123456789",
            "github_pat_11ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "glpat-abcdefghijklmnopqrst",
            "AKIAIOSFODNN7EXAMPLE",
            "xoxb-1234567890-abcdefghij",
        ] {
            let text = format!("key {key} end");
            let masked = mask(&text);
            assert!(!masked.contains(key), "{key}: {masked}");
            assert!(masked.contains("[redacted]"), "{key}: {masked}");
        }
    }

    #[test]
    fn ordinary_hashes_and_words_are_not_secrets() {
        for text in [
            "id 550e8400-e29b-41d4-a716-446655440000",
            "commit da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "digest 2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            "risk-management-framework",
            "the task-2026-plan is on schedule",
            "Basic configuration is explained in the guide",
            "Basic configuration.",
            "sk-learn-is-a-popular-library",
        ] {
            assert_eq!(mask(text), text, "{text}");
            assert!(!has_credential(text), "{text}");
        }
    }

    #[test]
    fn only_a_private_key_or_vendor_key_blocks_a_remember_write() {
        assert!(has_private_key(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----"
        ));
        assert!(has_credential("my key is sk-proj-Abc123defGHI456jkl"));
        assert!(!has_credential("the token is short"));
        assert!(
            !has_credential("sk-learn-is-a-popular-library"),
            "an ordinary library name is not an API key"
        );
        // A bearer token is masked from a review, but it is not refused by
        // `remember`: only shapes that name a credential block the write.
        assert!(!has_credential("Authorization: Bearer abcdefghijklmnop"));
    }

    #[test]
    fn credential_spans_name_every_match_in_order_without_overlap() {
        // A key, a URL password, and a Bearer token in one text: every
        // credential gets its own disjoint range, and masking replaces exactly
        // those ranges.
        let key = "sk-proj-Abc123defGHI456jkl";
        let url = "https://alice:hunter2@example.com/x";
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let text = format!("key {key} then {url} and {token} done");
        let spans = credential_spans(&text);
        assert_eq!(spans.len(), 3, "{spans:?}");
        assert_eq!(&text[spans[0].clone()], key);
        assert_eq!(&text[spans[1].clone()], "alice:hunter2");
        assert_eq!(&text[spans[2].clone()], token);
        for pair in spans.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{spans:?}");
        }
        let mut masked = text.clone();
        for range in spans.iter().rev() {
            masked.replace_range(range.clone(), "[redacted]");
        }
        assert_eq!(masked, mask(&text));
        // A private-key block is one range covering the whole block.
        let pem = "-----BEGIN PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END PRIVATE KEY-----";
        let spans = credential_spans(pem);
        assert_eq!(spans, vec![0..pem.len()]);
        // Ordinary prose and non-credential URLs have no ranges.
        for text in [
            "sk-learn is a popular library",
            "see https://example.com/Users/alice/page",
            "version 10.2.3 and cost 1,299",
        ] {
            assert!(credential_spans(text).is_empty(), "{text}");
        }
    }
}
