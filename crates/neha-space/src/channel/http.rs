//! The outbound HTTP pool the channel speaks through.
//!
//! The WeChat API and its CDN are public HTTPS endpoints. The pool refuses
//! redirects and resolves only public addresses, so a server-supplied URL
//! cannot steer a request into a private network or a cloud metadata service.

use std::sync::Arc;
use std::time::Duration;

use neha_channel::ChannelError;

use crate::net::EgressResolver;

/// Builds the one client every channel request uses.
///
/// `NEHA_CHANNEL_WEIXIN_PROXY` gives an operator a dedicated egress proxy for
/// multi-tenant WeChat traffic without a code change. A configured proxy
/// resolves the destination itself, so the public-address resolver applies to
/// direct traffic and the proxy hop is the operator's policy. An unparseable
/// proxy value fails the build instead of silently switching to direct egress:
/// a deployment that requires the proxy must never bypass it.
pub fn build_http_client() -> Result<reqwest::Client, ChannelError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(EgressResolver::with_allowlist(
            cfg!(any(test, feature = "test-support")),
            Arc::<[crate::net::OutboundAllowEntry]>::from([]),
        )));
    if let Ok(proxy) = std::env::var("NEHA_CHANNEL_WEIXIN_PROXY") {
        let proxy = proxy.trim();
        if !proxy.is_empty() {
            builder = builder.proxy(proxy_from(proxy)?);
        }
    }
    builder.build().map_err(|error| {
        ChannelError::Config(format!("the channel HTTP pool could not be built: {error}"))
    })
}

/// Parses the operator's proxy value, refusing anything reqwest cannot use.
fn proxy_from(value: &str) -> Result<reqwest::Proxy, ChannelError> {
    reqwest::Proxy::all(value).map_err(|error| {
        ChannelError::Config(format!(
            "NEHA_CHANNEL_WEIXIN_PROXY is not a valid proxy URL: {error}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_proxy_is_refused_instead_of_falling_back_to_direct_egress() {
        // A bare word is not a proxy URL; the build must fail closed rather
        // than reach WeChat directly.
        assert!(matches!(
            proxy_from("not a proxy"),
            Err(ChannelError::Config(_))
        ));
        assert!(proxy_from("http://127.0.0.1:8080").is_ok());
        assert!(proxy_from("socks5h://proxy.example:1080").is_ok());
    }
}
