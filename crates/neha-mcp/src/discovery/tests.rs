use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, StatusCode, Uri, header::CONTENT_TYPE};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{
    DiscoveryError, DiscoveryOptions, FetchFailure, MAX_ICON_BYTES, MAX_NAME_BYTES,
    MAX_TOOL_DESCRIPTION_CHARS, MAX_TOOLS, default_name_for_host, discovery_client,
    discovery_public_client, fetch, fetch_first_icon, homepage_for, homepage_redirect_allowed,
    homepage_redirect_permitted, parse_homepage, parse_server_card, public_resolution_allowed,
    read_details_within, read_homepage, registrable_domain, resolve_icon_url, sanitize_plugin_name,
};
use crate::SecurityPolicy;
use crate::mcp::PROTOCOL_VERSION;
use crate::plugins::{AssetMediaType, normalize_plugin_name};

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

/// Whether the name obeys the synthesized plugin rule: 1 to [`MAX_NAME_BYTES`]
/// lowercase ASCII letters, digits, or `-`, starting and ending with a letter
/// or digit, with no `--`, and accepted by the synthesized name normalization.
fn valid_plugin_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=MAX_NAME_BYTES).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !name.contains("--")
        && neha::record::McpServerAdded::valid_name(name)
        && normalize_plugin_name(name).is_ok()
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
    let page = read_homepage(&client, &start, &security, &[])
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
        read_homepage(&client, &looping, &security, &[])
            .await
            .is_none(),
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
        read_homepage(&client, &start, &security, &[])
            .await
            .is_none(),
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
    assert_eq!(
        registrable_domain("svc-abc123.run.app").as_deref(),
        Some("svc-abc123.run.app")
    );
    assert_eq!(
        registrable_domain("myapp.up.railway.app").as_deref(),
        Some("myapp.up.railway.app")
    );
    assert_eq!(
        registrable_domain("mcp.example.on.aws").as_deref(),
        Some("example.on.aws")
    );
    assert_eq!(
        registrable_domain("space.hf.space").as_deref(),
        Some("space.hf.space")
    );
    assert_eq!(
        registrable_domain("api.azurecontainerapps.io").as_deref(),
        Some("api.azurecontainerapps.io")
    );
    assert_eq!(
        registrable_domain("app.ondigitalocean.app").as_deref(),
        Some("app.ondigitalocean.app")
    );
    assert_eq!(
        registrable_domain("a.b.edu.cn").as_deref(),
        Some("b.edu.cn")
    );
    assert_eq!(registrable_domain("x.or.jp").as_deref(), Some("x.or.jp"));
    assert_eq!(registrable_domain("x.net.uk").as_deref(), Some("x.net.uk"));
    assert_eq!(registrable_domain("x.edu.au").as_deref(), Some("x.edu.au"));
    assert_eq!(registrable_domain("127.0.0.1"), None);
    assert_eq!(registrable_domain("localhost"), None);
    assert_eq!(registrable_domain("co.uk"), None);
    assert_eq!(registrable_domain("workers.dev"), None);
    assert_eq!(registrable_domain("run.app"), None);
    assert_eq!(registrable_domain("up.railway.app"), None);
    assert_eq!(registrable_domain("pages.dev"), None);
    assert_eq!(registrable_domain("vercel.app"), None);
    assert_eq!(registrable_domain("netlify.app"), None);
    assert_eq!(registrable_domain("github.io"), None);
    assert_eq!(registrable_domain("on.aws"), None);
    assert_eq!(registrable_domain("foo.localhost"), None);
    assert_eq!(registrable_domain("a.foo.localhost"), None);
    assert_eq!(registrable_domain("printer.local"), None);
    assert_eq!(registrable_domain("db.internal"), None);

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
        let icon = fetch_first_icon(
            &client,
            std::slice::from_ref(&candidate),
            &security,
            &[],
            false,
        )
        .await;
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
        let icon = fetch_first_icon(
            &client,
            std::slice::from_ref(&candidate),
            &security,
            &[],
            false,
        )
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        DiscoveryOptions::default(),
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
        let error = super::read_remote_mcp_details(url, &security, DiscoveryOptions::default())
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
        DiscoveryOptions::default(),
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

#[test]
fn a_public_documents_icons_never_reach_loopback_or_private_addresses() {
    // Even when the deployment allows private endpoints (Local or single-Space),
    // a document that is not itself on loopback may not point an icon at the
    // host's loopback services, cloud metadata, or a private network.
    let security = SecurityPolicy {
        allow_private_endpoints: true,
        ..SecurityPolicy::default()
    };
    assert!(security.allow_private_endpoints);
    let bases = [
        reqwest::Url::parse("https://mcp.example.com/mcp").unwrap(),
        reqwest::Url::parse("https://example.com/").unwrap(),
        reqwest::Url::parse("https://public.example/.well-known/mcp/server-card.json").unwrap(),
    ];
    for base in &bases {
        for src in [
            "http://127.0.0.1:8080/x",
            "http://localhost:11434/api/tags",
            "https://127.0.0.1/x",
            "https://169.254.169.254/x",
            "https://10.0.0.5/x",
            "https://192.168.1.10/x",
            "https://[::1]/x",
            "https://intranet/x",
            "https://metadata.google.internal/x",
            "https://router.local/x",
            "https://example.com:8443/x",
            "http://example.com/x",
            "//127.0.0.1/x",
            "data:image/svg+xml,<svg/>",
        ] {
            assert_eq!(resolve_icon_url(src, base), None, "{src} from {base}");
        }
        // A public HTTPS icon on the default port stays available.
        assert_eq!(
            resolve_icon_url("https://cdn.example.com/icon.png", base)
                .map(|url| url.to_string())
                .as_deref(),
            Some("https://cdn.example.com/icon.png"),
            "{base}"
        );
    }
    let endpoint = reqwest::Url::parse("https://mcp.example.com/mcp").unwrap();
    assert_eq!(
        resolve_icon_url("icon.png", &endpoint)
            .map(|url| url.to_string())
            .as_deref(),
        Some("https://mcp.example.com/icon.png"),
        "a relative icon keeps the public document's own host"
    );
}

#[tokio::test]
async fn a_public_card_or_homepage_never_requests_a_private_icon() {
    let icon_server = serve(|_method, _path, _body, _base| {
        bytes_response(StatusCode::OK, "image/png", PNG.to_vec())
    })
    .await;
    let security = SecurityPolicy {
        allow_private_endpoints: true,
        ..SecurityPolicy::default()
    };
    let client = discovery_client(&security, Duration::from_millis(500)).unwrap();

    let card_url =
        reqwest::Url::parse("https://public.example/.well-known/mcp/server-card.json").unwrap();
    let card = json!({
        "name": "Public",
        "icons": [
            {"src": format!("{}/icon.png", icon_server.base)},
            {"src": "http://127.0.0.1:9/x"},
            {"src": "https://127.0.0.1/x"},
            {"src": "https://169.254.169.254/x"},
            {"src": "http://localhost:11434/api/tags"}
        ]
    });
    let enrichment = parse_server_card(card.as_object().unwrap(), &card_url);
    assert!(
        enrichment.icon_urls.is_empty(),
        "no rejected icon survives resolution: {:?}",
        enrichment.icon_urls
    );
    assert!(
        fetch_first_icon(&client, &enrichment.icon_urls, &security, &[], false)
            .await
            .is_none()
    );

    let homepage = parse_homepage(
        &format!(
            r#"<html><head><link rel="icon" href="{}/icon.png"><link rel="apple-touch-icon" href="https://127.0.0.1/x"></head></html>"#,
            icon_server.base
        ),
        &reqwest::Url::parse("https://public.example/").unwrap(),
    );
    assert!(
        homepage.icon_urls.is_empty(),
        "no rejected homepage icon survives resolution: {:?}",
        homepage.icon_urls
    );
    assert!(
        fetch_first_icon(&client, &homepage.icon_urls, &security, &[], true)
            .await
            .is_none()
    );
    assert!(
        icon_server.log.lock().unwrap().is_empty(),
        "the rejected icons made no outbound request"
    );
}

#[test]
fn a_loopback_documents_own_icons_still_resolve() {
    let base = reqwest::Url::parse("http://127.0.0.1:8080/mcp").unwrap();
    assert_eq!(
        resolve_icon_url("http://127.0.0.1:8080/icon.png", &base)
            .map(|url| url.to_string())
            .as_deref(),
        Some("http://127.0.0.1:8080/icon.png")
    );
    assert_eq!(
        resolve_icon_url("/icon.png", &base)
            .map(|url| url.to_string())
            .as_deref(),
        Some("http://127.0.0.1:8080/icon.png")
    );
    let localhost = reqwest::Url::parse("http://localhost:9000/mcp").unwrap();
    assert!(resolve_icon_url("http://localhost:9000/icon.png", &localhost).is_some());
    let secure = reqwest::Url::parse("https://127.0.0.1:8443/mcp").unwrap();
    assert!(resolve_icon_url("https://127.0.0.1:8443/icon.png", &secure).is_some());
    // An HTTPS document never downgrades to HTTP, even on loopback.
    assert!(resolve_icon_url("http://127.0.0.1:8443/icon.png", &secure).is_none());
}

#[test]
fn homepage_redirects_never_downgrade_or_reach_loopback_from_a_public_site() {
    let parse = |url: &str| reqwest::Url::parse(url).unwrap();
    assert!(homepage_redirect_allowed(
        &parse("https://www.example.com/page"),
        "https",
        "example.com"
    ));
    assert!(!homepage_redirect_allowed(
        &parse("http://www.example.com/page"),
        "https",
        "example.com"
    ));
    assert!(!homepage_redirect_allowed(
        &parse("https://127.0.0.1/page"),
        "https",
        "example.com"
    ));
    assert!(!homepage_redirect_allowed(
        &parse("http://127.0.0.1:8080/page"),
        "https",
        "example.com"
    ));
    assert!(!homepage_redirect_allowed(
        &parse("https://example.com:8443/page"),
        "https",
        "example.com"
    ));
    assert!(!homepage_redirect_allowed(
        &parse("https://evil.example/page"),
        "https",
        "example.com"
    ));
    // A loopback test page keeps its own local redirects and port.
    assert!(homepage_redirect_allowed(
        &parse("http://127.0.0.1:8080/final"),
        "http",
        "127.0.0.1"
    ));
    assert!(homepage_redirect_allowed(
        &parse("http://localhost:9000/final"),
        "http",
        "localhost"
    ));
}

#[test]
fn long_names_titles_and_domains_fit_the_synthesized_plugin_name() {
    assert_eq!(MAX_NAME_BYTES, 28);
    for length in 29..=60 {
        for raw in [
            "a".repeat(length),
            format!("{}-{}", "a".repeat(length - 3), "b".repeat(2)),
            format!("{}--{}", "A".repeat(length - 4), "b".repeat(3)),
        ] {
            let name = sanitize_plugin_name(&raw).expect("a long name still leaves letters");
            assert!(name.len() <= MAX_NAME_BYTES, "{raw} -> {name}");
            assert!(valid_plugin_name(&name), "{raw} -> {name}");
            assert!(normalize_plugin_name(&name).is_ok(), "{raw} -> {name}");
        }
        let title = super::clean_display(&"T".repeat(length), super::MAX_TITLE_CHARS).unwrap();
        let name = sanitize_plugin_name(&title).unwrap();
        assert!(valid_plugin_name(&name), "{title} -> {name}");
        assert!(normalize_plugin_name(&name).is_ok(), "{title} -> {name}");
        let domain = format!("{}.example.com", "d".repeat(length));
        let name = default_name_for_host(&domain);
        assert!(valid_plugin_name(&name), "{domain} -> {name}");
        assert!(normalize_plugin_name(&name).is_ok(), "{domain} -> {name}");
        let long_label = format!("mcp.{}.example.co.uk", "s".repeat(length));
        let name = default_name_for_host(&long_label);
        assert!(valid_plugin_name(&name), "{long_label} -> {name}");
        assert!(
            normalize_plugin_name(&name).is_ok(),
            "{long_label} -> {name}"
        );
    }
}

#[tokio::test]
async fn a_long_server_or_card_name_is_probed_into_a_synthesizable_plugin_name() {
    let server = serve(|method, path, body, _base| match (method.as_str(), path) {
        ("POST", path) if path.ends_with("/mcp") => {
            let message = mcp_message(body);
            match message["method"].as_str() {
                Some("initialize") => {
                    let info = path
                        .strip_prefix("/name/")
                        .and_then(|rest| rest.strip_suffix("/mcp"))
                        .and_then(|length| length.parse::<usize>().ok())
                        .map_or_else(|| json!({}), |length| json!({"name": "a".repeat(length)}));
                    rpc_initialize(&message["id"], info, false)
                }
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => not_found(),
            }
        }
        ("GET", "/.well-known/mcp/server-card.json") => json(
            StatusCode::OK,
            json!({"name": format!("Card {}", "T".repeat(55))}),
        ),
        _ => not_found(),
    })
    .await;

    // Every serverInfo.name length from 29 to 60 characters is clipped into a
    // name the synthesized package accepts.
    for length in 29..=60 {
        let url = format!("{}/name/{length}/mcp", server.base);
        let details = read_details_within(
            &url,
            &SecurityPolicy::default(),
            DiscoveryOptions::default(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(
            details.name.len() <= MAX_NAME_BYTES,
            "{length}-character server name became {}",
            details.name
        );
        assert_eq!(
            normalize_plugin_name(&details.name).unwrap(),
            details.name,
            "{length}-character server name"
        );
        let spec = crate::plugins::InlineMcpPluginSpec {
            name: details.name.clone(),
            version: None,
            description: details.description.clone(),
            homepage: None,
            url,
            headers: std::collections::BTreeMap::new(),
            auth_required: false,
            icon: None,
        };
        assert!(
            crate::plugins::synthesize_mcp_plugin(&spec).is_ok(),
            "{length}-character server name synthesizes from {}",
            details.name
        );
    }

    // The server card names a long title when the handshake names nothing.
    let card_url = format!("{}/card/mcp", server.base);
    let details = read_details_within(
        &card_url,
        &SecurityPolicy::default(),
        DiscoveryOptions::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert!(details.name.len() <= MAX_NAME_BYTES, "{}", details.name);
    assert_eq!(
        normalize_plugin_name(&details.name).unwrap(),
        details.name,
        "card name"
    );
    let spec = crate::plugins::InlineMcpPluginSpec {
        name: details.name.clone(),
        version: None,
        description: details.description.clone(),
        homepage: None,
        url: card_url,
        headers: std::collections::BTreeMap::new(),
        auth_required: false,
        icon: None,
    };
    assert!(
        crate::plugins::synthesize_mcp_plugin(&spec).is_ok(),
        "card name synthesizes from {}",
        details.name
    );
}

#[tokio::test]
async fn protected_resource_falls_back_to_the_root_after_a_404() {
    let server = serve(|_method, path, _body, base| match path {
        "/mcp" => empty(StatusCode::UNAUTHORIZED),
        "/.well-known/oauth-protected-resource/mcp" => not_found(),
        "/.well-known/oauth-protected-resource" => json(
            StatusCode::OK,
            json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": ["https://auth.example.com"],
                "resource_name": "Root Notion",
            }),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        DiscoveryOptions::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(details.auth_required);
    assert_eq!(details.resource_name.as_deref(), Some("Root Notion"));
    let log = server.log.lock().unwrap().clone();
    let paths: Vec<&str> = log
        .iter()
        .filter(|(_, path)| path.contains("oauth-protected-resource"))
        .map(|(_, path)| path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "/.well-known/oauth-protected-resource/mcp",
            "/.well-known/oauth-protected-resource"
        ]
    );
}

#[tokio::test]
async fn protected_resource_errors_do_not_fall_back_to_the_root() {
    let server = serve(|_method, path, _body, base| match path {
        "/mcp" | "/mismatch/mcp" | "/invalid/mcp" => empty(StatusCode::UNAUTHORIZED),
        "/.well-known/oauth-protected-resource/mcp" => empty(StatusCode::INTERNAL_SERVER_ERROR),
        "/.well-known/oauth-protected-resource/mismatch/mcp" => json(
            StatusCode::OK,
            json!({
                "resource": format!("{base}/somewhere-else"),
                "authorization_servers": ["https://auth.example.com"],
                "resource_name": "Wrong Resource",
            }),
        ),
        "/.well-known/oauth-protected-resource/invalid/mcp" => {
            bytes_response(StatusCode::OK, "application/json", b"not json".to_vec())
        }
        "/.well-known/oauth-protected-resource" => json(
            StatusCode::OK,
            json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": ["https://auth.example.com"],
                "resource_name": "Should Not Be Read",
            }),
        ),
        _ => not_found(),
    })
    .await;

    for path in ["/mcp", "/mismatch/mcp", "/invalid/mcp"] {
        let details = read_details_within(
            &format!("{}{path}", server.base),
            &SecurityPolicy::default(),
            DiscoveryOptions::default(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(details.auth_required, "{path}");
        assert_eq!(details.resource_name, None, "{path}");
        assert_eq!(details.resource_documentation, None, "{path}");
    }
    let log = server.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .all(|(_, path)| path != "/.well-known/oauth-protected-resource"),
        "a non-404 path answer never retried the root document: {log:?}"
    );
}

#[tokio::test]
async fn a_root_endpoint_url_keeps_its_written_spelling_for_the_resource_check() {
    let server = serve(|_method, path, _body, base| match path {
        "/" => empty(StatusCode::UNAUTHORIZED),
        "/.well-known/oauth-protected-resource" => json(
            StatusCode::OK,
            json!({
                // The resource is the origin root without a trailing slash,
                // the way the caller wrote the endpoint.
                "resource": base,
                "authorization_servers": ["https://auth.example.com"],
                "resource_name": "Root MCP",
            }),
        ),
        _ => not_found(),
    })
    .await;

    let details = read_details_within(
        &server.base,
        &SecurityPolicy::default(),
        DiscoveryOptions::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert!(details.auth_required);
    assert_eq!(details.resource_name.as_deref(), Some("Root MCP"));
    let log = server.log.lock().unwrap().clone();
    let metadata: Vec<&String> = log
        .iter()
        .filter(|(_, path)| path.contains("oauth-protected-resource"))
        .map(|(_, path)| path)
        .collect();
    assert_eq!(
        metadata,
        ["/.well-known/oauth-protected-resource"],
        "a root endpoint has one metadata address: {log:?}"
    );
}

#[tokio::test]
async fn a_slow_tool_listing_is_bounded_by_the_probe_stage_timeout() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let pages = Arc::new(AtomicUsize::new(0));
    let app_pages = Arc::clone(&pages);
    let app = Router::new().fallback(move |method: Method, _uri: Uri, body: Bytes| {
        let pages = Arc::clone(&app_pages);
        async move {
            let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match (method.as_str(), message["method"].as_str()) {
                ("POST", Some("initialize")) => json(
                    StatusCode::OK,
                    json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "protocolVersion": PROTOCOL_VERSION,
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "slow-tools"},
                        },
                    }),
                ),
                ("POST", Some("notifications/initialized")) => empty(StatusCode::ACCEPTED),
                ("POST", Some("tools/list")) => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let page = pages.fetch_add(1, Ordering::SeqCst);
                    json(
                        StatusCode::OK,
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {"tools": [], "nextCursor": format!("page-{page}")},
                        }),
                    )
                }
                _ => not_found(),
            }
        }
    });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let started = Instant::now();
    let details = read_details_within(
        &format!("http://{address}/mcp"),
        &SecurityPolicy::default(),
        DiscoveryOptions::default(),
        Duration::from_millis(120),
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(400),
        "the whole open+tools stage is bounded once: waited {elapsed:?}"
    );
    assert_eq!(
        details.name, "slow-tools",
        "the handshake already read survives the stage timeout"
    );
    assert!(details.tools.is_empty());
    assert!(
        pages.load(Ordering::SeqCst) < 16,
        "the stage timeout stops the pagination before its page cap"
    );
    task.abort();
}

#[tokio::test]
async fn a_public_document_cannot_resolve_a_loopback_hostname_even_with_private_endpoints_allowed()
{
    let security = SecurityPolicy {
        allow_private_endpoints: true,
        ..SecurityPolicy::default()
    };
    let address = reqwest::Url::parse("https://localhost/icon.png").unwrap();
    assert!(!public_resolution_allowed(&address, &security).await);

    // The public-only resolver pins the answer at connection time; the same
    // hostname is refused even without the pre-flight check.
    let client = discovery_public_client(&security, Duration::from_secs(2)).unwrap();
    let failure = fetch(&client, &address, 1024, &security, false).await;
    assert!(
        matches!(failure, Err(FetchFailure::Policy)),
        "the public resolver refuses a loopback hostname"
    );
    let failure = fetch(&client, &address, 1024, &security, true).await;
    assert!(
        matches!(failure, Err(FetchFailure::Policy)),
        "the derived-fetch pre-flight refuses it too"
    );

    // Behind an outbound proxy (where local container DNS may not exist),
    // public_resolution_allowed still rejects local/private/single-label hosts
    // statically without running local DNS lookups on public hostnames.
    let proxied = SecurityPolicy {
        allow_private_endpoints: true,
        outbound_proxy: Some(Arc::from("http://proxy.internal:3128")),
        ..SecurityPolicy::default()
    };
    for refused_url in [
        "https://localhost/icon.png",
        "https://localhost./icon.png",
        "https://sub.localhost/icon.png",
        "https://svc.internal/icon.png",
        "https://printer.local/icon.png",
        "https://intranet/icon.png",
        "https://intranet./icon.png",
        "https://./icon.png",
        "https://127.0.0.1/icon.png",
        "https://192.168.1.50/icon.png",
    ] {
        let url = reqwest::Url::parse(refused_url).unwrap();
        assert!(
            !public_resolution_allowed(&url, &proxied).await,
            "proxied pre-flight must still refuse {refused_url}"
        );
    }
    let public_unresolvable = reqwest::Url::parse("https://mcp.example.invalid/icon.png").unwrap();
    assert!(
        public_resolution_allowed(&public_unresolvable, &proxied).await,
        "proxied pre-flight delegates public hostname resolution to the proxy"
    );
}

#[tokio::test]
async fn allowed_domains_and_fetch_icon_gate_initial_icon_and_homepage_fetches() {
    let icon_server = serve(|_method, path, _body, _base| match path {
        "/icon.png" => bytes_response(StatusCode::OK, "image/png", PNG.to_vec()),
        _ => not_found(),
    })
    .await;
    let icon_origin = icon_server.base.clone();

    let server = serve(
        move |method, path, body, _base| match (method.as_str(), path) {
            ("POST", "/mcp") => {
                let message = mcp_message(body);
                match message["method"].as_str() {
                    Some("initialize") => rpc_initialize(
                        &message["id"],
                        json!({
                            "name": "drawio",
                            "description": "Make diagrams",
                            "icons": [
                                {"src": format!("{icon_origin}/icon.png"), "mimeType": "image/png"},
                                {"src": "/local-icon.png", "mimeType": "image/png"}
                            ],
                        }),
                        false,
                    ),
                    Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                    _ => not_found(),
                }
            }
            ("GET", "/local-icon.png") => bytes_response(StatusCode::OK, "image/png", PNG.to_vec()),
            _ => not_found(),
        },
    )
    .await;

    // 1. Disallowed initial URL is refused with PolicyRefused without hitting the server.
    let err = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        DiscoveryOptions {
            allowed_domains: &["allowed.example".to_owned()],
            fetch_icon: true,
        },
        Duration::from_secs(2),
    )
    .await
    .unwrap_err();
    assert_eq!(err, DiscoveryError::PolicyRefused);
    assert!(server.log.lock().unwrap().is_empty());

    // 2. fetch_icon: false skips icon fetches entirely.
    let no_icon = read_details_within(
        &format!("{}/mcp", server.base),
        &SecurityPolicy::default(),
        DiscoveryOptions {
            allowed_domains: &["127.0.0.1".to_owned()],
            fetch_icon: false,
        },
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert!(no_icon.icon.is_none());
    assert!(
        icon_server.log.lock().unwrap().is_empty(),
        "external icon must not be fetched when fetch_icon is false"
    );
    assert!(
        !server
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p)| p == "/local-icon.png"),
        "local icon must not be fetched when fetch_icon is false"
    );

    // 3. fetch_first_icon skips candidates outside allowed_domains without fetching them.
    let security = SecurityPolicy::default();
    let client = discovery_client(&security, Duration::from_secs(2)).unwrap();
    let disallowed_icon = reqwest::Url::parse(&format!("{}/icon.png", icon_server.base)).unwrap();
    let skipped = fetch_first_icon(
        &client,
        std::slice::from_ref(&disallowed_icon),
        &security,
        &["only-this.example".to_owned()],
        false,
    )
    .await;
    assert!(skipped.is_none());
    assert!(
        icon_server.log.lock().unwrap().is_empty(),
        "disallowed icon candidate must never be fetched"
    );

    // 4. Disallowed homepage is never fetched, and a true same-site redirect is
    // gated by allowed_domains even when homepage_redirect_allowed passes.
    let homepage_server = serve(|_method, _path, _body, _base| {
        bytes_response(StatusCode::OK, "text/html", b"<title>Home</title>".to_vec())
    })
    .await;

    let home_url = reqwest::Url::parse(&format!("{}/", homepage_server.base)).unwrap();
    assert!(
        read_homepage(
            &client,
            &home_url,
            &security,
            &["mcp.only.example".to_owned()]
        )
        .await
        .is_none()
    );
    assert!(
        homepage_server.log.lock().unwrap().is_empty(),
        "disallowed homepage must never be fetched"
    );

    // Same-site HTTPS redirect: https://example.com/ -> https://www.example.com/
    // passes homepage_redirect_allowed, so allowed_domains must be the gate that rejects it.
    let www_next = reqwest::Url::parse("https://www.example.com/").unwrap();
    assert!(
        homepage_redirect_allowed(&www_next, "https", "example.com"),
        "precondition: same-site HTTPS redirect passes homepage_redirect_allowed"
    );
    assert!(
        !homepage_redirect_permitted(
            &www_next,
            "https",
            "example.com",
            &["example.com".to_owned()]
        ),
        "exact-host allowlist must reject same-site redirect to www subdomain"
    );
    assert!(
        homepage_redirect_permitted(
            &www_next,
            "https",
            "example.com",
            &["*.example.com".to_owned()],
        ),
        "wildcard allowlist permits same-site redirect to www subdomain"
    );
    assert!(
        homepage_redirect_permitted(
            &www_next,
            "https",
            "example.com",
            &["www.example.com".to_owned()],
        ),
        "explicit target-host allowlist permits same-site redirect to www subdomain"
    );

    // Verify eTLD+1 homepage URL is rejected by narrow subdomain allowlist.
    let sub_endpoint = reqwest::Url::parse("https://mcp.example.com/v1").unwrap();
    let etld_homepage = homepage_for(&sub_endpoint).expect("eTLD+1 homepage");
    assert_eq!(etld_homepage.as_str(), "https://example.com/");
    assert!(!neha::config::mcp_url_matches_allowed_domains(
        etld_homepage.as_str(),
        &["mcp.example.com".to_owned()],
    ));
}
