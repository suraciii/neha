//! Recognition of high-confidence credentials in free text.
//!
//! Auto review masks what a review must not read, and the `remember` tool
//! refuses to keep a value the Vault owns. Both callers share this hand-written
//! scan: it names only shapes that identify a credential, so ordinary prose, a
//! UUID, a git object hash, and a SHA-256 digest are never mistaken for a
//! secret, and the Space adds no dependency for it.

use std::ops::Range;

/// The marker that replaces one recognized credential.
const REDACTED: &str = "[redacted]";

/// The shortest token after an auth scheme word that still counts as a secret.
const MIN_SCHEME_TOKEN: usize = 8;

/// The shortest run after a vendor key prefix that still counts as a key.
const MIN_VENDOR_KEY: usize = 20;

/// The shortest Slack token after its `xox?-` prefix.
const MIN_SLACK_TOKEN: usize = 10;

/// The longest URL userinfo one scan follows before giving up.
const MAX_USERINFO: usize = 512;

/// Returns `text` with every recognized credential replaced by one marker.
pub(crate) fn mask(text: &str) -> String {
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

/// Returns whether `text` carries a PEM private-key block.
pub(crate) fn has_private_key(text: &str) -> bool {
    find_at(text, 0, private_key_at).is_some()
}

/// Returns whether `text` carries a high-confidence API-key prefix.
pub(crate) fn has_api_key(text: &str) -> bool {
    find_at(text, 0, api_key_at).is_some()
}

/// Returns whether a `remember` write carries a credential the Vault owns.
pub(crate) fn has_credential(text: &str) -> bool {
    has_private_key(text) || has_api_key(text)
}

/// Returns the first recognized credential at or after `from`.
fn find(text: &str, from: usize) -> Option<Range<usize>> {
    find_at(text, from, |text, at| {
        private_key_at(text, at)
            .or_else(|| url_credentials_at(text, at))
            .or_else(|| authorization_at(text, at))
            .or_else(|| scheme_token_at(text, at))
            .or_else(|| api_key_at(text, at))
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

/// Returns a high-confidence vendor API key at `at`.
fn api_key_at(text: &str, at: usize) -> Option<Range<usize>> {
    if !word_start(text, at) {
        return None;
    }
    let bytes = text.as_bytes();
    // OpenAI project and legacy keys. A real key mixes case or carries digits,
    // so an ordinary word such as `sk-learn-is-a-popular-library` is not one.
    if text[at..].starts_with("sk-") {
        let start = at + "sk-".len();
        let end = token_end(text, start);
        let token = &text[start..end];
        return (token.len() >= MIN_VENDOR_KEY
            && token
                .bytes()
                .any(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
        .then_some(at..end);
    }
    // GitLab personal access tokens.
    if text[at..].starts_with("glpat-") {
        let start = at + "glpat-".len();
        let end = token_end(text, start);
        return (end - start >= MIN_VENDOR_KEY).then_some(at..end);
    }
    // GitHub tokens.
    for prefix in ["ghp_", "gho_", "ghs_", "github_pat_"] {
        if text[at..].starts_with(prefix) {
            let start = at + prefix.len();
            let end = run_end(text, start, |byte| {
                byte.is_ascii_alphanumeric() || byte == b'_'
            });
            return (end - start >= MIN_VENDOR_KEY).then_some(at..end);
        }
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
    // AWS access key identifiers: AKIA and sixteen uppercase alphanumerics.
    if text[at..].starts_with("AKIA") {
        let start = at + 4;
        let end = run_end(text, start, |byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit()
        });
        let bounded = bytes
            .get(end)
            .is_none_or(|byte| !byte.is_ascii_alphanumeric());
        return (end - start == 16 && bounded).then_some(at..end);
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
    use super::{has_credential, has_private_key, mask};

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
}
