//! Plugin catalog commands through the built CLI.

use axum::Router;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::*;

/// The leading bytes of a small PNG icon.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

/// Serves a loopback Streamable HTTP MCP server that publishes its name,
/// version, description, icon, homepage, and two public tools.
async fn mock_mcp_server() -> String {
    let app = Router::new()
        .route(
            "/mcp",
            post(|body: Bytes| async move {
                let message: Value = serde_json::from_slice(&body).expect("MCP JSON");
                let reply = match message["method"].as_str() {
                    Some("initialize") => json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {"tools": {}},
                            "serverInfo": {
                                "name": "drawio",
                                "title": "Draw.io",
                                "version": "1.3.0",
                                "description": "Create and edit diagrams.",
                                "websiteUrl": "https://www.drawio.example/",
                                "icons": [{"src": "/icon.png"}],
                            },
                        },
                    }),
                    Some("notifications/initialized") => {
                        return StatusCode::ACCEPTED.into_response();
                    }
                    Some("tools/list") => json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "tools": [
                                {"name": "create_diagram", "description": "Create a diagram"},
                                {"name": "export", "description": "Export a diagram"},
                            ],
                        },
                    }),
                    _ => return StatusCode::NOT_FOUND.into_response(),
                };
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(reply.to_string()))
                    .unwrap()
            }),
        )
        .route(
            "/icon.png",
            get(|| async { ([("content-type", "image/png")], PNG) }),
        )
        .fallback(|| async { StatusCode::NOT_FOUND });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{address}/mcp")
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_and_install_index_run_against_a_real_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    // `browse` lists the built-in official directory and what it offers; a
    // cached index answers again without `--refresh` too.
    let browsed = run(&home, &credential, &["plugin", "browse"]);
    assert!(
        browsed
            .lines()
            .any(|line| line == "builtin://official  ready"),
        "{browsed}"
    );
    assert!(
        browsed.contains(&format!(
            "  context7  {}  Look up current library documentation",
            neha_space::builtin_plugins::VERSION
        )),
        "{browsed}"
    );
    let refreshed = run(&home, &credential, &["plugin", "browse", "--refresh"]);
    assert!(
        refreshed
            .lines()
            .any(|line| line == "builtin://official  ready"),
        "{refreshed}"
    );

    // `install-index` previews, prints what the package brings, and installs
    // exactly the digest and source the preview stated.
    let installed = run(
        &home,
        &credential,
        &["plugin", "install-index", "builtin://official", "context7"],
    );
    assert!(installed.starts_with("Will install:\n"), "{installed}");
    assert!(
        installed.contains(&format!(
            "Package context7 {}",
            neha_space::builtin_plugins::VERSION
        )),
        "{installed}"
    );
    assert!(
        installed.contains("  server: context7-mcp (https://mcp.context7.com/mcp)"),
        "{installed}"
    );
    assert!(installed.contains("Installed package "), "{installed}");

    let listed = run(&home, &credential, &["plugin", "list"]);
    assert!(
        listed.contains(&format!(
            "  context7  {}  ",
            neha_space::builtin_plugins::VERSION
        )),
        "{listed}"
    );

    // A same-version install-index is a reinstall, not an update: it keeps the
    // package id and records the same version again.
    let reinstalled = run(
        &home,
        &credential,
        &["plugin", "install-index", "builtin://official", "context7"],
    );
    assert!(reinstalled.contains("Installed package "), "{reinstalled}");

    // A package the index does not offer fails with the Space's own refusal.
    let missing = cli(
        &home,
        &credential,
        &[
            "plugin",
            "install-index",
            "builtin://official",
            "no-such-plugin",
        ],
    );
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains("the index offers no such package"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn preview_and_install_url_run_against_a_real_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let mcp_url = mock_mcp_server().await;

    // `preview-url` reports what the server says about itself and what the
    // synthesized plugin would bring; nothing is installed.
    let preview = run(&home, &credential, &["plugin", "preview-url", &mcp_url]);
    assert!(preview.contains("Package drawio 1.3.0"), "{preview}");
    assert!(preview.contains("Create and edit diagrams."), "{preview}");
    assert!(
        preview.contains("  homepage: https://www.drawio.example/"),
        "{preview}"
    );
    assert!(
        preview.contains(&format!("  source: {mcp_url}")),
        "{preview}"
    );
    assert!(preview.contains("  icon: provided"), "{preview}");
    assert!(preview.contains("  sign-in required: no"), "{preview}");
    assert!(preview.contains("  tools: 2"), "{preview}");
    assert!(
        preview.contains("    tool: create_diagram (Create a diagram)"),
        "{preview}"
    );
    assert!(
        !preview.contains("data:image/png"),
        "the icon is not dumped: {preview}"
    );
    assert!(
        !run(&home, &credential, &["plugin", "list"]).contains("drawio"),
        "a preview installs nothing"
    );

    // The name can be overridden and is normalized; an unusable name is
    // refused with the naming rule.
    let named = run(
        &home,
        &credential,
        &["plugin", "preview-url", &mcp_url, "--name", "Diagrams"],
    );
    assert!(named.contains("Package diagrams 1.3.0"), "{named}");
    let refused = cli(
        &home,
        &credential,
        &["plugin", "preview-url", &mcp_url, "--name", "not a name"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not usable"), "{stderr}");

    // A script that does not pass `--yes` and has no terminal is refused
    // before anything is installed.
    let unconfirmed = cli(&home, &credential, &["plugin", "install-url", &mcp_url]);
    assert!(!unconfirmed.status.success());
    let stderr = String::from_utf8_lossy(&unconfirmed.stderr);
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(!run(&home, &credential, &["plugin", "list"]).contains("drawio"));

    // With `--yes` the install prints the preview and records the standard
    // synthesized package and its one MCP server.
    let installed = run(
        &home,
        &credential,
        &["plugin", "install-url", &mcp_url, "--yes"],
    );
    assert!(installed.starts_with("Will install:\n"), "{installed}");
    assert!(installed.contains("Package drawio 1.3.0"), "{installed}");
    assert!(installed.contains("Installed package "), "{installed}");
    let listed = run(&home, &credential, &["plugin", "list"]);
    assert!(listed.contains("  drawio  1.3.0  "), "{listed}");
    let package = listed
        .split_whitespace()
        .next()
        .expect("the installed package id");
    let shown = run(&home, &credential, &["plugin", "show", package]);
    assert!(shown.contains("Package drawio 1.3.0"), "{shown}");
    assert!(
        shown.contains(&format!("  server: drawio-mcp ({mcp_url})")),
        "{shown}"
    );

    // Reinstalling the same URL keeps the package identity and is not an
    // update; the pinned digest matches the preview.
    let again = run(
        &home,
        &credential,
        &["plugin", "install-url", &mcp_url, "--yes"],
    );
    assert!(again.contains("Installed package "), "{again}");
    let relisted = run(&home, &credential, &["plugin", "list"]);
    assert!(relisted.starts_with(package), "{relisted}");
    assert_eq!(relisted.lines().count(), 1, "{relisted}");
}
