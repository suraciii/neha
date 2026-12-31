//! Cookie-less public read-only Page snapshots on the dedicated public origin.
//!
//! The route never reads the Space record or a session: the bearer token names
//! a content-addressed snapshot object under `public-pages/`. A token's raw
//! bytes never enter the database or logs; only its SHA-256 names the object.
//! The request must carry the configured public-pages origin, and the response
//! uses the same strict sandboxed document policy as an authenticated Page.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as PathParams, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::SpaceServer;

/// The strict document policy a public Page snapshot is served under.
const PUBLIC_PAGE_CSP: &str = "default-src 'none'; sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; script-src 'unsafe-inline'; \
     style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; \
     object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Serves one public Page snapshot under `/p/<token>` on the configured public
/// origin. All other origins and all misformed tokens answer the same 404.
pub(super) async fn public_page(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(token): PathParams<String>,
) -> Response {
    serve_public_page(server, &headers, &token).await
}

/// Serves one Space-scoped public Page snapshot under `/p/<space_id>/<token>`.
///
/// A link naming another Space answers the same 404 as an unknown token, so
/// one Space's public route never reveals or serves another's snapshots.
pub(super) async fn public_page_scoped(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams((space_id, token)): PathParams<(String, String)>,
) -> Response {
    if space_id != server.plane.space_id {
        return not_found();
    }
    serve_public_page(server, &headers, &token).await
}

/// Answers one public snapshot request on the configured public origin.
async fn serve_public_page(server: Arc<SpaceServer>, headers: &HeaderMap, token: &str) -> Response {
    let public_pages = &server.plane.config.public_pages;
    let origin = public_pages.origin.as_deref();
    let enabled = server
        .plane
        .config
        .public_pages_enabled(server.proxy.deployment());
    let Some(origin) = origin.filter(|_| enabled) else {
        return not_found();
    };
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let scheme = if origin.starts_with("https://") {
        "https"
    } else {
        "http"
    };
    if !super::same_authority(origin, host, scheme) {
        return not_found();
    }
    let Some(hash) = token_hash(token) else {
        return not_found();
    };
    let bytes = match server.blobs.get_public_page(&hash).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return not_found(),
        Err(error) if error.is_unavailable() => {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
        }
        Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR, "unavailable"),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let out = response.headers_mut();
    out.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    out.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PUBLIC_PAGE_CSP),
    );
    out.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    out.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    out.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=30"),
    );
    out.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // A public response never issues or refreshes a session.
    out.remove(SET_COOKIE);
    response
}

/// Returns the lowercase hex SHA-256 of one well-formed 32-byte bearer token,
/// shared by public Page and public Bot template links.
pub(super) fn token_hash(token: &str) -> Option<String> {
    if token.len() != 43
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(token).ok()?;
    if raw.len() != 32 {
        return None;
    }
    Some(crate::commands::public_link_token_hash(&raw))
}

fn not_found() -> Response {
    let mut response = plain(StatusCode::NOT_FOUND, "not found");
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn plain(status: StatusCode, body: &'static str) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    use sha2::{Digest as _, Sha256};

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt as _;

    use crate::home::Home;

    async fn public_pages_server(
        origin: Option<&str>,
        allow: bool,
    ) -> (tempfile::TempDir, crate::OpeningSpace) {
        let directory = tempfile::tempdir().unwrap();
        let mut config = String::new();
        if let Some(origin) = origin {
            config.push_str(&format!(
                "[public_pages]\norigin = \"{origin}\"\nallow_public_page_links = {allow}\n"
            ));
        }
        if !config.is_empty() {
            std::fs::write(directory.path().join("config.toml"), config).unwrap();
        }
        let home = Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.public_url = Some("https://space.example.com".to_owned());
        options.proxy = neha_net::proxy::ProxyConfig::standalone_for_test();
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = None;
        let opened = crate::OpeningSpace::open(options).await.unwrap();
        (directory, opened)
    }

    /// Opens one delegated Space under a multi-Space Subdomain or Cluster
    /// policy whose configuration names `origin` as its public Pages origin.
    async fn delegated_public_pages_server(
        origin: &str,
        deployment: crate::config::DeploymentMode,
        multi_space: bool,
        domain: &str,
        space_id: neha::id::Id,
    ) -> Result<(tempfile::TempDir, crate::OpeningSpace), crate::ServerError> {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("config.toml"),
            format!("[public_pages]\norigin = \"{origin}\"\nallow_public_page_links = true\n"),
        )
        .unwrap();
        let home = Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.public_url = Some(format!("https://team.{domain}"));
        options.proxy = if deployment == crate::config::DeploymentMode::Cluster {
            neha_net::proxy::ProxyConfig::cluster_for_test("public-pages-test", "127.0.0.1/32")
                .unwrap()
        } else {
            neha_net::proxy::ProxyConfig::standalone_for_test()
        };
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = Some(crate::server::DelegatedSpaceOptions {
            authority: Arc::new(crate::server::test_support::TestSessionAuthority),
            directory: Arc::new(crate::server::test_support::TestSpaceDirectory),
            space_id: Some(space_id.to_string()),
            policy: crate::config::DeploymentPolicy::resolve(
                deployment,
                multi_space,
                Some(domain),
                false,
                false,
                None,
            )
            .unwrap(),
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        let opened = crate::OpeningSpace::open(options).await?;
        Ok((directory, opened))
    }

    fn request(path: &str, host: &str) -> Request<Body> {
        let mut request = Request::builder()
            .uri(path)
            .header(axum::http::header::HOST, host)
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12345,
            ))));
        request
    }

    #[test]
    fn a_public_token_is_one_32_byte_url_segment() {
        let raw = [0x42_u8; 32];
        let token = URL_SAFE_NO_PAD.encode(raw);
        assert_eq!(token.len(), 43);
        let hash = token_hash(&token).expect("the token hashes");
        let expected: String = Sha256::digest(raw)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hash, expected);
        assert!(token_hash(&token[..42]).is_none());
        assert!(token_hash("not-a-token").is_none());
        assert!(token_hash(&format!("{token}x")).is_none());
    }

    #[tokio::test]
    async fn the_public_origin_serves_only_well_formed_snapshot_tokens_without_a_session() {
        let (_directory, opened) =
            public_pages_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let raw = [7_u8; 32];
        let token = URL_SAFE_NO_PAD.encode(raw);
        let hash = token_hash(&token).unwrap();
        server
            .blobs
            .put_public_page(&hash, bytes::Bytes::from_static(b"<h1>Public Q3</h1>"))
            .await
            .unwrap();
        let app = server.router();

        let served = app
            .clone()
            .oneshot(request(&format!("/p/{token}"), "pages.example.com"))
            .await
            .unwrap();
        assert_eq!(served.status(), StatusCode::OK);
        assert_eq!(served.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        let csp = served.headers()[CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(
            csp.contains("sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox"),
            "{csp}"
        );
        assert!(!csp.contains("allow-same-origin"), "{csp}");
        assert!(!csp.contains("allow-top-navigation"), "{csp}");
        assert!(csp.contains("default-src 'none'"), "{csp}");
        assert!(!csp.contains("https:"), "{csp}");
        assert!(!csp.contains("http:"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert_eq!(
            served.headers()["x-robots-tag"],
            "noindex, nofollow, noarchive"
        );
        assert_eq!(served.headers()[REFERRER_POLICY], "no-referrer");
        assert_eq!(served.headers()["x-content-type-options"], "nosniff");
        assert_eq!(served.headers()[CACHE_CONTROL], "public, max-age=30");
        assert!(served.headers().get(SET_COOKIE).is_none());
        let body = axum::body::to_bytes(served.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(&body[..], b"<h1>Public Q3</h1>");

        // The Space's own origin never serves the public route.
        for host in ["space.example.com", "other.example.com"] {
            let refused = app
                .clone()
                .oneshot(request(&format!("/p/{token}"), host))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{host}");
        }
        // No other Space route is reachable through the public origin.
        let api = app
            .clone()
            .oneshot(request("/api/me", "pages.example.com"))
            .await
            .unwrap();
        assert_eq!(api.status(), StatusCode::NOT_FOUND);
        // Malformed and unknown tokens share the same plain 404.
        for path in ["/p/short", &format!("/p/{}", "A".repeat(43))] {
            let missing = app
                .clone()
                .oneshot(request(path, "pages.example.com"))
                .await
                .unwrap();
            assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(missing.headers().get(SET_COOKIE).is_none());
        }
        // Extra path segments or an empty token never fall through to the
        // SPA fallback on the public origin.
        for path in [
            format!("/p/{token}/extra"),
            "/p".to_owned(),
            "/p/".to_owned(),
        ] {
            let refused = app
                .clone()
                .oneshot(request(&path, "pages.example.com"))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn public_pages_origin_requires_the_switch_and_a_non_local_deployment() {
        let (_directory, disabled) =
            public_pages_server(Some("https://pages.example.com"), false).await;
        let token = URL_SAFE_NO_PAD.encode([9_u8; 32]);
        let response = disabled
            .server()
            .router()
            .oneshot(request(&format!("/p/{token}"), "pages.example.com"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_space_scoped_public_snapshot_serves_only_its_own_space_id() {
        let (_directory, opened) =
            public_pages_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let raw = [0x21_u8; 32];
        let token = URL_SAFE_NO_PAD.encode(raw);
        let hash = token_hash(&token).unwrap();
        server
            .blobs
            .put_public_page(&hash, bytes::Bytes::from_static(b"<h1>Scoped</h1>"))
            .await
            .unwrap();
        let app = server.router();
        let space_id = server.plane.space_id.clone();
        let other = neha::id::Id::new();

        let served = app
            .clone()
            .oneshot(request(
                &format!("/p/{space_id}/{token}"),
                "pages.example.com",
            ))
            .await
            .unwrap();
        assert_eq!(served.status(), StatusCode::OK);
        assert!(served.headers().get(SET_COOKIE).is_none());
        let body = axum::body::to_bytes(served.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(&body[..], b"<h1>Scoped</h1>");

        for path in [
            format!("/p/{other}/{token}"),
            format!("/p/not-an-id/{token}"),
            format!("/p/{space_id}/{token}/extra"),
        ] {
            let refused = app
                .clone()
                .oneshot(request(&path, "pages.example.com"))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{path}");
        }

        // The signed-in Space origin never serves the scoped public route.
        let refused = app
            .clone()
            .oneshot(request(
                &format!("/p/{space_id}/{token}"),
                "space.example.com",
            ))
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn subdomain_and_cluster_deployments_serve_space_scoped_public_pages() {
        for deployment in [
            crate::config::DeploymentMode::Standalone,
            crate::config::DeploymentMode::Cluster,
        ] {
            let space_id = neha::id::Id::new();
            let (_directory, opened) = delegated_public_pages_server(
                "https://pages.example.net",
                deployment,
                true,
                "neha.example.com",
                space_id,
            )
            .await
            .unwrap_or_else(|error| panic!("{deployment:?}: {error}"));
            let server = opened.server().clone();
            assert!(
                server.plane.config.public_pages_enabled(deployment),
                "{deployment:?} serves public Pages"
            );
            let raw = [0x31_u8; 32];
            let token = URL_SAFE_NO_PAD.encode(raw);
            let hash = token_hash(&token).unwrap();
            server
                .blobs
                .put_public_page(&hash, bytes::Bytes::from_static(b"<h1>Multi</h1>"))
                .await
                .unwrap();
            let app = server.router();

            let served = app
                .clone()
                .oneshot(request(
                    &format!("/p/{space_id}/{token}"),
                    "pages.example.net",
                ))
                .await
                .unwrap();
            assert_eq!(served.status(), StatusCode::OK, "{deployment:?}");
            // The Space's own subdomain never serves the public snapshot.
            let refused = app
                .clone()
                .oneshot(request(
                    &format!("/p/{space_id}/{token}"),
                    "team.neha.example.com",
                ))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{deployment:?}");
        }
    }

    #[tokio::test]
    async fn a_public_pages_origin_inside_the_deployment_namespace_is_refused() {
        for deployment in [
            crate::config::DeploymentMode::Standalone,
            crate::config::DeploymentMode::Cluster,
        ] {
            for origin in [
                "https://neha.example.com",
                "https://team.neha.example.com",
                "https://a.b.neha.example.com",
            ] {
                let result = delegated_public_pages_server(
                    origin,
                    deployment,
                    true,
                    "neha.example.com",
                    neha::id::Id::new(),
                )
                .await;
                match result {
                    Ok(_) => panic!("{deployment:?} accepted public origin {origin}"),
                    Err(crate::ServerError::Config(crate::config::ConfigError::Invalid(
                        message,
                    ))) => {
                        assert!(message.contains("must differ"), "{origin}: {message}");
                    }
                    Err(other) => panic!("{origin}: unexpected start error: {other}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn a_local_space_never_serves_public_pages() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("config.toml"),
            "[public_pages]\norigin = \"https://pages.example.com\"\nallow_public_page_links = true\n",
        )
        .unwrap();
        let home = Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.proxy = neha_net::proxy::ProxyConfig::local_for_test();
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = None;
        let opened = crate::OpeningSpace::open(options).await.unwrap();
        let server = opened.server().clone();
        assert!(
            !server
                .plane
                .config
                .public_pages_enabled(crate::config::DeploymentMode::Local)
        );
        let raw = [0x41_u8; 32];
        let token = URL_SAFE_NO_PAD.encode(raw);
        let hash = token_hash(&token).unwrap();
        server
            .blobs
            .put_public_page(&hash, bytes::Bytes::from_static(b"<h1>Local</h1>"))
            .await
            .unwrap();
        let response = server
            .router()
            .oneshot(request(&format!("/p/{token}"), "pages.example.com"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn public_pages_origin_must_not_share_the_space_host() {
        for (public_origin, space_origin) in [
            ("https://space.example.com", "https://space.example.com"),
            (
                "https://space.example.com:8443",
                "https://space.example.com:9443",
            ),
            ("https://space.example.com", "http://space.example.com:8080"),
        ] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::write(
                directory.path().join("config.toml"),
                format!(
                    "[public_pages]\norigin = \"{public_origin}\"\nallow_public_page_links = true\n"
                ),
            )
            .unwrap();
            let home = Home::open(directory.path()).unwrap();
            let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
            options.public_url = Some(space_origin.to_owned());
            options.proxy = neha_net::proxy::ProxyConfig::standalone_for_test();
            options.workers = crate::config::WorkerPlan::LocalOnly;
            options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
            options.delegated = None;
            match crate::OpeningSpace::open(options).await {
                Ok(_) => panic!("a shared public and Space host must be refused"),
                Err(crate::ServerError::Config(crate::config::ConfigError::Invalid(message))) => {
                    assert!(message.contains("must differ"), "{message}");
                }
                Err(other) => panic!("unexpected start error: {other}"),
            }
        }
    }
}
