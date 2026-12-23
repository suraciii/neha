//! The built-in web tools: `web_search` and `web_fetch`.
//!
//! Both are Space-served, read-only tools: neither runs on a Computer, so
//! neither asks for a Computer approval or records a Computer Action. The
//! Space routes searches to the active web provider and reads pages through
//! its SSRF-rejecting fetcher; the loop only validates the arguments.

use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;

use super::SpaceCall;

/// The largest a `web_search` query may be, in characters.
pub const MAX_WEB_QUERY_CHARS: usize = 500;

/// The largest a `web_fetch` URL may be, in bytes.
///
/// The approval gate reads the same limit, so a URL the Model may send is
/// never one the gate or the fetcher has to truncate.
pub const MAX_WEB_URL_BYTES: usize = 8 * 1024;

/// The characters a `web_fetch` returns when the call names no `max_chars`.
pub const DEFAULT_WEB_FETCH_CHARS: usize = 12_000;

/// The most characters one `web_fetch` may ask for.
pub const MAX_WEB_FETCH_CHARS: usize = 40_000;

/// The validated shape of one `web_fetch` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFetchTarget {
    /// The trimmed URL to read.
    pub url: String,
    /// The lowercased host without its port or brackets.
    pub host: String,
}

/// Validates one `web_fetch` URL and returns its trimmed form and host.
///
/// Only `http://` and `https://` URLs are accepted, a URL with embedded
/// credentials is refused, and the length stays inside [`MAX_WEB_URL_BYTES`].
/// The host is the exact normalized host the approval gate compares with the
/// grounded hosts, so the fetcher and the gate always judge the same site.
pub fn validate_web_fetch_url(raw: &str) -> Result<WebFetchTarget, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("web_fetch needs a URL".to_owned());
    }
    if url.len() > MAX_WEB_URL_BYTES {
        return Err(format!(
            "the web_fetch URL is larger than {MAX_WEB_URL_BYTES} bytes"
        ));
    }
    if url
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("the web_fetch URL contains whitespace or control characters".to_owned());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("web_fetch accepts only an http:// or https:// URL".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("web_fetch accepts only an http:// or https:// URL".to_owned());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err("the web_fetch URL names no host".to_owned());
    }
    // A userinfo part is how a URL smuggles credentials or shifts the real
    // host past the reader, so any `@` in the authority is refused.
    if authority.contains('@') {
        return Err("web_fetch refuses a URL with embedded credentials".to_owned());
    }
    let host = if let Some(inner) = authority.strip_prefix('[') {
        let Some((inner, _)) = inner.split_once(']') else {
            return Err("the web_fetch URL is malformed".to_owned());
        };
        inner
    } else {
        authority
            .split_once(':')
            .map_or(authority, |(host, _)| host)
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("the web_fetch URL names no host".to_owned());
    }
    Ok(WebFetchTarget {
        url: url.to_owned(),
        host,
    })
}

/// The arguments of one `web_search` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebSearchArguments {
    query: String,
}

/// The arguments of one `web_fetch` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebFetchArguments {
    url: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    max_chars: Option<usize>,
}

/// Returns the schemas of the two web tools, in offer order.
#[must_use]
pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: super::WEB_SEARCH.to_owned(),
            description: "Search the public web for current information and return titles, \
                          URLs, and snippets. Use it when the user asks about recent events or \
                          facts beyond what you know."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "What to search for, in your own words.",
                        "minLength": 1,
                        "maxLength": MAX_WEB_QUERY_CHARS
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: super::WEB_FETCH.to_owned(),
            description: "Read one public web page as clean Markdown. Use a URL from a search \
                          result, the user's message, or a well-known public site (such as an \
                          official homepage, documentation, or public feed) when the user asks \
                          about it. Private network addresses, redirected logins, and binaries \
                          are refused."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The http:// or https:// page to read.",
                        "maxLength": MAX_WEB_URL_BYTES
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "The character offset to continue reading from. Defaults to 0."
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_WEB_FETCH_CHARS,
                        "description": "How many characters to return, up to 40000. Defaults to 12000."
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Parses one `web_search` or `web_fetch` argument object.
pub fn parse(name: &str, arguments: &str) -> Result<SpaceCall, String> {
    match name {
        super::WEB_SEARCH => {
            let arguments: WebSearchArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let query = arguments.query.trim().to_owned();
            if query.is_empty() {
                return Err("web_search needs a query".to_owned());
            }
            if query.chars().count() > MAX_WEB_QUERY_CHARS {
                return Err(format!(
                    "the web_search query is larger than {MAX_WEB_QUERY_CHARS} characters"
                ));
            }
            Ok(SpaceCall::WebSearch { query })
        }
        super::WEB_FETCH => {
            let arguments: WebFetchArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let target = validate_web_fetch_url(&arguments.url)?;
            if let Some(max_chars) = arguments.max_chars
                && !(1..=MAX_WEB_FETCH_CHARS).contains(&max_chars)
            {
                return Err(format!(
                    "max_chars must be between 1 and {MAX_WEB_FETCH_CHARS}"
                ));
            }
            Ok(SpaceCall::WebFetch {
                url: target.url,
                offset: arguments.offset,
                max_chars: arguments.max_chars,
            })
        }
        _ => Err(format!("{name} is not a web tool")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        DEFAULT_WEB_FETCH_CHARS, MAX_WEB_FETCH_CHARS, MAX_WEB_URL_BYTES, validate_web_fetch_url,
    };
    use crate::tools::{Call, SpaceCall, WEB_FETCH, WEB_SEARCH, is_computer, parse};

    #[test]
    fn web_fetch_accepts_only_public_style_http_urls() {
        let target = validate_web_fetch_url("  https://Example.COM:8443/a?b=1  ").unwrap();
        assert_eq!(target.url, "https://Example.COM:8443/a?b=1");
        assert_eq!(target.host, "example.com");
        assert!(validate_web_fetch_url("http://[::1]:8080/x").is_ok());
        assert!(validate_web_fetch_url("not a url").is_err());
        assert!(validate_web_fetch_url("ftp://example.com/x").is_err());
        assert!(validate_web_fetch_url("file:///etc/passwd").is_err());
        assert!(validate_web_fetch_url("https://user:pass@example.com/x").is_err());
        assert!(validate_web_fetch_url("https://user@example.com/x").is_err());
        assert!(validate_web_fetch_url("https:///x").is_err());
        assert!(
            validate_web_fetch_url(&format!(
                "https://example.com/{}",
                "a".repeat(MAX_WEB_URL_BYTES)
            ))
            .is_err()
        );
        assert!(validate_web_fetch_url("https://example.com/a b").is_err());
    }

    #[test]
    fn web_tools_parse_into_space_calls_with_bounded_arguments() {
        let specs = super::specs();
        assert_eq!(
            specs
                .iter()
                .map(|spec| spec.name.as_str())
                .collect::<Vec<_>>(),
            [WEB_SEARCH, WEB_FETCH]
        );
        assert!(!is_computer(WEB_SEARCH));
        assert!(!is_computer(WEB_FETCH));
        let Call::Space(SpaceCall::WebSearch { query }) =
            parse(WEB_SEARCH, r#"{"query":"  rust news  "}"#).unwrap()
        else {
            panic!("a web_search call is served by the Space");
        };
        assert_eq!(query, "rust news");
        assert!(parse(WEB_SEARCH, r#"{"query":"   "}"#).is_err());
        assert!(parse(WEB_SEARCH, r#"{"query":"x","extra":1}"#).is_err());
        assert!(
            parse(
                WEB_SEARCH,
                &json!({"query": "x".repeat(super::MAX_WEB_QUERY_CHARS + 1)}).to_string()
            )
            .is_err()
        );

        let Call::Space(SpaceCall::WebFetch {
            url,
            offset,
            max_chars,
        }) = parse(
            WEB_FETCH,
            r#"{"url":"https://example.com/a","offset":10,"max_chars":100}"#,
        )
        .unwrap()
        else {
            panic!("a web_fetch call is served by the Space");
        };
        assert_eq!(url, "https://example.com/a");
        assert_eq!(offset, Some(10));
        assert_eq!(max_chars, Some(100));
        assert!(
            parse(
                WEB_FETCH,
                &json!({"url": "https://example.com/", "max_chars": MAX_WEB_FETCH_CHARS + 1})
                    .to_string()
            )
            .is_err()
        );
        assert!(parse(WEB_FETCH, r#"{"url":"https://user:pw@example.com/"}"#).is_err());
        assert!(
            parse(
                WEB_FETCH,
                &json!({"url": format!("https://example.com/{}", "a".repeat(MAX_WEB_URL_BYTES))})
                    .to_string()
            )
            .is_err()
        );
        assert_eq!(DEFAULT_WEB_FETCH_CHARS, 12_000);
    }
}
