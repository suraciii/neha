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
}
