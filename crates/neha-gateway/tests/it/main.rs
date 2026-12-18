//! Gateway integration tests use one binary and real TCP listeners.

mod pools;
mod resilience;
mod routing;
#[cfg(target_os = "linux")]
mod streaming;
mod support;
mod websocket;

/// Shared plain-HTTP loopback client for gateway integration tests (skips
/// system root CA loading while failing closed on HTTPS).
pub(crate) fn http_client() -> reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("loopback HTTP client")
    });
    CLIENT.clone()
}
