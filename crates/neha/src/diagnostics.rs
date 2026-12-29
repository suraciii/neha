//! The text rules every diagnostic signal shares.
//!
//! Structured events may quote an error only through [`scrub_error`]. The rules
//! keep credentials and content out of logs even when an error message or
//! header is hostile.
//!
//! `eng/diagnostics.md` states the field allowlist and the event catalog; this
//! module is the one implementation of the text rules. It stays in the shared
//! kernel because every process — the Space, the Computer daemon, the Worker,
//! and the CLI — writes the same lines.

/// The longest error text an event may carry, in characters.
pub const MAX_ERROR_CHARS: usize = 1024;

/// The environment variables whose content never enters a diagnostic signal.
const SECRET_KEYS: [&str; 14] = [
    "access_token",
    "api_key",
    "apikey",
    "authorization",
    "client_secret",
    "cookie",
    "credential",
    "password",
    "passwd",
    "private_key",
    "refresh_token",
    "secret",
    "set-cookie",
    "token",
];

/// Makes an error message safe to put in an event.
///
/// Control characters become spaces, URLs lose their user information, query,
/// and fragment, and a value after a credential-like key is replaced. The
/// result is at most [`MAX_ERROR_CHARS`] characters.
#[must_use]
pub fn scrub_error(message: &str) -> String {
    let mut scrubbed = String::with_capacity(message.len());
    for character in message.chars() {
        if character.is_control() {
            scrubbed.push(' ');
        } else {
            scrubbed.push(character);
        }
    }

    let with_quotes = redact_quoted_values(&scrubbed);
    let with_paths_and_urls = scrub_tokens(&with_quotes);
    let with_secrets = redact_secret_values(&with_paths_and_urls);

    truncate(&with_secrets, MAX_ERROR_CHARS)
}

/// Scrubs URLs and absolute paths in a message.
///
/// A path can contain spaces, so a path start keeps removing the following
/// whitespace-delimited pieces until a piece ends with punctuation. The error
/// after the path stays readable.
fn scrub_tokens(message: &str) -> String {
    let mut scrubbed = Vec::new();
    let mut in_path = false;
    for token in message.split_whitespace() {
        if token.contains("://") {
            scrubbed.push(scrub_url_token(token));
            in_path = false;
            continue;
        }
        if in_path || looks_like_path(token) {
            scrubbed.push("[redacted]".to_owned());
            in_path = !ends_path(token);
            continue;
        }
        scrubbed.push(token.to_owned());
    }

    scrubbed.join(" ")
}

fn ends_path(token: &str) -> bool {
    token.chars().next_back().is_some_and(|character| {
        matches!(
            character,
            ':' | ',' | ';' | '.' | ')' | ']' | '}' | '"' | '\''
        )
    })
}

/// Whether a token names an absolute path.
///
/// A local path can hold a user name, a Workspace name, or a file name; the
/// allowlist keeps paths out of diagnostics. Relative words such as `and/or`
/// stay readable.
fn looks_like_path(token: &str) -> bool {
    let token = token.trim_matches(|character: char| {
        matches!(character, ',' | ';' | ')' | ']' | '}' | '"' | '\'')
    });
    token.starts_with('/')
        || token.starts_with("~/")
        || token.starts_with("./")
        || (token.as_bytes().get(1) == Some(&b':')
            && matches!(token.as_bytes().get(2), Some(b'\\' | b'/')))
        // A path with a space arrives as several tokens; a relative piece such
        // as `Workspace/cache.json` still names a private file.
        || (token.contains('/') && (token.contains('.') || token.matches('/').count() >= 2))
}

/// Replaces the user information, query, and fragment of an absolute URL.
///
/// The function works on one whitespace-delimited token so an error that
/// quotes several URLs loses the sensitive part of each without losing the
/// surrounding message.
fn scrub_url_token(token: &str) -> String {
    let Some(scheme_end) = token.find("://") else {
        return token.to_owned();
    };

    let authority_start = scheme_end + 3;
    let authority_end = token[authority_start..]
        .find(['/', '?', '#'])
        .map_or(token.len(), |offset| authority_start + offset);
    let mut authority = &token[authority_start..authority_end];
    if let Some(userinfo_end) = authority.rfind('@') {
        authority = &authority[userinfo_end + 1..];
    }

    let mut scrubbed = String::with_capacity(token.len());
    scrubbed.push_str(&token[..scheme_end + 3]);
    scrubbed.push_str(authority);

    if authority_end < token.len() {
        // A path, query, or fragment can name a document, carry a token, or
        // echo a remote path; keep the origin and drop the rest.
        scrubbed.push_str("/[redacted]");
    }

    scrubbed
}

/// Replaces the value that follows a credential-like key in a message.
fn redact_secret_values(message: &str) -> String {
    let mut redacted = message.to_owned();
    for key in SECRET_KEYS {
        redacted = redact_key(&redacted, key);
    }

    redact_key(&redacted, "bearer")
}

fn redact_key(message: &str, key: &str) -> String {
    let mut result = String::with_capacity(message.len());
    let mut rest = message;
    let mut lower = rest.to_ascii_lowercase();

    loop {
        let Some(position) = lower.find(key) else {
            result.push_str(rest);
            return result;
        };

        let after_key = position + key.len();
        let boundary_before = position == 0
            || lower[..position]
                .chars()
                .next_back()
                .is_none_or(|character| !character.is_ascii_alphanumeric() && character != '_');
        let after = &lower[after_key..];
        let boundary_after = after
            .chars()
            .next()
            .is_none_or(|character| !character.is_ascii_alphanumeric() && character != '_');
        if !boundary_before || !boundary_after {
            result.push_str(&rest[..after_key]);
            rest = &rest[after_key..];
            lower = rest.to_ascii_lowercase();
            continue;
        }

        result.push_str(&rest[..after_key]);
        let mut value_start = after_key;
        let bytes = lower.as_bytes();
        while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
            value_start += 1;
        }
        // A JSON key is written `"password":"value"`; its closing quote sits
        // between the key and the separator.
        while value_start < bytes.len() && matches!(bytes[value_start], b'"' | b'\'') {
            value_start += 1;
            while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                value_start += 1;
            }
        }
        if value_start < bytes.len() && matches!(bytes[value_start], b'=' | b':') {
            value_start += 1;
            while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                value_start += 1;
            }
        }
        let redact_start = value_start;

        let value_end = if value_start < bytes.len() && matches!(bytes[value_start], b'"' | b'\'') {
            quoted_end(&lower, value_start).0
        } else {
            let mut credential_start = value_start;
            if key == "authorization" {
                // `Authorization: Bearer <token>` and `Basic <token>` name
                // the scheme before the credential; redact both.
                let word_end = lower[value_start..]
                    .find(char::is_whitespace)
                    .map_or(lower.len(), |offset| value_start + offset);
                let word = &lower[value_start..word_end];
                if word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic") {
                    credential_start = word_end;
                    while credential_start < bytes.len()
                        && bytes[credential_start].is_ascii_whitespace()
                    {
                        credential_start += 1;
                    }
                }
            }
            let header_value = matches!(key, "authorization" | "cookie" | "set-cookie");
            if header_value {
                lower.len()
            } else {
                lower[credential_start..]
                    .find(|character: char| {
                        character.is_ascii_whitespace()
                            || matches!(character, ',' | ';' | ')' | ']' | '}')
                    })
                    .map_or(lower.len(), |offset| credential_start + offset)
            }
        };

        if value_end == value_start {
            rest = &rest[after_key..];
            lower = rest.to_ascii_lowercase();
            result.push(' ');
            continue;
        }

        result.push_str(&rest[after_key..redact_start]);
        result.push_str("[redacted]");
        rest = &rest[value_end..];
        lower = rest.to_ascii_lowercase();
    }
}

/// Replaces the contents of every quoted string, whatever the quoting.
///
/// A parser error can quote the offending value, such as a display name or a
/// Provider reply. The quotes stay; their contents do not.
fn redact_quoted_values(message: &str) -> String {
    let mut redacted = String::with_capacity(message.len());
    let mut cursor = 0;
    while let Some((offset, character)) = message[cursor..]
        .char_indices()
        .find(|(_, character)| matches!(character, '"' | '\''))
    {
        let open = cursor + offset;
        redacted.push_str(&message[cursor..open]);
        let (end, closed) = quoted_end(message, open);
        let inner = if closed {
            &message[open + 1..end - 1]
        } else {
            &message[open + 1..end]
        };
        let key_like = inner
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '_' | '-' | '.'));
        let followed_by_separator = message[end..]
            .chars()
            .find(|next| !next.is_whitespace())
            .is_some_and(|next| matches!(next, ':' | '='));
        redacted.push(character);
        if key_like && followed_by_separator {
            redacted.push_str(inner);
        } else {
            redacted.push_str("[redacted]");
        }
        if closed {
            redacted.push(character);
        }
        cursor = end;
    }
    redacted.push_str(&message[cursor..]);

    redacted
}

/// Returns the byte after a closing quote and whether a closing quote exists.
/// A backslash escapes the next character, so JSON's `\"` stays inside the
/// string.
fn quoted_end(text: &str, open: usize) -> (usize, bool) {
    let quote = text.as_bytes()[open] as char;
    let mut escaped = false;
    for (offset, character) in text[open + 1..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if character == quote {
            return (open + 1 + offset + 1, true);
        }
    }

    (text.len(), false)
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }

    let mut truncated = value
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}

/// The environments `NEHA_ENV` may name.
const ENVIRONMENTS: [&str; 4] = ["development", "staging", "production", "test"];

/// Validates one `NEHA_ENV` value, defaulting to `production` when unset.
///
/// The caller reads the environment variable and passes its value, so this
/// module stays pure.
///
/// # Errors
///
/// Returns the operator-facing reason when the value is outside the four
/// environments or is not UTF-8.
pub fn parse_environment(value: Option<&std::ffi::OsStr>) -> Result<String, String> {
    let Some(value) = value else {
        return Ok("production".to_owned());
    };
    let value = value
        .to_str()
        .ok_or_else(|| "NEHA_ENV is not valid UTF-8".to_owned())?;
    if ENVIRONMENTS.contains(&value) {
        Ok(value.to_owned())
    } else {
        Err(format!(
            "NEHA_ENV must be one of development, staging, production, test, not `{value}`"
        ))
    }
}

/// Whether every level directive is a plain level or `target=level` pair.
///
/// A directive that names a span or field needs the environment filter, which
/// understands it; this predicate is the cheap gate that keeps a plain list on
/// the stateless filter.
#[must_use]
pub fn plain_directives(directives: &str) -> bool {
    directives.split(',').all(|directive| {
        let directive = directive.trim();
        !directive.is_empty()
            && !directive.starts_with('=')
            && !directive.ends_with('=')
            && directive.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '-' | '=')
            })
    })
}

/// Whether a panic should carry captured frames.
///
/// `NEHA_LOG_BACKTRACE` decides when it is present; otherwise the legacy
/// `RUST_BACKTRACE` setting is the fallback.
#[must_use]
pub fn backtrace_enabled(neha: Option<&str>, legacy: bool) -> bool {
    match neha {
        Some(value) => value == "1",
        None => legacy,
    }
}

/// Captures at most five symbol/file/line frames.
///
/// The default backtrace formatter is never printed: it can include absolute
/// paths and symbol detail beyond the diagnostic allowlist.
#[must_use]
pub fn captured_frames() -> Vec<String> {
    let backtrace = std::backtrace::Backtrace::force_capture();
    let mut frames = Vec::new();
    let mut symbol: Option<String> = None;
    for line in backtrace.to_string().lines() {
        let line = line.trim();
        if let Some((index, name)) = line.split_once(": ")
            && !index.is_empty()
            && index.bytes().all(|byte| byte.is_ascii_digit())
        {
            if name.contains("0x") {
                symbol = None;
                continue;
            }
            if let Some(previous) = symbol.replace(name.to_owned()) {
                frames.push(sanitize_frame(&previous));
                if frames.len() == 5 {
                    return frames;
                }
            }
        } else if let Some(location) = line.strip_prefix("at ")
            && let Some(symbol) = &mut symbol
        {
            let parts: Vec<&str> = location.rsplitn(3, ':').collect();
            let (file, line) = match parts.as_slice() {
                [_, line, file] => (*file, Some(*line)),
                [line, file] => (*file, Some(*line)),
                _ => (location, None),
            };
            if let Some(file) = std::path::Path::new(file).file_name() {
                symbol.push_str(" at ");
                symbol.push_str(&sanitize_frame(&file.to_string_lossy()));
                if let Some(line) = line {
                    symbol.push(':');
                    symbol.push_str(line);
                }
            }
        }
    }
    if let Some(symbol) = symbol
        && frames.len() < 5
    {
        frames.push(sanitize_frame(&symbol));
    }
    frames
}

fn sanitize_frame(value: &str) -> String {
    let mut value: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect();
    if value.is_empty() {
        value.push_str("<unknown>");
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{
        backtrace_enabled, captured_frames, parse_environment, plain_directives, sanitize_frame,
        scrub_error,
    };

    #[test]
    fn environment_parsing_defaults_accepts_known_values_and_refuses_others() {
        use std::ffi::OsStr;

        assert_eq!(parse_environment(None).unwrap(), "production");
        for value in ["development", "staging", "production", "test"] {
            assert_eq!(parse_environment(Some(OsStr::new(value))).unwrap(), value);
        }
        let error = parse_environment(Some(OsStr::new("prod"))).unwrap_err();
        assert!(
            error.contains("development, staging, production, test") && error.contains("prod"),
            "{error}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;

            assert_eq!(
                parse_environment(Some(OsStr::from_bytes(b"\xff"))).unwrap_err(),
                "NEHA_ENV is not valid UTF-8"
            );
        }
    }

    #[test]
    fn an_error_keeps_its_meaning_without_credentials() {
        assert_eq!(
            scrub_error("the provider answered 401 for api_key=sk-live-123"),
            "the provider answered 401 for api_key=[redacted]"
        );
        assert_eq!(
            scrub_error("cannot reach https://user:pass@example.com/hook?token=abc#frag"),
            "cannot reach https://example.com/[redacted]"
        );
        assert_eq!(
            scrub_error("Authorization: Bearer abc.def.ghi"),
            "Authorization: [redacted]"
        );
    }

    #[test]
    fn a_quoted_or_header_credential_is_fully_removed() {
        assert_eq!(
            scrub_error("password=\"CANARY\" and the rest"),
            "password=[redacted] and the rest"
        );
        assert_eq!(
            scrub_error("Cookie: session=CANARY; theme=dark"),
            "Cookie: [redacted]"
        );
        assert_eq!(
            scrub_error("{\"password\":\"CANARY\"}"),
            "{\"password\":[redacted]}"
        );
        assert_eq!(
            scrub_error("invalid type: string \"CANARY\", expected u64"),
            "invalid type: string \"[redacted]\", expected u64"
        );
    }

    #[test]
    fn an_escaped_quote_does_not_end_the_secret() {
        assert_eq!(
            scrub_error("{\"password\":\"before\\\"CANARY_AFTER\"}"),
            "{\"password\":[redacted]}"
        );
    }

    #[test]
    fn a_path_with_spaces_loses_its_private_pieces() {
        let scrubbed = scrub_error("cannot write to /home/user/My Private Folder/file: disk full");
        assert_eq!(
            scrubbed,
            "cannot write to [redacted] [redacted] [redacted] disk full"
        );
    }

    #[test]
    fn a_multibyte_character_is_not_mistaken_for_a_quote() {
        // `Ģ` truncates to the ASCII quote byte; a byte-wise scan would slice
        // inside it and panic while the panic hook is running.
        let scrubbed = scrub_error("password=ĢCANARYĢ and provider=ĢxĢ");
        assert!(scrubbed.contains("password=[redacted]"));
        assert!(!scrubbed.contains("CANARY"));
    }

    #[test]
    fn an_absolute_path_is_removed() {
        assert_eq!(
            scrub_error("cannot write /home/user/Neha Workspace/cache.json"),
            "cannot write [redacted] [redacted]"
        );
    }

    #[test]
    fn an_error_cannot_inject_a_log_line() {
        let scrubbed = scrub_error("one\ntwo\rthree\u{1b}[31m");
        assert!(!scrubbed.contains('\n'));
        assert!(!scrubbed.contains('\r'));
        assert!(!scrubbed.contains('\u{1b}'));
    }

    #[test]
    fn a_long_error_is_bounded() {
        let long = "a".repeat(4_000);
        assert_eq!(scrub_error(&long).chars().count(), 1024);
    }

    #[test]
    fn plain_directives_use_the_stateless_filter() {
        assert!(plain_directives("info"));
        assert!(plain_directives("info,neha_space=debug,hyper=off"));
        assert!(!plain_directives("[span]=debug"));
        assert!(!plain_directives("info,,debug"));
        assert!(!plain_directives("=debug"));
    }

    #[test]
    fn a_backtrace_keeps_only_five_bounded_symbol_frames() {
        let frames = captured_frames();
        assert!(
            !frames.is_empty(),
            "the test runtime exposes backtrace symbols"
        );
        assert!(frames.len() <= 5);
        for frame in frames {
            assert!(frame.len() <= 512);
            assert!(!frame.contains("/"), "no absolute source path: {frame}");
            assert!(!frame.contains("0x"), "no frame address: {frame}");
        }
    }

    #[test]
    fn a_frame_drops_control_characters_and_bounds_its_text() {
        assert_eq!(sanitize_frame("neha::work\nsecret"), "neha::worksecret");
        assert_eq!(sanitize_frame("").len(), "<unknown>".len());
        assert_eq!(sanitize_frame(&"x".repeat(600)).len(), 512);
    }

    #[test]
    fn the_explicit_backtrace_setting_wins_over_the_legacy_one() {
        assert!(backtrace_enabled(Some("1"), false));
        assert!(backtrace_enabled(None, true));
        assert!(!backtrace_enabled(None, false));
        assert!(!backtrace_enabled(Some("0"), true));
        assert!(!backtrace_enabled(Some("yes"), true));
    }
}
