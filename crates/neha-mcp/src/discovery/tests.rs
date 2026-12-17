use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, StatusCode, Uri, header::CONTENT_TYPE};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{
    DiscoveryError, MAX_ICON_BYTES, MAX_TOOL_DESCRIPTION_CHARS, MAX_TOOLS, default_name_for_host,
    discovery_client, fetch_first_icon, homepage_for, parse_homepage, read_details_within,
    read_homepage, registrable_domain,
};
use crate::SecurityPolicy;
use crate::mcp::PROTOCOL_VERSION;
use crate::plugins::AssetMediaType;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nicon-bytes";
const JPEG: &[u8] = b"\xff\xd8\xfficon-bytes";
const WEBP: &[u8] = b"RIFF\x04\x00\x00\x00WEBPicon";

type Handler = Arc<dyn Fn(&Method, &str, &Bytes, &str) -> Response + Send + Sync>;

/// One fake HTTP server and the requests it received.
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
/// with the server's own origin as the fourth argument.
async fn serve(
    handler: impl Fn(&Method, &str, &Bytes, &str) -> Response + Send + Sync + 'static,
) -> FakeServer {
    let handler: Handler = Arc::new(handler);
    let log = Arc::new(Mutex::new(Vec::new()));
    let app_log = Arc::clone(&log);
    let base: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
    let app_base = Arc::clone(&base);
    let app = Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let handler = Arc::clone(&handler);
        let log = Arc::clone(&app_log);
        let base = Arc::clone(&app_base);
        async move {
            let path = uri.path().to_owned();
            log.lock()
                .unwrap()
                .push((method.as_str().to_owned(), path.clone()));
            let base = base.get().cloned().unwrap_or_default();
            handler(&method, &path, &body, &base)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let _ = base.set(origin.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    FakeServer {
        base: origin,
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

fn rpc_initialize(id: &Value, server_info: Value, tools_supported: bool) -> Response {
    let capabilities = if tools_supported {
        json!({"tools": {}})
    } else {
        json!({})
    };
    json(
        StatusCode::OK,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": capabilities,
                "serverInfo": server_info,
            },
        }),
    )
}

fn rpc_tools(id: &Value, tools: Value) -> Response {
    json(
        StatusCode::OK,
        json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}}),
    )
}

fn mcp_message(body: &Bytes) -> Value {
    serde_json::from_slice(body).expect("the MCP request is JSON")
}

/// Whether the name obeys both the plugin name rule and the MCP server name
/// rule: 1 to 32 lowercase ASCII letters, digits, or `-`, starting and ending
/// with a letter or digit, with no `--`.
fn valid_plugin_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !name.contains("--")
        && neha::record::McpServerAdded::valid_name(name)
}

#[tokio::test]
async fn details_merge_the_handshake_tools_and_icon() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => rpc_initialize(
                    &message["id"],
                    json!({
                        "name": "drawio",
                        "title": "Draw.io",
                        "version": "1.2.3",
                        "description": "Make diagrams",
                        "websiteUrl": "https://draw.io/",
                        "icons": [{"src": "icon.png", "mimeType": "image/png"}],
                    }),
                    true,
                ),
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                Some("tools/list") => rpc_tools(
                    &message["id"],
                    json!([
                        {"name": "create_diagram", "description": "Create a diagram"},
                        {"name": "export", "description": "Export"}
                    ]),
                ),
                _ => not_found(),
            }
        }
        ("GET", "/icon.png") => bytes_response(StatusCode::OK, "image/png", PNG.to_vec()),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert_eq!(details.name, "drawio");
    assert_eq!(details.title.as_deref(), Some("Draw.io"));
    assert_eq!(details.version.as_deref(), Some("1.2.3"));
    assert_eq!(details.description.as_deref(), Some("Make diagrams"));
    assert_eq!(details.website_url.as_deref(), Some("https://draw.io/"));
    assert_eq!(
        details.icon,
        Some(super::RemoteIcon {
            media_type: AssetMediaType::Png,
            bytes: PNG.to_vec(),
        })
    );
    assert_eq!(details.tools.len(), 2);
    assert_eq!(details.tools[0].name, "create_diagram");
    assert_eq!(details.tools[0].description, "Create a diagram");
    assert_eq!(details.tools[1].name, "export");
    assert!(!details.auth_required);
    assert_eq!(details.resource_name, None);
    assert_eq!(details.resource_documentation, None);
    assert!(!details.server_card_found);
    assert_eq!(details.source_host, "127.0.0.1");
}

#[tokio::test]
async fn tool_summaries_are_bounded() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => rpc_initialize(&message["id"], json!({"name": "many"}), true),
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                Some("tools/list") => {
                    let tools: Vec<Value> = (0..120)
                        .map(|index| {
                            json!({
                                "name": format!("tool_{index}"),
                                "description": "x".repeat(300),
                            })
                        })
                        .collect();
                    rpc_tools(&message["id"], Value::Array(tools))
                }
                _ => not_found(),
            }
        }
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert_eq!(details.tools.len(), MAX_TOOLS);
    assert_eq!(details.tools[0].name, "tool_0");
    assert!(
        details
            .tools
            .iter()
            .all(|tool| tool.description.chars().count() <= MAX_TOOL_DESCRIPTION_CHARS)
    );
    assert_eq!(details.name, "many");
}

#[tokio::test]
async fn a_401_handshake_reports_auth_and_reads_the_protected_resource() {
    let server = serve(|_method, path, _body, base| match path {
        "/mcp" => empty(StatusCode::UNAUTHORIZED),
        "/.well-known/oauth-protected-resource/mcp" => json(
            StatusCode::OK,
            json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": ["https://auth.example.com"],
                "resource_name": "Notion",
                "resource_documentation": "https://example.com/docs",
            }),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(details.auth_required);
    assert_eq!(details.resource_name.as_deref(), Some("Notion"));
    assert_eq!(
        details.resource_documentation.as_deref(),
        Some("https://example.com/docs")
    );
    assert_eq!(details.name, "local-mcp");
    assert_eq!(details.tools.len(), 0);
    assert!(!details.server_card_found);
    assert!(
        server
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|(_, path)| path == "/.well-known/oauth-protected-resource/mcp")
    );
}

#[tokio::test]
async fn a_401_with_untrusted_protected_resource_is_not_read_into_details() {
    let server = serve(|_method, path, _body, base| match path {
        "/mcp" => empty(StatusCode::UNAUTHORIZED),
        "/.well-known/oauth-protected-resource/mcp" => json(
            StatusCode::OK,
            json!({
                "resource": format!("{base}/mcp"),
                // An authorization server over plain HTTP is not one this
                // Space accepts, so the document is not this server's metadata.
                "authorization_servers": ["http://auth.example.com"],
                "resource_name": "Should Not Be Read",
                "resource_documentation": "https://example.com/docs",
            }),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(details.auth_required);
    assert_eq!(details.resource_name, None);
    assert_eq!(details.resource_documentation, None);
}

#[tokio::test]
async fn the_server_card_fills_remaining_gaps() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => {
                    rpc_initialize(&message["id"], json!({"version": "0.1.0"}), false)
                }
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => not_found(),
            }
        }
        ("GET", "/.well-known/mcp/server-card.json") => json(
            StatusCode::OK,
            json!({
                "name": "Card Draw",
                "title": "Card Draw",
                "description": "Card description",
                "version": "9.9.9",
                "websiteUrl": "https://draw.io/",
                "icons": [{"src": "card-icon.png", "mimeType": "image/png"}],
            }),
        ),
        ("GET", "/.well-known/mcp/card-icon.png") => {
            bytes_response(StatusCode::OK, "image/png", PNG.to_vec())
        }
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(details.server_card_found);
    assert_eq!(details.name, "card-draw");
    assert_eq!(details.title.as_deref(), Some("Card Draw"));
    assert_eq!(details.description.as_deref(), Some("Card description"));
    // The handshake's version wins; the card only fills what is missing.
    assert_eq!(details.version.as_deref(), Some("0.1.0"));
    assert_eq!(details.website_url.as_deref(), Some("https://draw.io/"));
    assert_eq!(
        details.icon,
        Some(super::RemoteIcon {
            media_type: AssetMediaType::Png,
            bytes: PNG.to_vec(),
        })
    );
}

#[tokio::test]
async fn an_oversized_server_card_is_ignored() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => {
                    rpc_initialize(&message["id"], json!({"name": "tiny"}), false)
                }
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => not_found(),
            }
        }
        ("GET", "/.well-known/mcp/server-card.json") => json(
            StatusCode::OK,
            json!({"name": "huge", "description": "x".repeat(70 * 1024)}),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(!details.server_card_found);
    assert_eq!(details.name, "tiny");
    assert_eq!(details.description, None);
}

#[test]
fn homepage_metadata_is_read_from_title_meta_and_icon_links() {
    let page = r#"<!doctype html><html><head>
        <title>Draw &amp; Diagram &#8212; Tool</title>
        <meta name="description" content="A &quot;fast&quot; &gt; diagram tool">
        <meta property="og:description" content="og text">
        <link rel="icon" href="/favicon.svg">
        <link rel="apple-touch-icon" href="https://cdn.draw.io/icon.png">
        <link rel="icon" href="data:image/svg+xml,<svg/>">
    </head><body></body></html>"#;
    let page_url = reqwest::Url::parse("https://draw.io/").unwrap();
    let metadata = parse_homepage(page, &page_url);
    assert_eq!(metadata.title.as_deref(), Some("Draw & Diagram — Tool"));
    assert_eq!(
        metadata.description.as_deref(),
        Some("A \"fast\" > diagram tool")
    );
    assert_eq!(
        metadata.icon_urls,
        vec![
            reqwest::Url::parse("https://draw.io/favicon.svg").unwrap(),
            reqwest::Url::parse("https://cdn.draw.io/icon.png").unwrap(),
        ],
        "a data: icon is refused before any fetch"
    );

    let og_only = r#"<html><head><meta property="og:description" content="Only og"><title>Og</title></head></html>"#;
    let metadata = parse_homepage(og_only, &page_url);
    assert_eq!(metadata.title.as_deref(), Some("Og"));
    assert_eq!(metadata.description.as_deref(), Some("Only og"));
}

#[tokio::test]
async fn homepage_follows_same_site_redirects_and_refuses_off_site_ones() {
    let server = serve(|_method, path, _body, _base| match path {
        "/" => redirect("/final"),
        "/final" => bytes_response(
            StatusCode::OK,
            "text/html",
            b"<html><head><title>Final</title><meta name=\"description\" content=\"Final page\"><link rel=\"icon\" href=\"/icon.png\"></head></html>".to_vec(),
        ),
        "/loop0" => redirect("/loop1"),
        "/loop1" => redirect("/loop2"),
        "/loop2" => redirect("/loop3"),
        "/loop3" => bytes_response(StatusCode::OK, "text/html", b"<title>Too far</title>".to_vec()),
        _ => not_found(),
    })
    .await;
    let client = discovery_client(&SecurityPolicy::default(), Duration::from_secs(2)).unwrap();
    let security = SecurityPolicy::default();

    let start = reqwest::Url::parse(&format!("{}/", server.base)).unwrap();
    let page = read_homepage(&client, &start, &security)
        .await
        .expect("a same-site redirect is followed");
    assert_eq!(page.title.as_deref(), Some("Final"));
    assert_eq!(page.description.as_deref(), Some("Final page"));
    assert_eq!(
        page.icon_urls,
        vec![reqwest::Url::parse(&format!("{}/icon.png", server.base)).unwrap()]
    );

    let looping = reqwest::Url::parse(&format!("{}/loop0", server.base)).unwrap();
    assert!(
        read_homepage(&client, &looping, &security).await.is_none(),
        "more than two redirects are refused"
    );
    assert!(
        server
            .log
            .lock()
            .unwrap()
            .iter()
            .all(|(_, path)| path != "/loop3"),
        "the third redirect target is never requested"
    );

    let target = serve(|_method, _path, _body, _base| {
        bytes_response(
            StatusCode::OK,
            "text/html",
            b"<title>Elsewhere</title>".to_vec(),
        )
    })
    .await;
    let off_site = target.base.replace("127.0.0.1", "localhost");
    let origin =
        serve(move |_method, _path, _body, _base| redirect(&format!("{off_site}/page"))).await;
    let start = reqwest::Url::parse(&format!("{}/", origin.base)).unwrap();
    assert!(
        read_homepage(&client, &start, &security).await.is_none(),
        "an off-site redirect is refused"
    );
    assert!(
        target.log.lock().unwrap().is_empty(),
        "the off-site target is never requested"
    );
}

#[test]
fn registrable_domains_and_fallback_names_are_derived_without_network() {
    assert_eq!(
        registrable_domain("mcp.draw.io").as_deref(),
        Some("draw.io")
    );
    assert_eq!(
        registrable_domain("a.b.example.co.uk").as_deref(),
        Some("example.co.uk")
    );
    assert_eq!(
        registrable_domain("tldraw-mcp-app.tldraw.workers.dev").as_deref(),
        Some("tldraw.workers.dev")
    );
    assert_eq!(registrable_domain("127.0.0.1"), None);
    assert_eq!(registrable_domain("localhost"), None);
    assert_eq!(registrable_domain("co.uk"), None);

    let endpoint = reqwest::Url::parse("https://mcp.draw.io/mcp").unwrap();
    assert_eq!(
        homepage_for(&endpoint)
            .map(|url| url.to_string())
            .as_deref(),
        Some("https://draw.io/")
    );
    let loopback = reqwest::Url::parse("http://127.0.0.1:8080/mcp").unwrap();
    assert!(homepage_for(&loopback).is_none());

    for (host, expected) in [
        ("mcp.draw.io", "draw"),
        ("example.com", "example"),
        ("127.0.0.1", "local-mcp"),
        ("localhost", "local-mcp"),
    ] {
        let name = default_name_for_host(host);
        assert_eq!(name, expected, "{host}");
        assert!(valid_plugin_name(&name), "{name}");
    }
    assert!(valid_plugin_name(&default_name_for_host("")));
}

#[tokio::test]
async fn hostile_svg_icons_are_never_an_icon() {
    let current = Arc::new(Mutex::new(Vec::<u8>::new()));
    let served = Arc::clone(&current);
    let server = serve(move |_method, _path, _body, _base| {
        let bytes = served.lock().unwrap().clone();
        bytes_response(StatusCode::OK, "image/svg+xml", bytes)
    })
    .await;
    let client = discovery_client(&SecurityPolicy::default(), Duration::from_secs(2)).unwrap();
    let security = SecurityPolicy::default();
    let candidate = reqwest::Url::parse(&format!("{}/icon.svg", server.base)).unwrap();

    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "script",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec(),
        ),
        (
            "uppercase script",
            b"<SVG><SCRIPT>alert(1)</SCRIPT></SVG>".to_vec(),
        ),
        (
            "foreign object",
            b"<svg><foreignObject><div>x</div></foreignObject></svg>".to_vec(),
        ),
        (
            "event attribute",
            b"<svg onload=\"alert(1)\"></svg>".to_vec(),
        ),
        (
            "javascript url",
            b"<svg><a xlink:href=\"javascript:alert(1)\">x</a></svg>".to_vec(),
        ),
        (
            "nested data link",
            b"<svg><image href=\"data:image/png;base64,AAAA\"/></svg>".to_vec(),
        ),
        ("not svg", b"<html><body>hello</body></html>".to_vec()),
        ("invalid utf8", b"<svg>\xff\xfe</svg>".to_vec()),
        ("not an image", b"hello".to_vec()),
        ("oversized raster", {
            let mut bytes = PNG.to_vec();
            bytes.resize((MAX_ICON_BYTES + 1) as usize, 0);
            bytes
        }),
    ];
    for (name, bytes) in cases {
        *current.lock().unwrap() = bytes;
        let icon = fetch_first_icon(&client, std::slice::from_ref(&candidate), &security).await;
        assert!(icon.is_none(), "{name} was accepted as an icon");
    }

    let accepted: Vec<(&str, Vec<u8>, AssetMediaType)> = vec![
        (
            "static svg",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"1\" height=\"1\"/></svg>"
                .to_vec(),
            AssetMediaType::Svg,
        ),
        ("png", PNG.to_vec(), AssetMediaType::Png),
        ("jpeg", JPEG.to_vec(), AssetMediaType::Jpeg),
        ("webp", WEBP.to_vec(), AssetMediaType::Webp),
    ];
    for (name, bytes, expected) in accepted {
        *current.lock().unwrap() = bytes.clone();
        let icon = fetch_first_icon(&client, std::slice::from_ref(&candidate), &security)
            .await
            .unwrap_or_else(|| panic!("{name} is a valid icon"));
        assert_eq!(icon.media_type, expected, "{name}");
        assert_eq!(icon.bytes, bytes, "{name}");
    }
}

#[tokio::test]
async fn a_hostile_declared_icon_leaves_details_without_an_icon() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => rpc_initialize(
                    &message["id"],
                    json!({
                        "name": "hostile",
                        "icons": [{"src": "/evil.svg", "mimeType": "image/svg+xml"}],
                    }),
                    false,
                ),
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => not_found(),
            }
        }
        ("GET", "/evil.svg") => bytes_response(
            StatusCode::OK,
            "image/svg+xml",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec(),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert_eq!(details.name, "hostile");
    assert_eq!(details.icon, None);
}

#[tokio::test]
async fn a_silent_server_falls_back_to_the_host_name() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        StatusCode::OK
    });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let started = Instant::now();
    let details = read_details_within(
        &format!("http://{address}/mcp"),
        &SecurityPolicy::default(),
        Duration::from_millis(80),
    )
    .await
    .unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the probe waited {:?}",
        started.elapsed()
    );
    assert_eq!(details.name, "local-mcp");
    assert!(valid_plugin_name(&details.name));
    assert!(details.tools.is_empty());
    assert_eq!(details.description, None);
    assert_eq!(details.icon, None);
    assert!(!details.auth_required);
    assert!(!details.server_card_found);
    task.abort();
}

#[tokio::test]
async fn a_strict_policy_refuses_a_loopback_endpoint_before_connecting() {
    let server = serve(|_method, _path, _body, _base| not_found()).await;
    let strict = SecurityPolicy {
        allow_private_endpoints: false,
        ..SecurityPolicy::default()
    };

    let error = read_details_within(
        &format!("{}/mcp", server.base),
        &strict,
        Duration::from_secs(2),
    )
    .await
    .unwrap_err();

    assert_eq!(error, DiscoveryError::PolicyRefused);
    assert!(server.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn invalid_urls_are_rejected_without_network() {
    let security = SecurityPolicy::default();
    for url in [
        "http://mcp.example.com/mcp",
        "https://user:secret@mcp.example.com/mcp",
        "https://mcp.example.com/mcp?token=x",
        "https://mcp.example.com/mcp#fragment",
        "ftp://mcp.example.com/mcp",
        "not a url",
    ] {
        let error = super::read_remote_mcp_details(url, &security)
            .await
            .unwrap_err();
        assert_eq!(error, DiscoveryError::InvalidUrl, "{url}");
        assert!(
            !error.to_string().contains("secret") && !error.to_string().contains("token"),
            "the error repeats no input: {error}"
        );
    }
}

#[tokio::test]
async fn probe_requests_never_follow_redirects() {
    let server = serve(|method, path, _body, _base| match (method.as_str(), path) {
        ("POST", "/mcp") => redirect("/mcp-next"),
        ("GET", "/.well-known/mcp/server-card.json") => redirect("/card-next"),
        ("GET", "/mcp-next") => json(StatusCode::OK, json!({"name": "wrong"})),
        ("GET", "/card-next") => json(StatusCode::OK, json!({"name": "wrong-card"})),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert_eq!(details.name, "local-mcp");
    assert!(!details.server_card_found);
    let log = server.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .all(|(_, path)| path != "/mcp-next" && path != "/card-next"),
        "a redirect was followed: {log:?}"
    );
    assert_eq!(
        log.iter()
            .filter(|(method, path)| method == "POST" && path == "/mcp")
            .count(),
        1
    );
}
