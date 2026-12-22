//! Fetches a public Bot template link for preview and import.
//!
//! A template link is untrusted input: the URL and every redirect it answers
//! are checked against the deployment's outbound policy before each request,
//! `reqwest` follows no redirect itself, credentials in the URL are refused,
//! plain HTTP is admitted only on an explicit loopback opt-in, and a response
//! is refused past the template byte limit or the fetch deadline. Failures
//! carry no address, status, or policy detail: command handlers map the two
//! variants to fixed client messages.

use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::{BoxStream, StreamExt as _};
use neha::config::SecurityPolicy;
use neha::template::{BOT_TEMPLATE_MEDIA_TYPE, MAX_BOT_TEMPLATE_BYTES};
use reqwest::Url;

use crate::net::{
    apply_outbound_policy, endpoint_is_allowed, url_is_loopback, validate_outbound_host,
};

/// How long one template fetch may run in total, including every redirect and
/// reading the body.
pub(crate) const TEMPLATE_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one hop may take to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The most redirects one fetch follows: at most four requests in total.
const MAX_REDIRECTS: u8 = 3;

/// The two answers a template fetch gives a command handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemplateFetchError {
    /// The remote answered `404` or `410`: the public link is no longer
    /// available.
    Unavailable,
    /// The address was refused or the fetch failed: bad or unallowed URL,
    /// outbound policy refusal, connection error, timeout, redirect failure,
    /// or an oversized response.
    Unreachable,
}

/// Fetches the `.neha-bot` bytes behind one public template link under
/// `security`.
///
/// The request asks for [`BOT_TEMPLATE_MEDIA_TYPE`], so a public preview page
/// answers its stored canonical bytes. It carries no credentials, cookies, or
/// referrer. Every hop repeats the checks described on [`validate_target`],
/// and at most [`MAX_REDIRECTS`] redirects are followed.
///
/// # Errors
///
/// Returns [`TemplateFetchError::Unavailable`] when the link answers `404` or
/// `410`, and [`TemplateFetchError::Unreachable`] for every other failure.
pub(crate) async fn fetch_template_url(
    security: &SecurityPolicy,
    url: &str,
) -> Result<Vec<u8>, TemplateFetchError> {
    let transport = ReqwestTransport::new(security)?;
    fetch_template_url_with(security, url, TEMPLATE_FETCH_TIMEOUT, &transport).await
}

/// One HTTP response as the fetch loop sees it, independent of `reqwest`.
struct TransportResponse {
    /// The HTTP status code.
    status: u16,
    /// The `Location` header when it is valid UTF-8.
    location: Option<String>,
    /// The declared body length, when the response names one.
    content_length: Option<u64>,
    /// The response body chunks as they arrive.
    body: BoxStream<'static, Result<Bytes, ()>>,
}

/// One request executor: production sends a `reqwest` GET, while tests script
/// answers and record the requested URLs. All policy checks stay in
/// [`fetch_template_url_with`], never in a transport.
trait Transport: Send + Sync {
    /// Sends one GET request and returns the response.
    fn get(&self, url: Url) -> impl Future<Output = Result<TransportResponse, ()>> + Send;
}

/// The production transport: one `reqwest` client built under `security`.
struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Builds the one client every hop of a fetch uses.
    fn new(security: &SecurityPolicy) -> Result<Self, TemplateFetchError> {
        let builder = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TEMPLATE_FETCH_TIMEOUT)
            // Ambient proxy variables never steer a template fetch, and
            // redirects are followed only by the checked loop below.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        let client = apply_outbound_policy(builder, security, false)
            .map_err(|_| TemplateFetchError::Unreachable)?
            .build()
            .map_err(|_| TemplateFetchError::Unreachable)?;
        Ok(Self { client })
    }
}

impl Transport for ReqwestTransport {
    async fn get(&self, url: Url) -> Result<TransportResponse, ()> {
        let response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, BOT_TEMPLATE_MEDIA_TYPE)
            .send()
            .await
            .map_err(|_| ())?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let content_length = response.content_length();
        let body = response.bytes_stream().map(|chunk| chunk.map_err(|_| ()));
        Ok(TransportResponse {
            status,
            location,
            content_length,
            body: Box::pin(body),
        })
    }
}

/// Fetches `url` with a caller-chosen deadline and transport.
///
/// The whole loop, including redirects and reading the body, is bounded by
/// `timeout`. Every safety rule stays here so an injected transport is held to
/// the same policy as the production one.
async fn fetch_template_url_with<T: Transport>(
    security: &SecurityPolicy,
    url: &str,
    timeout: Duration,
    transport: &T,
) -> Result<Vec<u8>, TemplateFetchError> {
    let first = Url::parse(url).map_err(|_| TemplateFetchError::Unreachable)?;
    match tokio::time::timeout(timeout, fetch_redirects(security, first, transport)).await {
        Ok(result) => result,
        Err(_) => Err(TemplateFetchError::Unreachable),
    }
}

/// Follows at most [`MAX_REDIRECTS`] redirects, validating every target before
/// the request.
async fn fetch_redirects<T: Transport>(
    security: &SecurityPolicy,
    first: Url,
    transport: &T,
) -> Result<Vec<u8>, TemplateFetchError> {
    let mut current = first;
    let mut visited: Vec<Url> = Vec::new();
    let mut redirects = 0_u8;
    loop {
        validate_target(security, &current)?;
        visited.push(current.clone());
        let response = transport
            .get(current.clone())
            .await
            .map_err(|_| TemplateFetchError::Unreachable)?;
        if (200..=299).contains(&response.status) {
            return read_bounded(response).await;
        }
        if matches!(response.status, 404 | 410) {
            return Err(TemplateFetchError::Unavailable);
        }
        if !is_redirect_status(response.status) {
            return Err(TemplateFetchError::Unreachable);
        }
        if redirects >= MAX_REDIRECTS {
            return Err(TemplateFetchError::Unreachable);
        }
        let Some(location) = response
            .location
            .as_deref()
            .filter(|location| !location.is_empty())
        else {
            return Err(TemplateFetchError::Unreachable);
        };
        let next = current
            .join(location)
            .map_err(|_| TemplateFetchError::Unreachable)?;
        if visited.contains(&next) {
            return Err(TemplateFetchError::Unreachable);
        }
        redirects = redirects.saturating_add(1);
        current = next;
    }
}

/// Whether an HTTP status is a redirect this fetch follows.
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Refuses an address the template fetch may not request.
///
/// A template link is HTTPS anywhere, or plain HTTP on a loopback host under
/// the operator's explicit `allow_private_endpoints` opt-in. It carries no
/// user information and names a host the deployment's outbound policy admits.
/// IP literals are checked here because `reqwest` connects them without its
/// DNS resolver, and under the strict policy a local name is refused for the
/// same reason the resolver refuses its loopback answers.
fn validate_target(security: &SecurityPolicy, url: &Url) -> Result<(), TemplateFetchError> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(TemplateFetchError::Unreachable);
    }
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return Err(TemplateFetchError::Unreachable);
    };
    if validate_outbound_host(host).is_err() {
        return Err(TemplateFetchError::Unreachable);
    }
    match url.scheme() {
        "https" => {}
        "http" if security.allow_private_endpoints && url_is_loopback(url) => {}
        _ => return Err(TemplateFetchError::Unreachable),
    }
    if !endpoint_is_allowed(security, host, false) {
        return Err(TemplateFetchError::Unreachable);
    }
    // The injected transport resolves no names, and a strict deployment's DNS
    // resolver refuses a local name's loopback answers. Refuse the name here
    // too unless the policy delegates to a proxy or explicitly allows it.
    if !security.allow_private_endpoints
        && security.outbound_proxy.is_none()
        && is_local_name(host)
        && !security
            .outbound_allowlist
            .iter()
            .any(|entry| entry.matches_host(host))
    {
        return Err(TemplateFetchError::Unreachable);
    }
    Ok(())
}

/// Whether `host` names the local machine by definition.
fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost")
}

/// Reads a 2xx body as it arrives, refusing one past the template byte limit.
async fn read_bounded(mut response: TransportResponse) -> Result<Vec<u8>, TemplateFetchError> {
    // A declared length past the limit is refused before a body byte is read.
    if response
        .content_length
        .is_some_and(|length| length > MAX_BOT_TEMPLATE_BYTES as u64)
    {
        return Err(TemplateFetchError::Unreachable);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.body.next().await {
        let chunk = chunk.map_err(|_| TemplateFetchError::Unreachable)?;
        // Checked before the bytes are kept, so a large chunk is refused
        // without ever being held whole.
        let total = bytes
            .len()
            .checked_add(chunk.len())
            .ok_or(TemplateFetchError::Unreachable)?;
        if total > MAX_BOT_TEMPLATE_BYTES {
            return Err(TemplateFetchError::Unreachable);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use neha::config::SecurityPolicy;
    use neha::template::MAX_BOT_TEMPLATE_BYTES;
    use reqwest::Url;

    use super::{
        TemplateFetchError, Transport, TransportResponse, fetch_template_url,
        fetch_template_url_with,
    };

    /// The deadline immediate fake transports finish well inside.
    const TEST_TIMEOUT: Duration = Duration::from_secs(1);

    /// The strict deployment policy: public addresses only, no proxy, no
    /// private-endpoint opt-in.
    fn strict_policy() -> SecurityPolicy {
        SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        }
    }

    /// The Local deployment policy with the explicit private-endpoint opt-in.
    fn permissive_policy() -> SecurityPolicy {
        SecurityPolicy {
            allow_private_endpoints: true,
            ..SecurityPolicy::default()
        }
    }

    /// One scripted transport answer.
    #[derive(Clone)]
    struct FakeResponse {
        /// The HTTP status code.
        status: u16,
        /// The `Location` header.
        location: Option<String>,
        /// The declared body length.
        content_length: Option<u64>,
        /// Body chunks, each either bytes or a transport failure.
        chunks: Vec<Result<Vec<u8>, ()>>,
    }

    impl FakeResponse {
        /// A status with no headers or body.
        fn status(status: u16) -> Self {
            Self {
                status,
                location: None,
                content_length: None,
                chunks: Vec::new(),
            }
        }

        /// A `200` with one body chunk and a matching `Content-Length`.
        fn ok(body: impl Into<Vec<u8>>) -> Self {
            let body = body.into();
            Self {
                status: 200,
                location: None,
                content_length: Some(body.len() as u64),
                chunks: vec![Ok(body)],
            }
        }

        /// A redirect with a `Location` header.
        fn redirect(status: u16, location: &str) -> Self {
            Self {
                status,
                location: Some(location.to_owned()),
                content_length: Some(0),
                chunks: Vec::new(),
            }
        }

        /// Sets a `Location` header, preserving the status.
        fn with_location(mut self, location: &str) -> Self {
            self.location = Some(location.to_owned());
            self
        }

        /// Sets a `Content-Length` header.
        fn with_content_length(mut self, length: u64) -> Self {
            self.content_length = Some(length);
            self
        }

        /// Sets the streaming body chunks.
        fn with_chunks(mut self, chunks: Vec<Result<Vec<u8>, ()>>) -> Self {
            self.chunks = chunks;
            self
        }
    }

    /// A scripted transport that records every requested URL and counts pushed
    /// body chunks.
    struct FakeTransport {
        /// The answer for each exact URL.
        routes: Vec<(Url, FakeResponse)>,
        /// Every requested URL, in order.
        calls: Mutex<Vec<String>>,
        /// How many body chunks the fetch loop pulled.
        pulled: Arc<AtomicUsize>,
        /// Whether every request never answers.
        pending: bool,
    }

    impl FakeTransport {
        /// A transport answering only the named routes.
        fn new(routes: &[(&str, FakeResponse)]) -> Self {
            Self {
                routes: routes
                    .iter()
                    .map(|(url, response)| (Url::parse(url).unwrap(), response.clone()))
                    .collect(),
                calls: Mutex::new(Vec::new()),
                pulled: Arc::new(AtomicUsize::new(0)),
                pending: false,
            }
        }

        /// A transport whose requests never answer.
        fn pending() -> Self {
            Self {
                routes: Vec::new(),
                calls: Mutex::new(Vec::new()),
                pulled: Arc::new(AtomicUsize::new(0)),
                pending: true,
            }
        }

        /// The requested URLs, in order.
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        /// How many requests the transport received.
        fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }

        /// How many body chunks the fetch loop pulled.
        fn pulled(&self) -> usize {
            self.pulled.load(Ordering::SeqCst)
        }
    }

    impl Transport for FakeTransport {
        async fn get(&self, url: Url) -> Result<TransportResponse, ()> {
            self.calls.lock().unwrap().push(url.to_string());
            if self.pending {
                std::future::pending::<()>().await;
            }
            let response = self
                .routes
                .iter()
                .find(|(route, _)| *route == url)
                .map(|(_, response)| response)
                .ok_or(())?;
            let chunks = response.chunks.clone();
            let pulled = Arc::clone(&self.pulled);
            let body = futures_util::stream::iter(chunks.into_iter().map(move |chunk| {
                pulled.fetch_add(1, Ordering::SeqCst);
                chunk.map(Bytes::from)
            }));
            Ok(TransportResponse {
                status: response.status,
                location: response.location.clone(),
                content_length: response.content_length,
                body: Box::pin(body),
            })
        }
    }

    #[tokio::test]
    async fn strict_policy_refuses_unallowed_targets_without_calling_transport() {
        let security = strict_policy();
        let transport = FakeTransport::new(&[]);
        for target in [
            "http://example.com/template",
            "http://localhost/template",
            "http://127.0.0.1/template",
            "https://10.0.0.1/template",
            "https://172.16.0.1/template",
            "https://192.168.1.10/template",
            "https://127.0.0.1/template",
            "https://169.254.169.254/latest/meta-data/",
            "https://[::1]/template",
            "https://[::ffff:127.0.0.1]/template",
            "https://localhost/template",
            "https://service.localhost/template",
            "https://user:pass@public.example/template",
            "https://user@public.example/template",
            "https://:pass@public.example/template",
            "ftp://public.example/template",
            "file:///etc/passwd",
            "data:application/json,{}",
            "javascript:alert(1)",
            "",
            "not a url",
            "https://",
            "https://exa mple.com/template",
        ] {
            let result = fetch_template_url_with(&security, target, TEST_TIMEOUT, &transport).await;
            assert_eq!(
                result,
                Err(TemplateFetchError::Unreachable),
                "{target:?} must be refused"
            );
        }
        assert!(
            transport.calls().is_empty(),
            "a refused target never reaches the transport: {:?}",
            transport.calls()
        );
    }

    #[tokio::test]
    async fn strict_policy_fetches_a_public_https_template() {
        let transport = FakeTransport::new(&[(
            "https://public.example/template",
            FakeResponse::ok(b"template-bytes".to_vec()),
        )]);
        let bytes = fetch_template_url_with(
            &strict_policy(),
            "https://public.example/template",
            TEST_TIMEOUT,
            &transport,
        )
        .await
        .unwrap();
        assert_eq!(bytes, b"template-bytes");
        assert_eq!(
            transport.calls(),
            ["https://public.example/template"],
            "one request for one hop"
        );
    }

    #[tokio::test]
    async fn private_endpoint_opt_in_allows_loopback_http_and_https_only() {
        let security = permissive_policy();
        let transport = FakeTransport::new(&[
            (
                "http://127.0.0.1:8080/template",
                FakeResponse::ok(b"loopback-http".to_vec()),
            ),
            (
                "https://localhost/template",
                FakeResponse::ok(b"loopback-https".to_vec()),
            ),
            (
                "http://[::1]:8080/template",
                FakeResponse::ok(b"loopback-v6".to_vec()),
            ),
        ]);
        for (target, expected) in [
            (
                "http://127.0.0.1:8080/template",
                b"loopback-http".as_slice(),
            ),
            ("https://localhost/template", b"loopback-https".as_slice()),
            ("http://[::1]:8080/template", b"loopback-v6".as_slice()),
        ] {
            let bytes = fetch_template_url_with(&security, target, TEST_TIMEOUT, &transport)
                .await
                .unwrap();
            assert_eq!(bytes, expected, "{target}");
        }
        let calls_before = transport.call_count();
        for target in [
            "http://10.0.0.1/template",
            "http://192.168.1.5/template",
            "http://example.com/template",
        ] {
            let result = fetch_template_url_with(&security, target, TEST_TIMEOUT, &transport).await;
            assert_eq!(
                result,
                Err(TemplateFetchError::Unreachable),
                "{target} must be refused"
            );
        }
        assert_eq!(
            transport.call_count(),
            calls_before,
            "non-loopback http never reaches the transport"
        );
    }

    #[tokio::test]
    async fn private_endpoint_opt_in_still_validates_redirected_http_targets() {
        let security = permissive_policy();
        let transport = FakeTransport::new(&[
            (
                "http://127.0.0.1:8080/start",
                FakeResponse::redirect(302, "/next"),
            ),
            (
                "http://127.0.0.1:8080/next",
                FakeResponse::ok(b"loopback-redirect".to_vec()),
            ),
            (
                "http://127.0.0.1:8080/escape",
                FakeResponse::redirect(302, "http://10.0.0.1/template"),
            ),
            (
                "http://10.0.0.1/template",
                FakeResponse::ok(b"private-http".to_vec()),
            ),
        ]);
        let bytes = fetch_template_url_with(
            &security,
            "http://127.0.0.1:8080/start",
            TEST_TIMEOUT,
            &transport,
        )
        .await
        .unwrap();
        assert_eq!(bytes, b"loopback-redirect");

        let result = fetch_template_url_with(
            &security,
            "http://127.0.0.1:8080/escape",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(
            transport.calls(),
            [
                "http://127.0.0.1:8080/start",
                "http://127.0.0.1:8080/next",
                "http://127.0.0.1:8080/escape",
            ],
            "a redirected non-loopback http target never reaches the transport"
        );
    }

    #[tokio::test]
    async fn redirects_resolve_relative_locations_and_follow_each_status() {
        for status in [301, 302, 303, 307, 308] {
            let security = strict_policy();
            let transport = FakeTransport::new(&[
                (
                    "https://public.example/start",
                    FakeResponse::redirect(status, "step/next"),
                ),
                (
                    "https://public.example/step/next",
                    FakeResponse::ok(b"reached".to_vec()),
                ),
            ]);
            let bytes = fetch_template_url_with(
                &security,
                "https://public.example/start",
                TEST_TIMEOUT,
                &transport,
            )
            .await
            .unwrap();
            assert_eq!(bytes, b"reached", "status {status}");
            assert_eq!(
                transport.calls(),
                [
                    "https://public.example/start",
                    "https://public.example/step/next"
                ],
                "status {status}"
            );
        }
    }

    #[tokio::test]
    async fn redirect_targets_must_pass_every_url_rule() {
        let security = strict_policy();
        let sources = [
            "https://public.example/private",
            "https://public.example/loopback",
            "https://public.example/metadata",
            "https://public.example/localhost",
            "https://public.example/scheme",
            "https://public.example/credentials",
            "https://public.example/missing",
            "https://public.example/empty",
            "https://public.example/broken",
        ];
        let transport = FakeTransport::new(&[
            (
                sources[0],
                FakeResponse::redirect(302, "https://10.0.0.1/template"),
            ),
            (
                sources[1],
                FakeResponse::redirect(302, "https://127.0.0.1/template"),
            ),
            (
                sources[2],
                FakeResponse::redirect(302, "https://169.254.169.254/latest/meta-data/"),
            ),
            (
                sources[3],
                FakeResponse::redirect(302, "https://localhost/template"),
            ),
            (
                sources[4],
                FakeResponse::redirect(302, "file:///etc/passwd"),
            ),
            (
                sources[5],
                FakeResponse::redirect(302, "https://user:pass@public.example/template"),
            ),
            (sources[6], FakeResponse::status(302)),
            (sources[7], FakeResponse::status(302).with_location("")),
            (sources[8], FakeResponse::redirect(302, "http://[::1")),
            // Targets that must never be requested.
            (
                "https://10.0.0.1/template",
                FakeResponse::ok(b"private".to_vec()),
            ),
            (
                "https://127.0.0.1/template",
                FakeResponse::ok(b"loopback".to_vec()),
            ),
            (
                "https://169.254.169.254/latest/meta-data/",
                FakeResponse::ok(b"metadata".to_vec()),
            ),
            (
                "https://localhost/template",
                FakeResponse::ok(b"localhost".to_vec()),
            ),
            (
                "https://user:pass@public.example/template",
                FakeResponse::ok(b"credential-target".to_vec()),
            ),
        ]);
        for source in sources {
            let result = fetch_template_url_with(&security, source, TEST_TIMEOUT, &transport).await;
            assert_eq!(
                result,
                Err(TemplateFetchError::Unreachable),
                "{source} must be refused"
            );
        }
        assert_eq!(
            transport.calls(),
            sources,
            "each source is refused before its redirect target reaches the transport"
        );
    }

    #[tokio::test]
    async fn follows_three_redirects_but_not_four() {
        let security = strict_policy();
        let transport = FakeTransport::new(&[
            (
                "https://public.example/r0",
                FakeResponse::redirect(301, "/r1"),
            ),
            (
                "https://public.example/r1",
                FakeResponse::redirect(302, "/r2"),
            ),
            (
                "https://public.example/r2",
                FakeResponse::redirect(308, "https://cdn.example/r3"),
            ),
            (
                "https://cdn.example/r3",
                FakeResponse::ok(b"reached".to_vec()),
            ),
        ]);
        let bytes = fetch_template_url_with(
            &security,
            "https://public.example/r0",
            TEST_TIMEOUT,
            &transport,
        )
        .await
        .unwrap();
        assert_eq!(bytes, b"reached");
        assert_eq!(
            transport.calls(),
            [
                "https://public.example/r0",
                "https://public.example/r1",
                "https://public.example/r2",
                "https://cdn.example/r3",
            ]
        );

        let transport = FakeTransport::new(&[
            (
                "https://public.example/x0",
                FakeResponse::redirect(302, "/x1"),
            ),
            (
                "https://public.example/x1",
                FakeResponse::redirect(302, "/x2"),
            ),
            (
                "https://public.example/x2",
                FakeResponse::redirect(302, "/x3"),
            ),
            (
                "https://public.example/x3",
                FakeResponse::redirect(302, "/x4"),
            ),
            (
                "https://public.example/x4",
                FakeResponse::ok(b"too-far".to_vec()),
            ),
        ]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/x0",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(
            transport.calls(),
            [
                "https://public.example/x0",
                "https://public.example/x1",
                "https://public.example/x2",
                "https://public.example/x3",
            ],
            "a fourth redirect is refused without a fifth request"
        );
    }

    #[tokio::test]
    async fn redirect_loops_are_refused_before_repeating_a_request() {
        let security = strict_policy();
        let transport = FakeTransport::new(&[
            (
                "https://public.example/a",
                FakeResponse::redirect(302, "/b"),
            ),
            (
                "https://public.example/b",
                FakeResponse::redirect(302, "/a"),
            ),
        ]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/a",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(
            transport.calls(),
            ["https://public.example/a", "https://public.example/b"]
        );

        let transport = FakeTransport::new(&[(
            "https://public.example/self",
            FakeResponse::redirect(302, "/self"),
        )]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/self",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(transport.calls(), ["https://public.example/self"]);
    }

    #[tokio::test]
    async fn statuses_and_transport_failures_map_to_the_two_answers() {
        let security = strict_policy();
        for status in [404, 410] {
            let transport = FakeTransport::new(&[(
                "https://public.example/template",
                FakeResponse::status(status),
            )]);
            let result = fetch_template_url_with(
                &security,
                "https://public.example/template",
                TEST_TIMEOUT,
                &transport,
            )
            .await;
            assert_eq!(
                result,
                Err(TemplateFetchError::Unavailable),
                "status {status}"
            );
        }
        for status in [300, 304, 400, 401, 403, 500, 502, 503] {
            let transport = FakeTransport::new(&[(
                "https://public.example/template",
                FakeResponse::status(status),
            )]);
            let result = fetch_template_url_with(
                &security,
                "https://public.example/template",
                TEST_TIMEOUT,
                &transport,
            )
            .await;
            assert_eq!(
                result,
                Err(TemplateFetchError::Unreachable),
                "status {status}"
            );
        }

        // A 2xx with an empty body is still a successful fetch.
        let transport =
            FakeTransport::new(&[("https://public.example/empty", FakeResponse::status(204))]);
        let bytes = fetch_template_url_with(
            &security,
            "https://public.example/empty",
            TEST_TIMEOUT,
            &transport,
        )
        .await
        .unwrap();
        assert!(bytes.is_empty());

        // A request the transport cannot answer and a body stream that fails
        // mid-way are both unreachable.
        let transport = FakeTransport::new(&[]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/missing-route",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));

        let transport = FakeTransport::new(&[(
            "https://public.example/broken-body",
            FakeResponse::status(200).with_chunks(vec![Ok(b"partial".to_vec()), Err(())]),
        )]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/broken-body",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(transport.pulled(), 2);
    }

    #[tokio::test]
    async fn a_body_past_the_template_limit_is_refused() {
        let security = strict_policy();
        let limit = MAX_BOT_TEMPLATE_BYTES;

        // The exact limit is accepted.
        let transport = FakeTransport::new(&[(
            "https://public.example/at-limit",
            FakeResponse::ok(vec![b'x'; limit]),
        )]);
        let bytes = fetch_template_url_with(
            &security,
            "https://public.example/at-limit",
            TEST_TIMEOUT,
            &transport,
        )
        .await
        .unwrap();
        assert_eq!(bytes.len(), limit);
        assert_eq!(transport.pulled(), 1);

        // A declared length past the limit is refused before a body byte is
        // pulled.
        let transport = FakeTransport::new(&[(
            "https://public.example/declared-large",
            FakeResponse::status(200)
                .with_content_length(limit as u64 + 1)
                .with_chunks(vec![Ok(vec![b'x'; 1024])]),
        )]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/declared-large",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(
            transport.pulled(),
            0,
            "the content-length precheck refuses without reading the body"
        );

        // A streamed body is refused on the chunk that crosses the limit.
        let transport = FakeTransport::new(&[(
            "https://public.example/streamed-large",
            FakeResponse::status(200).with_chunks(vec![
                Ok(vec![b'x'; 1024 * 1024]),
                Ok(vec![b'x'; 1024 * 1024]),
                Ok(vec![b'x']),
            ]),
        )]);
        let result = fetch_template_url_with(
            &security,
            "https://public.example/streamed-large",
            TEST_TIMEOUT,
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(transport.pulled(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_fetch_times_out() {
        let transport = FakeTransport::pending();
        let result = fetch_template_url_with(
            &strict_policy(),
            "https://public.example/slow",
            Duration::from_millis(50),
            &transport,
        )
        .await;
        assert_eq!(result, Err(TemplateFetchError::Unreachable));
        assert_eq!(transport.calls(), ["https://public.example/slow"]);
    }

    #[tokio::test]
    async fn reqwest_transport_fetches_a_loopback_link_when_private_endpoints_are_allowed() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        const BODY: &[u8] =
            b"{\"format\":\"neha-bot-template\",\"version\":1,\"name\":\"Local\",\"description\":\"Loopback fetch.\"}";
        const ACCEPT: &str = "application/vnd.neha.bot-template+json";

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 512];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = socket.read(&mut buffer).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let response: Vec<u8> = if text.starts_with("get /start ") {
                    b"HTTP/1.1 302 Found\r\nLocation: /template\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else if text.starts_with("get /template ")
                    && text.contains(&format!("\r\naccept: {ACCEPT}"))
                {
                    let mut response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ACCEPT}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        BODY.len()
                    )
                    .into_bytes();
                    response.extend_from_slice(BODY);
                    response
                } else {
                    b"HTTP/1.1 406 Not Acceptable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                };
                socket.write_all(&response).await.unwrap();
                socket.shutdown().await.ok();
            }
        });

        let security = SecurityPolicy {
            allow_private_endpoints: true,
            ..SecurityPolicy::default()
        };
        let url = format!("http://{address}/start");
        let result = fetch_template_url(&security, &url).await;
        server.abort();

        assert_eq!(result.unwrap(), BODY.to_vec());
    }
}
