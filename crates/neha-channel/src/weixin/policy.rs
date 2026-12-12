//! The outbound URL policy of the WeChat channel.
//!
//! Every request target -- including a media URL the server supplies -- must be
//! HTTPS on a WeChat host. A request that fails the check is never sent. The
//! only exception is a loopback HTTP target, available to this crate's tests
//! and to an out-of-crate test suite through the `test-support` feature.

use std::fmt;

use reqwest::Url;

/// Why a URL is not a permitted channel target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UrlPolicyError {
    /// The value is not a parseable URL.
    Parse,
    /// The URL names no host.
    MissingHost,
    /// The URL carries a username or password.
    UserInfo,
    /// The scheme is not HTTPS.
    Scheme,
    /// The host is not a WeChat host.
    Host,
    /// A base URL carries a query string.
    Query,
    /// A base URL carries a path.
    Path,
    /// The URL carries a fragment.
    Fragment,
}

impl fmt::Display for UrlPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Parse => "the value is not a valid URL",
            Self::MissingHost => "the URL names no host",
            Self::UserInfo => "the URL carries credentials",
            Self::Scheme => "the URL is not HTTPS",
            Self::Host => "the URL host is not a WeChat host",
            Self::Query => "the base URL carries a query string",
            Self::Path => "the base URL carries a path",
            Self::Fragment => "the URL carries a fragment",
        })
    }
}

/// Validates a request target.
pub(crate) fn check_url(raw: &str, allow_loopback: bool) -> Result<Url, UrlPolicyError> {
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
    if allow_loopback && is_loopback_host(&host) {
        return match url.scheme() {
            "http" | "https" => Ok(url),
            _ => Err(UrlPolicyError::Scheme),
        };
    }
    if url.scheme() != "https" {
        return Err(UrlPolicyError::Scheme);
    }
    if !is_allowed_host(&host) {
        return Err(UrlPolicyError::Host);
    }
    if url.fragment().is_some() {
        return Err(UrlPolicyError::Fragment);
    }
    Ok(url)
}

/// Validates a configured base URL, which may not carry a query or fragment.
pub(crate) fn check_base_url(raw: &str, allow_loopback: bool) -> Result<Url, UrlPolicyError> {
    let url = check_url(raw, allow_loopback)?;
    if url.query().is_some() {
        return Err(UrlPolicyError::Query);
    }
    if url.fragment().is_some() {
        return Err(UrlPolicyError::Fragment);
    }
    Ok(url)
}

/// Validates a server-issued API origin.
///
/// A login hands out a bare origin. A value that names its own path could
/// redirect later requests to a different endpoint on the same host, so it is
/// refused rather than normalized.
pub(crate) fn check_origin(raw: &str, allow_loopback: bool) -> Result<Url, UrlPolicyError> {
    let url = check_base_url(raw, allow_loopback)?;
    if url.path() != "/" {
        return Err(UrlPolicyError::Path);
    }
    Ok(url)
}

/// Validates the bare host a login redirect points later polls at.
///
/// The host must not carry its own scheme, path, query, fragment, or
/// credentials; only the value is returned, so the caller can build the URL.
pub(crate) fn check_redirect_host(
    raw: &str,
    allow_loopback: bool,
) -> Result<String, UrlPolicyError> {
    let host = raw.trim();
    if host.is_empty() {
        return Err(UrlPolicyError::MissingHost);
    }
    if host.contains(['/', '?', '#', '@', '\\']) || host.contains(char::is_whitespace) {
        return Err(UrlPolicyError::Parse);
    }
    check_origin(&format!("https://{host}"), allow_loopback)?;
    Ok(host.to_owned())
}

/// Returns whether a host belongs to WeChat.
fn is_allowed_host(host: &str) -> bool {
    host == "weixin.qq.com"
        || host.ends_with(".weixin.qq.com")
        || host == "qq.com"
        || host.ends_with(".qq.com")
}

/// Returns whether a host is the loopback interface.
fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wechat_https_hosts_are_permitted() {
        for target in [
            "https://ilinkai.weixin.qq.com/ilink/bot/getupdates",
            "https://weixin.qq.com/",
            "https://novac2c.cdn.weixin.qq.com/c2c/download?encrypted_query_param=x",
            "https://idc-3.weixin.qq.com/ilink/bot/sendmessage",
            "https://qq.com/",
            "https://cdn.qq.com/file",
        ] {
            assert!(check_url(target, false).is_ok(), "{target}");
        }
    }

    #[test]
    fn foreign_plain_and_credentialed_targets_are_refused() {
        assert_eq!(
            check_url("http://ilinkai.weixin.qq.com/", false).unwrap_err(),
            UrlPolicyError::Scheme
        );
        assert_eq!(
            check_url("https://evil.example.com/", false).unwrap_err(),
            UrlPolicyError::Host
        );
        assert_eq!(
            check_url("https://weixin.qq.com.evil.example.com/", false).unwrap_err(),
            UrlPolicyError::Host
        );
        assert_eq!(
            check_url("https://user:secret@weixin.qq.com/", false).unwrap_err(),
            UrlPolicyError::UserInfo
        );
        assert_eq!(
            check_url("https://weixin.qq.com/#fragment", false).unwrap_err(),
            UrlPolicyError::Fragment
        );
        assert_eq!(
            check_url("not a url", false).unwrap_err(),
            UrlPolicyError::Parse
        );
    }

    #[test]
    fn loopback_is_permitted_only_when_asked_for() {
        assert_eq!(
            check_url("http://127.0.0.1:8080/", false).unwrap_err(),
            UrlPolicyError::Scheme
        );
        assert!(check_url("http://127.0.0.1:8080/", true).is_ok());
        assert!(check_url("http://localhost:8080/", true).is_ok());
        assert_eq!(
            check_url("http://192.168.1.10/", true).unwrap_err(),
            UrlPolicyError::Scheme
        );
        assert_eq!(
            check_base_url("https://weixin.qq.com/?query=1", false).unwrap_err(),
            UrlPolicyError::Query
        );
    }

    #[test]
    fn server_issued_origins_must_be_a_bare_wechat_origin() {
        assert!(check_origin("https://idc-1.weixin.qq.com", false).is_ok());
        assert!(check_origin("https://idc-1.weixin.qq.com/", false).is_ok());
        for (target, expected) in [
            ("http://idc-1.weixin.qq.com", UrlPolicyError::Scheme),
            ("https://evil.example.com", UrlPolicyError::Host),
            (
                "https://weixin.qq.com.evil.example.com",
                UrlPolicyError::Host,
            ),
            ("https://idc-1.weixin.qq.com/ilink", UrlPolicyError::Path),
            (
                "https://idc-1.weixin.qq.com/?token=x",
                UrlPolicyError::Query,
            ),
            ("idc-1.weixin.qq.com", UrlPolicyError::Parse),
        ] {
            assert_eq!(
                check_origin(target, false).unwrap_err(),
                expected,
                "{target}"
            );
        }
        assert!(check_origin("http://127.0.0.1:8080", true).is_ok());
    }

    #[test]
    fn redirect_hosts_must_be_a_bare_wechat_host() {
        assert_eq!(
            check_redirect_host(" idc-9.weixin.qq.com ", false).as_deref(),
            Ok("idc-9.weixin.qq.com")
        );
        for target in [
            "https://idc-9.weixin.qq.com",
            "idc-9.weixin.qq.com/path",
            "idc-9.weixin.qq.com?x=1",
            "idc-9.weixin.qq.com#fragment",
            "user@idc-9.weixin.qq.com",
            "idc-9.weixin.qq.com\\path",
            "idc 9.weixin.qq.com",
            "evil.example.com",
            "weixin.qq.com.evil.example.com",
            "not a host",
        ] {
            assert!(check_redirect_host(target, false).is_err(), "{target}");
        }
        assert!(check_redirect_host("127.0.0.1:9000", true).is_ok());
    }
}
