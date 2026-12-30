//! Relay URL rules shared by `neha serve --relay` and the Desktop settings.
//!
//! One module owns what a relay address means: the `official` alias, the
//! origin-only shape accepted on the command line, and the external HTTPS
//! origin a laptop publishes as `<slug>.<relay-domain>`.

use thiserror::Error;
use url::{Host, Url};

/// The official hosted relay origin, when this build names one.
///
/// The plan keeps self-hosted relays first, so the alias is deliberately not
/// prefilled with a domain that does not serve yet. When an official relay is
/// deployed, set this constant; `--relay official` then resolves to it and
/// every other rule stays unchanged.
pub const OFFICIAL_RELAY_URL: Option<&str> = None;

/// A relay address that cannot be used.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RelayUrlError {
    /// `--relay official` was requested but this build has no official relay.
    #[error("the official Neha relay is not configured in this build; pass the relay URL")]
    OfficialUnavailable,
    /// The value was empty.
    #[error("the relay URL is empty")]
    Empty,
    /// The value was not a URL.
    #[error("the relay URL is not valid: {0}")]
    Invalid(String),
    /// The scheme was not HTTPS.
    #[error("the relay URL must use https")]
    Scheme,
    /// The URL carried a path, query, fragment, or credentials.
    #[error("the relay URL must be one origin with no path, query, fragment, or credentials")]
    NotOrigin,
    /// A subdomain origin cannot be built from an IP address.
    #[error("the relay URL must name a DNS host, not an IP address")]
    NotDnsHost,
}

/// Resolves one `--relay` value.
///
/// `official` resolves through [`OFFICIAL_RELAY_URL`]; every other value is a
/// relay origin. A bare host defaults to https.
pub fn parse_relay_url(value: &str) -> Result<Url, RelayUrlError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(RelayUrlError::Empty);
    }
    if value.eq_ignore_ascii_case("official") {
        let official = OFFICIAL_RELAY_URL.ok_or(RelayUrlError::OfficialUnavailable)?;
        return parse_relay_url(official);
    }
    let owned;
    let candidate = if value.contains("://") {
        value
    } else {
        owned = format!("https://{value}");
        &owned
    };
    let url = Url::parse(candidate).map_err(|error| RelayUrlError::Invalid(error.to_string()))?;
    if url.scheme() != "https" {
        return Err(RelayUrlError::Scheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RelayUrlError::NotOrigin);
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(RelayUrlError::NotOrigin);
    }
    if url.host_str().is_none() {
        return Err(RelayUrlError::Invalid("no host".to_owned()));
    }
    Ok(url)
}

/// Returns the external HTTPS origin a laptop serves for one slug.
///
/// The origin names `<slug>.<relay-url-host>`, preserving an explicit
/// non-default port from the relay URL so a local test relay on `:8443` works
/// without a second rule.
pub fn relay_external_origin(relay_url: &Url, slug: &str) -> Result<String, RelayUrlError> {
    let Some(Host::Domain(host)) = relay_url.host() else {
        return Err(RelayUrlError::NotDnsHost);
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let port = relay_url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    Ok(format!("https://{slug}.{host}{port}"))
}

/// Returns the normalized `host[:port]` a relay must name in its challenge.
///
/// IP-literal URLs return `None`: they are test-only addresses with no DNS
/// relay domain to compare against.
#[must_use]
pub fn relay_domain_authority(relay_url: &Url) -> Option<String> {
    let Some(Host::Domain(host)) = relay_url.host() else {
        return None;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let port = relay_url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    Some(format!("{host}{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_official_alias_uses_the_single_official_constant() {
        let expected = match OFFICIAL_RELAY_URL {
            Some(url) => Ok(parse_relay_url(url).unwrap()),
            None => Err(RelayUrlError::OfficialUnavailable),
        };
        assert_eq!(parse_relay_url("official"), expected);
        assert_eq!(parse_relay_url("OFFICIAL"), expected);
    }

    #[test]
    fn a_bare_or_trailing_host_becomes_an_https_origin() {
        assert_eq!(
            parse_relay_url("relay.example.com").unwrap().as_str(),
            "https://relay.example.com/"
        );
        assert_eq!(
            parse_relay_url("https://relay.example.com")
                .unwrap()
                .as_str(),
            "https://relay.example.com/"
        );
        assert!(parse_relay_url("http://relay.example.com").is_err());
        assert!(parse_relay_url("http://127.0.0.1:8080").is_err());
    }

    #[test]
    fn only_one_origin_without_credentials_is_accepted() {
        for bad in [
            "https://relay.example.com/path",
            "https://relay.example.com/?q=1",
            "https://relay.example.com/#x",
            "https://user:pass@relay.example.com",
            "ftp://relay.example.com",
            "",
        ] {
            assert!(parse_relay_url(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn the_external_origin_adds_the_slug_and_keeps_an_explicit_port() {
        let url = parse_relay_url("https://relay.example.com").unwrap();
        assert_eq!(
            relay_external_origin(&url, "abcdefghijklmnop").unwrap(),
            "https://abcdefghijklmnop.relay.example.com"
        );
        let local = parse_relay_url("https://relay.localhost:8443").unwrap();
        assert_eq!(
            relay_external_origin(&local, "abcdefghijklmnop").unwrap(),
            "https://abcdefghijklmnop.relay.localhost:8443"
        );
        let ip = parse_relay_url("https://127.0.0.1:8080").unwrap();
        assert!(relay_external_origin(&ip, "abcdefghijklmnop").is_err());
        let ipv6 = parse_relay_url("https://[::1]:8443").unwrap();
        assert_eq!(
            relay_external_origin(&ipv6, "abcdefghijklmnop"),
            Err(RelayUrlError::NotDnsHost)
        );
        assert_eq!(relay_domain_authority(&ipv6), None);
        assert_eq!(
            relay_domain_authority(&local).as_deref(),
            Some("relay.localhost:8443")
        );
        assert_eq!(
            relay_domain_authority(&url).as_deref(),
            Some("relay.example.com")
        );
    }
}
