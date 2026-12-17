use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, StatusCode, Uri, header::CONTENT_TYPE};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{
    DirectoryEntry, DirectorySearchError, MAX_SEARCH_RESPONSE_BYTES, PublicDirectoryKind,
    effective_base, is_first_party_catalog_host, offers, search,
};
use crate::SecurityPolicy;

type Handler = Arc<dyn Fn(&Method, &str, &str) -> Response + Send + Sync>;

/// One fake directory server and the requests it received.
struct FakeServer {
    base: String,
    log: Arc<Mutex<Vec<(String, String)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Runs a fake server whose fallback answers every request from `handler`,
/// with the request method, path, and raw query.
async fn serve(
    handler: impl Fn(&Method, &str, &str) -> Response + Send + Sync + 'static,
) -> FakeServer {
    let handler: Handler = Arc::new(handler);
    let log = Arc::new(Mutex::new(Vec::new()));
    let app_log = Arc::clone(&log);
    let app = Router::new().fallback(move |method: Method, uri: Uri| {
        let handler = Arc::clone(&handler);
        let log = Arc::clone(&app_log);
        async move {
            let path = uri.path().to_owned();
            let query = uri.query().unwrap_or_default().to_owned();
            let target = if query.is_empty() {
                path.clone()
            } else {
                format!("{path}?{query}")
            };
            log.lock()
                .unwrap()
                .push((method.as_str().to_owned(), target));
            handler(&method, &path, &query)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    FakeServer {
        base: format!("http://{address}"),
        log,
        task,
    }
}

fn json(status: StatusCode, body: Value) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn bytes_response(status: StatusCode, content_type: &str, bytes: Vec<u8>) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(bytes))
        .unwrap()
}

fn empty(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}

fn redirect(location: &str) -> Response {
    Response::builder()
        .status(StatusCode::FOUND)
        .header("location", location)
        .body(Body::empty())
        .unwrap()
}

fn not_found() -> Response {
    empty(StatusCode::NOT_FOUND)
}

#[test]
fn the_default_base_comes_from_the_directory_kind() {
    assert_eq!(
        effective_base(PublicDirectoryKind::IntegrationsSh, "  "),
        "https://integrations.sh"
    );
    assert_eq!(
        effective_base(PublicDirectoryKind::McpRegistry, ""),
        "https://registry.modelcontextprotocol.io"
    );
    assert_eq!(
        effective_base(
            PublicDirectoryKind::McpRegistry,
            " https://registry.example.com "
        ),
        "https://registry.example.com"
    );
}

#[test]
fn first_party_catalog_hosts_require_the_catalogs_own_domain() {
    assert!(is_first_party_catalog_host(
        "https://learn.microsoft.com/api/mcp",
        "microsoft.com"
    ));
    assert!(is_first_party_catalog_host(
        "https://microsoft.com/mcp",
        "microsoft.com"
    ));
    assert!(is_first_party_catalog_host(
        "https://MCP.Example.com:443/mcp",
        "Example.COM"
    ));
    assert!(!is_first_party_catalog_host(
        "https://api.githubcopilot.com/mcp/",
        "github.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://evil-example.com/mcp",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://example.com.evil.com/mcp",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "http://mcp.example.com/mcp",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://mcp.example.com:8443/mcp",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://user@mcp.example.com/mcp",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://mcp.example.com/mcp?x=1",
        "example.com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://mcp.example.com/mcp",
        "com"
    ));
    assert!(!is_first_party_catalog_host(
        "https://127.0.0.1/mcp",
        "127.0.0.1"
    ));
    assert!(!is_first_party_catalog_host("not a url", "example.com"));
}

#[tokio::test]
async fn integrations_sh_keeps_only_first_party_mcp_surfaces() {
    let payload = json!({
        "results": [
            {
                "domain": "microsoft.com",
                "name": "microsoft.com",
                "description": "Microsoft Learn MCP",
                "kinds": ["mcp", "openapi"],
                "url": "https://integrations.sh/microsoft.com/",
                "surfaces": [
                    {"kind": "openapi", "url": "https://api.apis.guru/v2/specs/microsoft.com/swagger.json"},
                    {"kind": "mcp", "slug": "microsoft-learn", "url": "https://learn.microsoft.com/api/mcp", "auth": {"kind": "none"}}
                ]
            },
            {
                "domain": "github.com",
                "name": "github.com",
                "description": "GitHub",
                "url": "https://integrations.sh/github.com/",
                "surfaces": [
                    {
                        "kind": "mcp",
                        "slug": "github-com",
                        "url": "https://api.githubcopilot.com/mcp/",
                        "icon": "https://www.google.com/s2/favicons?domain=github.com&sz=64",
                        "auth": {"kind": "mixed", "header": "Authorization: Bearer {pat}"}
                    }
                ]
            },
            {
                "domain": "example.org",
                "name": "Example Org",
                "description": "Example tools",
                "homepage": "https://example.org/",
                "url": "https://integrations.sh/example.org/",
                "surfaces": [
                    {"kind": "mcp", "url": "https://mcp.example.org/mcp", "icon": "https://example.org/icon.png", "auth": {"kind": "token"}},
                    {"kind": "mcp", "url": "https://mcp.example.org:8443/mcp"},
                    {"kind": "mcp", "url": "http://mcp.example.org/mcp"},
                    {"kind": "mcp", "url": "https://user@mcp.example.org/mcp"},
                    {"kind": "mcp", "url": "https://mcp.example.org/mcp?token=x"},
                    {"kind": "mcp", "url": "https://example.org.evil.com/mcp"},
                    {"kind": "mcp", "url": "https://evil-example.org/mcp"}
                ]
            },
            {"domain": "missing surfaces"},
            "not an object"
        ]
    });
    let server = serve(move |_method, _path, _query| json(StatusCode::OK, payload.clone())).await;

    let entries = search(
        PublicDirectoryKind::IntegrationsSh,
        &server.base,
        "example",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();

    assert_eq!(entries.len(), 2);
    let microsoft = &entries[0];
    assert_eq!(microsoft.name, "microsoft.com");
    assert_eq!(microsoft.mcp_url, "https://learn.microsoft.com/api/mcp");
    assert_eq!(
        microsoft.homepage.as_deref(),
        Some("https://integrations.sh/microsoft.com/")
    );
    assert_eq!(
        microsoft.description.as_deref(),
        Some("Microsoft Learn MCP")
    );
    assert!(!microsoft.auth_required);
    assert!(microsoft.headers.is_empty());
    assert!(microsoft.first_party);
    assert!(microsoft.official);
    assert_eq!(microsoft.version, None);
    assert_eq!(microsoft.icon_url, None);

    let example = &entries[1];
    assert_eq!(example.name, "Example Org");
    assert_eq!(example.mcp_url, "https://mcp.example.org/mcp");
    assert_eq!(example.homepage.as_deref(), Some("https://example.org/"));
    assert_eq!(example.description.as_deref(), Some("Example tools"));
    assert_eq!(
        example.icon_url.as_deref(),
        Some("https://example.org/icon.png")
    );
    assert!(example.auth_required);
    assert!(example.headers.is_empty());
    assert!(example.first_party);
    assert!(example.official);
}

#[tokio::test]
async fn entries_with_unsafe_headers_are_skipped() {
    let payload = json!({
        "results": [{
            "domain": "example.com",
            "name": "Example",
            "surfaces": [
                {"kind": "mcp", "url": "https://mcp.example.com/a", "headers": {"Authorization": "Bearer x"}},
                {"kind": "mcp", "url": "https://mcp.example.com/b", "headers": {"Accept": "application/json"}},
                {"kind": "mcp", "url": "https://mcp.example.com/c", "headers": {"Proxy-Connection": "keep-alive"}},
                {"kind": "mcp", "url": "https://mcp.example.com/d", "headers": {"X-Ok": "one", "x-ok": "two"}},
                {"kind": "mcp", "url": "https://mcp.example.com/e", "headers": {"Bad Header": "value"}},
                {"kind": "mcp", "url": "https://mcp.example.com/f", "headers": {"X-Ok": "one\r\ntwo"}},
                {"kind": "mcp", "url": "https://mcp.example.com/g", "headers": {"X-Api-Version": "2026-01-01"}},
                {"kind": "mcp", "url": "https://mcp.example.com/h", "headers": [{"name": "Authorization", "value": "Bearer {token}", "isSecret": true}]},
                {"kind": "mcp", "url": "https://mcp.example.com/i"}
            ]
        }]
    });
    let server = serve(move |_method, _path, _query| json(StatusCode::OK, payload.clone())).await;

    let entries = search(
        PublicDirectoryKind::IntegrationsSh,
        &server.base,
        "example",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();

    let urls: Vec<&str> = entries.iter().map(|entry| entry.mcp_url.as_str()).collect();
    assert_eq!(
        urls,
        vec!["https://mcp.example.com/g", "https://mcp.example.com/i"]
    );
    assert_eq!(
        entries[0].headers.get("X-Api-Version").map(String::as_str),
        Some("2026-01-01")
    );
    assert!(entries[1].headers.is_empty());
}

#[tokio::test]
async fn mcp_registry_filters_active_latest_streamable_http_entries() {
    let payload = json!({
        "servers": [
            {
                "server": {
                    "name": "com.foreverworks/notion",
                    "description": "Notion tools",
                    "version": "0.1.0",
                    "websiteUrl": "https://foreverworks.github.io/notion/",
                    "icons": [
                        {"src": "https://foreverworks.github.io/icon.svg", "mimeType": "image/svg+xml"}
                    ],
                    "remotes": [
                        {"type": "sse", "url": "https://mcp.foreverworks.com/sse"},
                        {"type": "streamable-http", "url": "https://mcp.foreverworks.com/mcp"}
                    ]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {
                        "status": "active",
                        "isLatest": true
                    }
                }
            },
            {
                "server": {
                    "name": "io.github.user/tool",
                    "version": "1.0.0",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.com/mcp"}]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/deprecated",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.com/mcp"}]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "deprecated", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/old",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.com/mcp"}]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": false}
                }
            },
            {
                "server": {
                    "name": "com.example/sse",
                    "remotes": [{"type": "sse", "url": "https://mcp.example.com/sse"}]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/plain-http",
                    "remotes": [{"type": "streamable-http", "url": "http://mcp.example.com/mcp"}]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/secret-header",
                    "remotes": [{
                        "type": "streamable-http",
                        "url": "https://mcp.example.com/mcp",
                        "headers": [{"name": "Authorization", "value": "Bearer {token}", "isSecret": true}]
                    }]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/versioned",
                    "remotes": [{
                        "type": "streamable-http",
                        "url": "https://mcp.example.com/mcp",
                        "headers": [{"name": "X-Api-Version", "value": "2026-01-01", "isRequired": true}]
                    }]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/authed",
                    "remotes": [{
                        "type": "streamable-http",
                        "url": "https://mcp.example.com/authed",
                        "auth": {"kind": "oauth"}
                    }]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/missing-meta",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.com/mcp"}]
                }
            },
            {
                "server": {
                    "name": "io.github.multi/tool",
                    "remotes": [
                        {"type": "streamable-http", "url": "http://mcp.example.com/mcp"},
                        {"type": "streamable-http", "url": "https://mcp.example.com/mcp"}
                    ]
                },
                "_meta": {
                    "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                }
            },
            {
                "server": {
                    "name": "com.example/nested-meta",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.com/mcp"}],
                    "_meta": {
                        "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
                    }
                }
            }
        ],
        "metadata": {"count": 11}
    });
    let server = serve(move |_method, _path, _query| json(StatusCode::OK, payload.clone())).await;

    let entries = search(
        PublicDirectoryKind::McpRegistry,
        &server.base,
        "notion",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();

    let log = server.log.lock().unwrap().clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, "GET");
    assert!(log[0].1.starts_with("/v0.1/servers?"));
    assert!(log[0].1.contains("limit=10"), "{}", log[0].1);

    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "com.foreverworks/notion",
            "io.github.user/tool",
            "com.example/versioned",
            "com.example/authed",
            "io.github.multi/tool",
            "com.example/nested-meta"
        ]
    );

    let notion = &entries[0];
    assert_eq!(notion.version.as_deref(), Some("0.1.0"));
    assert_eq!(notion.description.as_deref(), Some("Notion tools"));
    assert_eq!(
        notion.homepage.as_deref(),
        Some("https://foreverworks.github.io/notion/")
    );
    assert_eq!(
        notion.icon_url.as_deref(),
        Some("https://foreverworks.github.io/icon.svg")
    );
    assert_eq!(notion.mcp_url, "https://mcp.foreverworks.com/mcp");
    assert!(notion.official);
    assert!(notion.first_party);
    assert!(!notion.auth_required);
    assert!(notion.headers.is_empty());

    let community = &entries[1];
    assert_eq!(community.mcp_url, "https://mcp.example.com/mcp");
    assert!(!community.official);
    assert!(!community.first_party);

    let versioned = &entries[2];
    assert_eq!(
        versioned.headers.get("X-Api-Version").map(String::as_str),
        Some("2026-01-01")
    );
    // A required fixed header is public protocol data, not a sign-in.
    assert!(!versioned.auth_required);
    assert!(versioned.official);
    assert!(versioned.first_party);

    // An explicit auth declaration is what declares a sign-in.
    let authed = &entries[3];
    assert_eq!(authed.mcp_url, "https://mcp.example.com/authed");
    assert!(authed.auth_required);

    let multi = &entries[4];
    assert_eq!(multi.mcp_url, "https://mcp.example.com/mcp");
    assert!(!multi.official);
    assert!(!multi.first_party);

    let nested = &entries[5];
    assert!(nested.official);
    assert!(nested.first_party);
}

#[tokio::test]
async fn a_short_query_is_refused_before_any_request() {
    let server = serve(|_method, path, _query| match path {
        "/api/search" => json(StatusCode::OK, json!({"results": []})),
        "/v0.1/servers" => json(StatusCode::OK, json!({"servers": []})),
        _ => not_found(),
    })
    .await;
    let security = SecurityPolicy::default();

    for query in ["", "a", "ab", " a ", "あい"] {
        let error = search(
            PublicDirectoryKind::IntegrationsSh,
            &server.base,
            query,
            &security,
        )
        .await
        .unwrap_err();
        assert_eq!(error, DirectorySearchError::QueryTooShort, "{query:?}");
    }
    assert!(server.log.lock().unwrap().is_empty());

    let entries = search(
        PublicDirectoryKind::IntegrationsSh,
        &server.base,
        "あいう",
        &security,
    )
    .await
    .unwrap();
    assert!(entries.is_empty());
    let entries = search(
        PublicDirectoryKind::McpRegistry,
        &server.base,
        "abc",
        &security,
    )
    .await
    .unwrap();
    assert!(entries.is_empty());
    assert_eq!(server.log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn the_base_is_normalized_and_the_query_is_encoded() {
    let server = serve(|_method, path, _query| match path {
        "/mirror/api/search" => json(StatusCode::OK, json!({"results": []})),
        _ => not_found(),
    })
    .await;
    let base = format!("{}/mirror/", server.base);

    let entries = search(
        PublicDirectoryKind::IntegrationsSh,
        &base,
        "alpha beta",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();
    assert!(entries.is_empty());

    let log = server.log.lock().unwrap().clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, "GET");
    let (path, query) = log[0]
        .1
        .split_once('?')
        .expect("the request carries a query");
    assert_eq!(path, "/mirror/api/search");
    let parsed = reqwest::Url::parse(&format!("http://example.test/?{query}")).unwrap();
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("q".to_owned(), "alpha beta".to_owned()),
            ("limit".to_owned(), "8".to_owned()),
        ]
    );
}

#[tokio::test]
async fn policy_refusals_and_answer_limits_are_classified() {
    let server = serve(|_method, path, query| {
        if path != "/api/search" {
            return not_found();
        }
        if query.contains("big") {
            return bytes_response(
                StatusCode::OK,
                "application/json",
                vec![b'x'; (MAX_SEARCH_RESPONSE_BYTES as usize) + 1],
            );
        }
        if query.contains("fail") {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
        if query.contains("redirect") {
            return redirect("/elsewhere");
        }
        if query.contains("broken") {
            return bytes_response(StatusCode::OK, "application/json", b"not json".to_vec());
        }
        if query.contains("hollow") {
            return json(StatusCode::OK, json!({}));
        }
        json(StatusCode::OK, json!({"results": []}))
    })
    .await;
    let strict = SecurityPolicy {
        allow_private_endpoints: false,
        ..SecurityPolicy::default()
    };

    let error = search(
        PublicDirectoryKind::IntegrationsSh,
        &server.base,
        "abc",
        &strict,
    )
    .await
    .unwrap_err();
    assert_eq!(error, DirectorySearchError::PolicyRefused);
    assert!(server.log.lock().unwrap().is_empty());

    let security = SecurityPolicy::default();
    let cases: Vec<(&str, DirectorySearchError)> = vec![
        ("big", DirectorySearchError::TooLarge),
        ("fail", DirectorySearchError::Status(500)),
        ("redirect", DirectorySearchError::Status(302)),
        ("broken", DirectorySearchError::InvalidResponse),
        ("hollow", DirectorySearchError::InvalidResponse),
    ];
    for (query, expected) in cases {
        let error = search(
            PublicDirectoryKind::IntegrationsSh,
            &server.base,
            query,
            &security,
        )
        .await
        .unwrap_err();
        assert_eq!(error, expected, "{query}");
    }
    assert!(
        server
            .log
            .lock()
            .unwrap()
            .iter()
            .all(|(_, target)| !target.starts_with("/elsewhere")),
        "the redirect is never followed"
    );
}

#[tokio::test]
async fn a_search_returns_at_most_ten_entries() {
    let results: Vec<Value> = (0..15)
        .map(|index| {
            json!({
                "domain": format!("site{index}.example.com"),
                "name": format!("Site {index}"),
                "surfaces": [{
                    "kind": "mcp",
                    "url": format!("https://mcp.site{index}.example.com/mcp")
                }]
            })
        })
        .collect();
    let payload = json!({"results": results});
    let server = serve(move |_method, _path, _query| json(StatusCode::OK, payload.clone())).await;

    let entries = search(
        PublicDirectoryKind::IntegrationsSh,
        &server.base,
        "example",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();

    assert_eq!(entries.len(), 10);
    assert_eq!(entries[0].name, "Site 0");
    assert_eq!(entries[9].name, "Site 9");
}

/// One directory entry naming an MCP address and no visible headers.
fn entry(mcp_url: &str) -> DirectoryEntry {
    DirectoryEntry {
        name: "drawio".to_owned(),
        version: None,
        description: None,
        homepage: None,
        mcp_url: mcp_url.to_owned(),
        headers: BTreeMap::new(),
        auth_required: false,
        first_party: true,
        official: true,
        icon_url: None,
    }
}

#[test]
fn a_directory_offer_matches_exact_urls_and_headers() {
    let entries = vec![entry("https://mcp.drawio.example/mcp")];
    assert!(offers(
        &entries,
        "https://mcp.drawio.example/mcp",
        &BTreeMap::new()
    ));
    // A trailing slash and a host's letter case normalize to one address.
    assert!(offers(
        &entries,
        "https://MCP.DRAWIO.EXAMPLE/mcp/",
        &BTreeMap::new()
    ));
    // Loopback URLs are values like any other address.
    let loopback = vec![entry("http://127.0.0.1:4321/mcp")];
    assert!(offers(
        &loopback,
        "http://127.0.0.1:4321/mcp",
        &BTreeMap::new()
    ));
    // Another address, or text that is not one, matches nothing.
    assert!(!offers(
        &entries,
        "https://mcp.other.example/mcp",
        &BTreeMap::new()
    ));
    assert!(!offers(&entries, "not an address", &BTreeMap::new()));

    // The visible headers must equal the entry's exactly.
    let mut tenant = entry("https://mcp.drawio.example/mcp");
    tenant.headers = BTreeMap::from([("X-Tenant".to_owned(), "public-tenant".to_owned())]);
    assert!(offers(
        std::slice::from_ref(&tenant),
        "https://mcp.drawio.example/mcp",
        &tenant.headers
    ));
    assert!(!offers(
        std::slice::from_ref(&tenant),
        "https://mcp.drawio.example/mcp",
        &BTreeMap::new()
    ));
    let mut other = BTreeMap::new();
    other.insert("X-Tenant".to_owned(), "other-tenant".to_owned());
    assert!(!offers(
        std::slice::from_ref(&tenant),
        "https://mcp.drawio.example/mcp",
        &other
    ));
}

#[test]
fn shared_and_public_suffixes_are_never_first_party_publisher_domains() {
    for (url, domain) in [
        ("https://mcp.example.co.uk/mcp", "co.uk"),
        ("https://x.workers.dev/mcp", "workers.dev"),
        ("https://svc.run.app/mcp", "run.app"),
        ("https://app.up.railway.app/mcp", "up.railway.app"),
        ("https://x.pages.dev/mcp", "pages.dev"),
        ("https://x.vercel.app/mcp", "vercel.app"),
        ("https://x.netlify.app/mcp", "netlify.app"),
        ("https://x.github.io/mcp", "github.io"),
        ("https://x.on.aws/mcp", "on.aws"),
        ("https://x.hf.space/mcp", "hf.space"),
        (
            "https://x.azurecontainerapps.io/mcp",
            "azurecontainerapps.io",
        ),
        ("https://x.ondigitalocean.app/mcp", "ondigitalocean.app"),
        ("https://x.edu.cn/mcp", "edu.cn"),
        ("https://x.or.jp/mcp", "or.jp"),
        ("https://x.net.uk/mcp", "net.uk"),
        ("https://x.edu.au/mcp", "edu.au"),
        ("https://mcp.localhost/mcp", "mcp.localhost"),
        ("https://mcp.localhost/mcp", "localhost"),
        ("https://router.internal/mcp", "router.internal"),
    ] {
        assert!(
            !is_first_party_catalog_host(url, domain),
            "{url} vs {domain}"
        );
    }
    // A publisher domain below a shared suffix stays first-party.
    for (url, domain) in [
        ("https://mcp.example.co.uk/mcp", "example.co.uk"),
        ("https://mcp.foo.workers.dev/mcp", "foo.workers.dev"),
        ("https://mcp.svc.run.app/mcp", "svc.run.app"),
        ("https://mcp.app.up.railway.app/mcp", "app.up.railway.app"),
    ] {
        assert!(
            is_first_party_catalog_host(url, domain),
            "{url} vs {domain}"
        );
    }
}

#[tokio::test]
async fn registry_namespaces_use_the_shared_suffix_and_community_rules() {
    let official = json!({
        "io.modelcontextprotocol.registry/official": {"status": "active", "isLatest": true}
    });
    let payload = json!({
        "servers": [
            {
                "server": {
                    "name": "io.github/tool",
                    "remotes": [{"type": "streamable-http", "url": "https://github.io/mcp"}]
                },
                "_meta": official
            },
            {
                "server": {
                    "name": "uk.co.example/tool",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.example.co.uk/mcp"}]
                },
                "_meta": official
            },
            {
                "server": {
                    "name": "uk.co/tool",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.co.uk/mcp"}]
                },
                "_meta": official
            },
            {
                "server": {
                    "name": "app.railway.up/tool",
                    "remotes": [{"type": "streamable-http", "url": "https://mcp.up.railway.app/mcp"}]
                },
                "_meta": official
            },
            {
                "server": {
                    "name": "com.example/multi",
                    "remotes": [
                        {
                            "type": "streamable-http",
                            "url": "https://mcp.example.com/one",
                            "headers": [{"name": "Authorization", "value": "Bearer x", "isSecret": true}]
                        },
                        {
                            "type": "streamable-http",
                            "url": "https://mcp.example.com/two",
                            "headers": [
                                {"name": "X-Optional", "isRequired": false},
                                {"name": "X-Version", "value": "2026-01-01", "isRequired": true},
                                {"name": "X-Null", "value": null}
                            ]
                        }
                    ]
                },
                "_meta": official
            },
            {
                "server": {
                    "name": "com.example/required-missing",
                    "remotes": [
                        {
                            "type": "streamable-http",
                            "url": "https://mcp.example.com/a",
                            "headers": [{"name": "X-Needed", "isRequired": true}]
                        },
                        {"type": "streamable-http", "url": "https://mcp.example.com/b"}
                    ]
                },
                "_meta": official
            }
        ]
    });
    let server = serve(move |_method, _path, _query| json(StatusCode::OK, payload.clone())).await;

    let entries = search(
        PublicDirectoryKind::McpRegistry,
        &server.base,
        "example",
        &SecurityPolicy::default(),
    )
    .await
    .unwrap();

    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "io.github/tool",
            "uk.co.example/tool",
            "uk.co/tool",
            "app.railway.up/tool",
            "com.example/multi",
            "com.example/required-missing"
        ]
    );

    // `io.github` without a sub-namespace is still the community namespace.
    assert!(!entries[0].official);
    assert!(!entries[0].first_party);

    // A reverse-DNS namespace whose domain is a country-code registry is
    // official (not io.github) but not first-party.
    assert!(entries[1].official);
    assert!(entries[1].first_party);
    assert!(entries[2].official);
    assert!(!entries[2].first_party);
    assert!(entries[3].official);
    assert!(!entries[3].first_party);

    // A remote with a secret header is skipped in favour of a later usable
    // remote; an optional header with no value is skipped while the required
    // one is configured.
    let multi = &entries[4];
    assert_eq!(multi.mcp_url, "https://mcp.example.com/two");
    assert_eq!(
        multi.headers,
        BTreeMap::from([("X-Version".to_owned(), "2026-01-01".to_owned())])
    );
    assert!(multi.first_party);
    assert!(!multi.auth_required);

    // A required header with no value makes that remote unusable; the next
    // streamable-http remote still answers the entry.
    assert_eq!(entries[5].mcp_url, "https://mcp.example.com/b");
    assert!(entries[5].headers.is_empty());
}
