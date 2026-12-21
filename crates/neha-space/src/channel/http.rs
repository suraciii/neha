//! The outbound HTTP pool each channel speaks through.
//!
//! External channel APIs are public HTTPS endpoints. Every channel client
//! disables redirects and follows the deployment's outbound egress policy:
//! `NEHA_CHANNEL_WEIXIN_PROXY` (or `NEHA_CHANNEL_TELEGRAM_PROXY` for Telegram),
//! then `NEHA_OUTBOUND_PROXY`, then `allow_private_endpoints` and
//! `NEHA_OUTBOUND_ALLOWLIST`. A Local desktop deployment keeps standard host
//! resolution and ambient proxies so Fake-IP TUN proxies and VPNs work, while
//! a multi-Space deployment with `allow_private_endpoints = false` resolves
//! only public addresses (and any explicit allowlist).

use std::ffi::OsString;
use std::time::Duration;

use neha_channel::{ChannelError, ChannelKind};

use crate::config::SecurityPolicy;

fn proxy_env_var(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Weixin => "NEHA_CHANNEL_WEIXIN_PROXY",
        ChannelKind::Telegram => "NEHA_CHANNEL_TELEGRAM_PROXY",
    }
}

/// Builds the HTTP client one WeChat channel uses under `security`.
pub fn build_http_client(security: &SecurityPolicy) -> Result<reqwest::Client, ChannelError> {
    build_http_client_for(ChannelKind::Weixin, security)
}

/// Builds the HTTP client one channel kind uses under `security`.
///
/// `NEHA_CHANNEL_WEIXIN_PROXY` and `NEHA_CHANNEL_TELEGRAM_PROXY` let an
/// operator route each channel through a dedicated egress proxy without a code
/// change. A non-UTF-8 or unparseable proxy value fails closed instead of
/// silently switching to direct egress.
pub fn build_http_client_for(
    kind: ChannelKind,
    security: &SecurityPolicy,
) -> Result<reqwest::Client, ChannelError> {
    let var = proxy_env_var(kind);
    let channel_proxy = channel_proxy_from_os(var, std::env::var_os(var))?;
    build_http_client_with_proxy(var, security, channel_proxy.as_deref())
}

fn channel_proxy_from_os(
    var: &str,
    value: Option<OsString>,
) -> Result<Option<String>, ChannelError> {
    let Some(value) = value else {
        return Ok(None);
    };
    value
        .into_string()
        .map(Some)
        .map_err(|_| ChannelError::Config(format!("{var} is not valid UTF-8")))
}

fn build_http_client_with_proxy(
    var: &str,
    security: &SecurityPolicy,
    channel_proxy: Option<&str>,
) -> Result<reqwest::Client, ChannelError> {
    let builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none());
    let builder = match channel_proxy
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(proxy) => builder.no_proxy().proxy(proxy_from(var, proxy)?),
        None => crate::net::apply_outbound_policy(builder, security, false).map_err(|error| {
            ChannelError::Config(format!(
                "NEHA_OUTBOUND_PROXY is not a valid proxy URL: {error}"
            ))
        })?,
    };
    builder.build().map_err(|error| {
        ChannelError::Config(format!("the channel HTTP pool could not be built: {error}"))
    })
}

/// Parses the operator's proxy value, refusing anything reqwest cannot use.
fn proxy_from(var: &str, value: &str) -> Result<reqwest::Proxy, ChannelError> {
    reqwest::Proxy::all(value)
        .map_err(|error| ChannelError::Config(format!("{var} is not a valid proxy URL: {error}")))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::routing::get;

    use super::*;

    #[test]
    fn an_invalid_proxy_is_refused_instead_of_falling_back_to_direct_egress() {
        // A bare word is not a proxy URL; the build must fail closed rather
        // than reach external APIs directly.
        assert!(matches!(
            proxy_from("NEHA_CHANNEL_WEIXIN_PROXY", "not a proxy"),
            Err(ChannelError::Config(_))
        ));
        assert!(proxy_from("NEHA_CHANNEL_WEIXIN_PROXY", "http://127.0.0.1:8080").is_ok());
        assert!(
            proxy_from(
                "NEHA_CHANNEL_TELEGRAM_PROXY",
                "socks5h://proxy.example:1080"
            )
            .is_ok()
        );

        let policy = SecurityPolicy::default();
        assert!(matches!(
            build_http_client_with_proxy("NEHA_CHANNEL_WEIXIN_PROXY", &policy, Some("not a proxy")),
            Err(ChannelError::Config(_))
        ));
    }

    #[test]
    fn invalid_deployment_outbound_proxy_fails_closed() {
        let policy = SecurityPolicy {
            outbound_proxy: Some(Arc::from("not a proxy")),
            ..SecurityPolicy::default()
        };
        assert!(matches!(
            build_http_client_with_proxy("NEHA_CHANNEL_WEIXIN_PROXY", &policy, None),
            Err(ChannelError::Config(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_channel_proxy_fails_closed() {
        use std::os::unix::ffi::OsStringExt as _;

        let raw = OsString::from_vec(vec![0xff, 0xfe]);
        assert!(matches!(
            channel_proxy_from_os("NEHA_CHANNEL_TELEGRAM_PROXY", Some(raw)),
            Err(ChannelError::Config(_))
        ));
    }

    #[tokio::test]
    async fn channel_client_honors_egress_policy_proxies_and_redirect_denial() {
        // Bind a local listener that serves both direct requests and plain
        // HTTP proxy requests with a redirect so we can verify:
        // 1. strict direct egress blocks DNS resolution of `localhost`,
        // 2. configured proxies (channel-specific or deployment-wide) resolve
        //    `localhost` without being wrapped in `EgressResolver` and keep
        //    redirects disabled, and
        // 3. local deployments (`allow_private_endpoints = true`) resolve
        //    `localhost` and keep redirects disabled.
        let app = Router::new().fallback(get(|| async {
            axum::response::Redirect::temporary("/target")
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let strict = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };
        let strict_direct =
            build_http_client_with_proxy("NEHA_CHANNEL_WEIXIN_PROXY", &strict, None).unwrap();
        let blocked = strict_direct
            .get(format!("http://localhost:{port}/check"))
            .send()
            .await
            .expect_err("strict direct egress must block localhost DNS resolution");
        assert!(crate::net::find_policy_error(&blocked).is_some());

        // Channel-specific proxy hop resolves `localhost` even under strict
        // egress and keeps redirects disabled.
        let proxy_url = format!("http://localhost:{port}");
        let via_channel_proxy =
            build_http_client_with_proxy("NEHA_CHANNEL_WEIXIN_PROXY", &strict, Some(&proxy_url))
                .unwrap();
        let proxied = via_channel_proxy
            .get("http://example.invalid/check")
            .send()
            .await
            .unwrap();
        assert!(proxied.status().is_redirection());

        // Deployment-wide `NEHA_OUTBOUND_PROXY` behaves the same when no
        // channel-specific proxy is set.
        let strict_with_outbound_proxy = SecurityPolicy {
            allow_private_endpoints: false,
            outbound_proxy: Some(Arc::from(proxy_url.as_str())),
            ..SecurityPolicy::default()
        };
        let via_outbound_proxy = build_http_client_with_proxy(
            "NEHA_CHANNEL_WEIXIN_PROXY",
            &strict_with_outbound_proxy,
            None,
        )
        .unwrap();
        let proxied = via_outbound_proxy
            .get("http://example.invalid/check")
            .send()
            .await
            .unwrap();
        assert!(proxied.status().is_redirection());

        // Local deployments allow host-resolved private endpoints while keeping
        // redirects disabled (skip only if the shell sets an ambient HTTP proxy
        // that would legitimately intercept `localhost`).
        let ambient_proxy = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
            .into_iter()
            .any(|name| {
                std::env::var_os(name)
                    .is_some_and(|value| !value.to_string_lossy().trim().is_empty())
            });
        if !ambient_proxy {
            let local = build_http_client_with_proxy(
                "NEHA_CHANNEL_WEIXIN_PROXY",
                &SecurityPolicy::default(),
                None,
            )
            .unwrap();
            let redirected = local
                .get(format!("http://localhost:{port}/check"))
                .send()
                .await
                .unwrap();
            assert!(redirected.status().is_redirection());
        }

        server.abort();
    }
}
