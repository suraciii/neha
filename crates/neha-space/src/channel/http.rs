//! The outbound HTTP pool the channel speaks through.
//!
//! The WeChat API and its CDN are public HTTPS endpoints. The pool refuses
//! redirects and resolves only public addresses, so a server-supplied URL
//! cannot steer a request into a private network or a cloud metadata service.

use std::sync::Arc;
use std::time::Duration;

use crate::net::EgressResolver;

/// Builds the one client every channel request uses.
///
/// `NEHA_CHANNEL_WEIXIN_PROXY` gives an operator a dedicated egress proxy for
/// multi-tenant WeChat traffic without a code change. A configured proxy
/// resolves the destination itself, so the public-address resolver applies to
/// direct traffic and the proxy hop is the operator's policy.
pub fn build_http_client() -> Result<reqwest::Client, String> {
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
            match reqwest::Proxy::all(proxy) {
                Ok(proxy) => builder = builder.proxy(proxy),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.proxy_invalid",
                        error_kind = "config",
                        "the channel egress proxy is not a valid proxy URL; direct egress is used"
                    );
                    let _ = error;
                }
            }
        }
    }
    builder
        .build()
        .map_err(|error| format!("the channel HTTP pool could not be built: {error}"))
}
