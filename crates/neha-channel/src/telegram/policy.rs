//! The outbound URL policy of the Telegram channel.
//!
//! Every request target must be HTTPS on `api.telegram.org`, with no userinfo,
//! query, path, or fragment on the base URL. The only exception is a loopback
//! HTTP/HTTPS target, available exclusively to tests and the `test-support`
//! feature.

use std::fmt;

use reqwest::Url;

/// Why a URL or file path is not a permitted Telegram target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UrlPolicyError {
    Parse,
    MissingHost,
    UserInfo,
    Scheme,
    Host,
    Query,
    Path,
    Fragment,
    InvalidFilePath,
}

impl fmt::Display for UrlPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Parse => "the value is not a valid URL",
            Self::MissingHost => "the URL names no host",
            Self::UserInfo => "the URL carries credentials",
            Self::Scheme => "the URL is not HTTPS",
            Self::Host => "the URL host is not api.telegram.org",
            Self::Query => "the base URL carries a query string",
            Self::Path => "the base URL carries a path",
            Self::Fragment => "the URL carries a fragment",
            Self::InvalidFilePath => "the Telegram file path is invalid",
        })
    }
}

/// Validates a Telegram Bot API base URL.
pub(crate) fn check_base_url(raw: &str, allow_loopback: bool) -> Result<Url, UrlPolicyError> {
    let url = Url::parse(raw).map_err(|_| UrlPolicyError::Parse)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlPolicyError::UserInfo);
    }
    let host = url
        .host_str()
        .ok_or(UrlPolicyError::MissingHost)?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(UrlPolicyError::MissingHost);
    }
    if url.query().is_some() {
        return Err(UrlPolicyError::Query);
    }
    if url.fragment().is_some() {
        return Err(UrlPolicyError::Fragment);
    }
    if url.path() != "/" {
        return Err(UrlPolicyError::Path);
    }
    if allow_loopback && is_loopback_host(&host) {
        return match url.scheme() {
            "http" | "https" => Ok(url),
            _ => Err(UrlPolicyError::Scheme),
        };
    }
    if url.scheme() != "https" {
        return Err(UrlPolicyError::Scheme);
    }
    if host != "api.telegram.org" || url.port().is_some() {
        return Err(UrlPolicyError::Host);
    }
    Ok(url)
}

/// Validates a Telegram `getFile` relative `file_path` before assembling the
/// `/file/bot<token>/<file_path>` download URL.
pub(crate) fn check_file_path(path: &str) -> Result<&str, UrlPolicyError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('?')
        || path.contains('#')
        || path.chars().any(char::is_control)
    {
        return Err(UrlPolicyError::InvalidFilePath);
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(UrlPolicyError::InvalidFilePath);
        }
    }
    Ok(path)
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost"
}
