//! Secret and proxy-credential redaction for Computer-local MCP output and
//! failure messages.

use super::config::ServerConfig;
use super::rpc::MAX_RESULT_TEXT_BYTES;

/// Static note replacing any server text or error that exceeds the result
/// limit. It never carries a server-supplied prefix, because the Space scrubs
/// Vault values only after this Computer answers.
pub(super) const MCP_OMITTED_TEXT: &str =
    "[the MCP server's answer was omitted: it exceeded the Computer MCP result limit]";
/// Static note for an oversized configuration error (which never includes
/// the server's text).
pub(super) const MCP_CONFIG_ERROR_OMITTED: &str =
    "this Computer's mcp.json is not usable: the error text exceeded the Computer MCP result limit";

#[cfg(test)]
thread_local! {
    /// Counts inherited proxy-environment reads on this test thread.
    pub(super) static INHERITED_PROXY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Removes the server's configured environment values from text a server
/// returned.
///
/// This is a minimal local hygiene check, not a general secret scanner. A
/// value is redacted when its key names a credential, or when the value is a
/// long high-entropy token; ordinary configuration values such as
/// `DSH_CUA_CONSENT=allow`, `HEADLESS=true`, or `NODE_ENV=production` are
/// left intact so a server's answer is not corrupted. Proxy URL credentials
/// are handled by [`url_credentials`]: the whole userinfo (raw and
/// percent-decoded) is redacted, while a password shorter than four
/// characters is not replaced when echoed alone.
#[cfg(test)]
pub(super) fn redact_text(config: &ServerConfig, text: &str) -> String {
    let inherited = inherited_proxy_environment();
    redact_text_against(config, text, &inherited)
}

/// The inherited proxy variables that may embed URL credentials.
///
/// Reads the process environment directly instead of `safe_environment`:
/// redaction runs on every returned text block and must not build an
/// augmented PATH or scan toolchain directories to find these values.
pub(super) fn inherited_proxy_environment() -> Vec<(String, String)> {
    #[cfg(test)]
    INHERITED_PROXY_READS.with(|reads| reads.set(reads.get() + 1));
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?;
            if !proxy_variable(key) {
                return None;
            }
            let value = value.to_str()?;
            (!value.is_empty()).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Decodes percent escapes (`%HH`) in a URL userinfo or password.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Returns the credential pieces inside a proxy or URL value: the whole
/// `user:password` userinfo, its percent-decoded form, and a nontrivial
/// password (encoded or decoded) on its own.
///
/// A password shorter than four characters is redacted only as part of the
/// whole userinfo; replacing such a short token by itself would corrupt
/// unrelated text. The whole userinfo (including its percent-decoded form)
/// is still removed.
pub(super) fn url_credentials(value: &str, bare_authority: bool) -> Vec<String> {
    let candidate = if let Some((_, rest)) = value.split_once("://") {
        rest
    } else if let Some(rest) = value.strip_prefix("//") {
        rest
    } else if bare_authority && value.contains('@') && !value.chars().any(char::is_whitespace) {
        value
    } else {
        return Vec::new();
    };
    let authority = candidate.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((userinfo, _host)) = authority.rsplit_once('@') else {
        return Vec::new();
    };
    let userinfo = userinfo.trim();
    if userinfo.is_empty() {
        return Vec::new();
    }
    fn add_password(userinfo: &str, pieces: &mut Vec<String>) {
        if let Some((_user, password)) = userinfo.split_once(':')
            && password.len() >= 4
        {
            pieces.push(password.to_owned());
        }
    }
    let mut pieces = vec![userinfo.to_owned()];
    add_password(userinfo, &mut pieces);
    if let Some(decoded) = percent_decode(userinfo)
        && decoded != userinfo
        && !decoded.is_empty()
    {
        // Push the decoded userinfo before its password so a password that
        // contains `@` leaves the username in the set too.
        pieces.push(decoded.clone());
        add_password(&decoded, &mut pieces);
    }
    pieces
}

fn proxy_variable(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower != "no_proxy" && lower.ends_with("_proxy")
}

pub(super) fn redact_text_against(
    config: &ServerConfig,
    text: &str,
    inherited: &[(String, String)],
) -> String {
    fn sensitive_key(key: &str) -> bool {
        let upper = key.to_ascii_uppercase();
        [
            "SECRET",
            "TOKEN",
            "PASSWORD",
            "KEY",
            "CREDENTIAL",
            "AUTH",
            "COOKIE",
            "PRIVATE",
        ]
        .iter()
        .any(|marker| upper.contains(marker))
    }
    fn credential_value(value: &str) -> bool {
        if value.len() < 24 || value.chars().any(char::is_whitespace) {
            return false;
        }
        // Paths and URLs are structured locations, not opaque credentials.
        if value.contains(['/', '\\']) {
            return false;
        }
        let has_lower = value
            .chars()
            .any(|character| character.is_ascii_lowercase());
        let has_upper = value
            .chars()
            .any(|character| character.is_ascii_uppercase());
        let has_digit = value.chars().any(|character| character.is_ascii_digit());
        let distinct = value
            .chars()
            .collect::<std::collections::HashSet<_>>()
            .len();
        has_digit && (has_lower || has_upper) && distinct >= 12
    }
    let mut clean = text.to_owned();
    for (key, value) in &config.env {
        if value.is_empty() {
            continue;
        }
        if sensitive_key(key) || credential_value(value) {
            clean = clean.replace(value, "[redacted]");
        }
        for piece in url_credentials(value, proxy_variable(key)) {
            clean = clean.replace(&piece, "[redacted]");
        }
    }
    // A configured command inherits the safe environment's proxy variables
    // without seeing them in `config.env`; a result that echoes its own
    // environment must still never expose their embedded credentials.
    for (key, value) in inherited {
        if value.is_empty() || !proxy_variable(key) {
            continue;
        }
        for piece in url_credentials(value, true) {
            clean = clean.replace(&piece, "[redacted]");
        }
    }
    clean
}

pub(super) fn redact_failure(config: &ServerConfig, message: String) -> String {
    let inherited = inherited_proxy_environment();
    redact_failure_against(config, message, &inherited)
}

pub(super) fn redact_failure_against(
    config: &ServerConfig,
    message: String,
    inherited: &[(String, String)],
) -> String {
    let clean = redact_text_against(config, &message, inherited);
    if clean.len() > MAX_RESULT_TEXT_BYTES {
        MCP_OMITTED_TEXT.to_owned()
    } else {
        clean
    }
}
