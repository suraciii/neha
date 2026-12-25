//! The public client-installer routes through the real listener.
//!
//! These tests hold the whole path a phone or a browser takes: an
//! unauthenticated `GET` on a Space address reaches the Control Plane's
//! `/downloads/*` routes, receives the asset with its download headers, and can
//! resume it with `Range`. They also hold the deployment's config answers, so a
//! Space subdomain reports the same distribution the Console does.

use super::*;

use neha::client_downloads::{ClientDownloadPlatform, ClientDownloadSource};
use neha::config::ConfigError;
use neha_host::client_downloads::ClientDownloads;

use neha::client_downloads::ClientDownloadsPlan;

/// Writes one version-stamped asset into a directory and returns the directory's
/// distribution.
fn distribution_with(directory: &std::path::Path, files: &[(&str, &[u8])]) -> ClientDownloads {
    for (name, bytes) in files {
        std::fs::write(directory.join(name), bytes).expect("an asset");
    }
    ClientDownloads::from_plan(ClientDownloadsPlan::Hosted {
        dir: directory.to_path_buf(),
    })
}

/// Starts one Hosted SingleOrigin deployment that serves the given installers.
async fn fixture_with_downloads(files: &[(&str, &[u8])]) -> (Fixture, tempfile::TempDir) {
    let downloads = tempfile::tempdir().expect("a downloads directory");
    let distribution = distribution_with(downloads.path(), files);
    let fixture = Fixture::builder()
        .single_space()
        .client_downloads(distribution)
        .start()
        .await;
    (fixture, downloads)
}

/// A Hosted Multi-Space deployment whose root domain distributes the given
/// installers.
async fn multi_space_fixture_with_downloads(
    files: &[(&str, &[u8])],
) -> (Fixture, tempfile::TempDir) {
    let downloads = tempfile::tempdir().expect("a downloads directory");
    let distribution = distribution_with(downloads.path(), files);
    let fixture = Fixture::builder()
        .client_downloads(distribution)
        .start()
        .await;
    (fixture, downloads)
}

#[tokio::test]
async fn a_phone_downloads_the_apk_without_a_session_and_can_resume_it() {
    let (fixture, _downloads) = fixture_with_downloads(&[(
        "Neha-2026.12.1-release.apk",
        b"apk-first-bytes-apk-last-bytes",
    )])
    .await;

    // No cookie: a phone that scanned the QR code has no Session yet.
    let response = fixture
        .get("/downloads/Neha-2026.12.1-release.apk", DOMAIN, None)
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(
        headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/vnd.android.package-archive")
    );
    assert_eq!(
        headers
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok()),
        Some("attachment; filename=\"Neha-2026.12.1-release.apk\"")
    );
    assert_eq!(
        headers
            .get(reqwest::header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(
        headers
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|value| value.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        headers
            .get(reqwest::header::STRICT_TRANSPORT_SECURITY)
            .and_then(|value| value.to_str().ok()),
        Some("max-age=31536000; includeSubDomains"),
        "a deployment served over HTTPS pins it"
    );
    let etag = headers
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .expect("an entity tag")
        .to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
    let body = response.bytes().await.expect("the body");
    assert_eq!(body.as_ref(), b"apk-first-bytes-apk-last-bytes");

    // A resumed download answers the exact span and still names the total.
    let resumed = fixture
        .client
        .get(format!(
            "{}/downloads/Neha-2026.12.1-release.apk",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::RANGE, "bytes=4-8")
        .send()
        .await
        .expect("a range response");
    assert_eq!(resumed.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resumed
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok()),
        Some("bytes 4-8/30")
    );
    assert_eq!(
        resumed
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some("5")
    );
    assert_eq!(resumed.bytes().await.expect("the span"), &b"first"[..]);

    // An unreachable range is refused with the representation length.
    let unsatisfiable = fixture
        .client
        .get(format!(
            "{}/downloads/Neha-2026.12.1-release.apk",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::RANGE, "bytes=1000-")
        .send()
        .await
        .expect("a 416 response");
    assert_eq!(
        unsatisfiable.status(),
        reqwest::StatusCode::RANGE_NOT_SATISFIABLE
    );
    assert_eq!(
        unsatisfiable
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok()),
        Some("bytes */30")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_swapped_for_a_symlink_is_not_served_through_the_route() {
    let (fixture, downloads) =
        fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"inside-the-directory")]).await;
    let asset = downloads.path().join("Neha-2026.12.1-release.apk");

    // Warm the snapshot without serving the file, so the directory's mtime is
    // captured before the swap. A first read here would let the mtime check -
    // not the open - be the thing that refuses, which would test the wrong
    // layer.
    let head = fixture
        .client
        .head(format!(
            "{}/downloads/Neha-2026.12.1-release.apk",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .send()
        .await
        .expect("a warm response");
    assert_eq!(head.status(), reqwest::StatusCode::OK);

    // Replace the file with a symlink outside the directory and restore the
    // directory's own mtime, so the snapshot stays valid and the request
    // reaches the open. The open is the only guard left.
    let outside = tempfile::tempdir().expect("an outside directory");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, b"outside-the-directory").expect("the outside file");
    let directory_mtime = std::fs::metadata(downloads.path())
        .and_then(|meta| meta.modified())
        .expect("the directory mtime");
    std::fs::remove_file(&asset).expect("remove the served file");
    std::os::unix::fs::symlink(&secret, &asset).expect("swap in a symlink");
    let file = std::fs::File::open(downloads.path()).expect("the directory");
    file.set_modified(directory_mtime)
        .expect("restore the directory mtime");

    let response = fixture
        .get("/downloads/Neha-2026.12.1-release.apk", DOMAIN, None)
        .await;
    assert_eq!(
        response.status(),
        reqwest::StatusCode::NOT_FOUND,
        "a file replaced by a symlink must not be followed, even inside a live snapshot"
    );
    let body = response.text().await.unwrap_or_default();
    assert!(
        !body.contains("outside-the-directory"),
        "the outside bytes must never reach the client: {body}"
    );
}

#[tokio::test]
async fn a_head_request_answers_the_headers_without_a_body() {
    let (fixture, _downloads) = fixture_with_downloads(&[(
        "Neha-2026.12.1-release.apk",
        b"apk-first-bytes-apk-last-bytes",
    )])
    .await;
    let response = fixture
        .client
        .head(format!(
            "{}/downloads/Neha-2026.12.1-release.apk",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .send()
        .await
        .expect("a head response");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some("30")
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok()),
        Some("attachment; filename=\"Neha-2026.12.1-release.apk\"")
    );
    assert!(response.bytes().await.expect("no body").is_empty());
}

#[tokio::test]
async fn the_short_android_route_redirects_to_the_newest_asset() {
    let (fixture, _downloads) = fixture_with_downloads(&[
        ("Neha-2026.12.1-release.apk", b"older"),
        ("Neha-2026.12.2-release.apk", b"newer"),
    ])
    .await;

    let response = fixture.get("/downloads/android", DOMAIN, None).await;
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/downloads/Neha-2026.12.2-release.apk")
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "a moved short route must never be cached"
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::STRICT_TRANSPORT_SECURITY)
            .and_then(|value| value.to_str().ok()),
        Some("max-age=31536000; includeSubDomains"),
        "a short route served over HTTPS pins its host like the asset it leads to"
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::VARY)
            .and_then(|value| value.to_str().ok()),
        Some("User-Agent"),
        "a short route varies on User-Agent for WeChat's landing page without Accept-Encoding variance"
    );

    // A slot the directory does not hold is a plain miss.
    let missing = fixture.get("/downloads/windows-x64", DOMAIN, None).await;
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_short_route_serves_a_wechat_landing_page_with_strict_headers_and_head_parity() {
    let (fixture, _downloads) = fixture_with_downloads(&[
        ("Neha-2026.12.2-release.apk", b"apk-bytes"),
        ("Neha-2026.12.2-mac-arm64.dmg", b"dmg-bytes"),
    ])
    .await;

    let android_wechat =
        "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 MicroMessenger/8.0.49";
    let ios_wechat = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Mobile/15E148 MicroMessenger/8.0.49";
    let desktop_wechat =
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 MicroMessenger/3.8.5";

    // Android WeChat in Simplified Chinese receives the 200 HTML landing page.
    let zh_get = fixture
        .client
        .get(format!("{}/downloads/android", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::USER_AGENT, android_wechat)
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
        .send()
        .await
        .expect("a WeChat GET response");
    assert_eq!(zh_get.status(), reqwest::StatusCode::OK);
    let get_headers = zh_get.headers().clone();
    let get_body = zh_get.text().await.expect("HTML body");
    assert_eq!(
        get_headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some(get_body.len().to_string().as_str())
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::VARY)
            .and_then(|value| value.to_str().ok()),
        Some("User-Agent, Accept-Language")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::X_FRAME_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::REFERRER_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some("no-referrer")
    );
    assert_eq!(
        get_headers
            .get("x-robots-tag")
            .and_then(|value| value.to_str().ok()),
        Some("noindex, nofollow, noarchive")
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::CONTENT_SECURITY_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some(
            "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        )
    );
    assert_eq!(
        get_headers
            .get(reqwest::header::STRICT_TRANSPORT_SECURITY)
            .and_then(|value| value.to_str().ok()),
        Some("max-age=31536000; includeSubDomains")
    );
    assert!(get_body.contains(r#"<html lang="zh-CN">"#));
    assert!(get_body.contains("在浏览器中打开"));
    assert!(get_body.contains("Neha-2026.12.2-release.apk"));
    assert!(!get_body.contains("<script"));

    // HEAD mirrors GET status and representation metadata with an empty body.
    let zh_head = fixture
        .client
        .head(format!("{}/downloads/android", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::USER_AGENT, android_wechat)
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
        .send()
        .await
        .expect("a WeChat HEAD response");
    assert_eq!(zh_head.status(), reqwest::StatusCode::OK);
    assert_eq!(
        zh_head
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some(get_body.len().to_string().as_str())
    );
    assert_eq!(
        zh_head
            .headers()
            .get(reqwest::header::CONTENT_SECURITY_POLICY),
        get_headers.get(reqwest::header::CONTENT_SECURITY_POLICY)
    );
    assert!(zh_head.bytes().await.expect("empty HEAD body").is_empty());

    // iPhone WeChat receives Safari Home Screen instructions that lead users
    // off `/downloads/android` to `/` first (with no top-right arrow pointing
    // at `···` on the download URL itself, which would trigger an `.apk` 302 in Safari).
    let ios_en = fixture
        .client
        .get(format!("{}/downloads/android", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::USER_AGENT, ios_wechat)
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .send()
        .await
        .expect("an iOS WeChat response");
    assert_eq!(ios_en.status(), reqwest::StatusCode::OK);
    let ios_body = ios_en.text().await.expect("iOS HTML");
    assert!(ios_body.contains(r#"<html lang="en">"#));
    assert!(ios_body.contains("leave this download link first"));
    assert!(ios_body.contains("Open in Safari"));
    assert!(ios_body.contains(r#"href="/""#));
    assert!(!ios_body.contains(r#"class="pointer""#));

    // Desktop WeChat receives default-browser instructions.
    let desktop_en = fixture
        .client
        .get(format!("{}/downloads/macos-arm64", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::USER_AGENT, desktop_wechat)
        .send()
        .await
        .expect("a desktop WeChat response");
    assert_eq!(desktop_en.status(), reqwest::StatusCode::OK);
    let desktop_body = desktop_en.text().await.expect("desktop HTML");
    assert!(desktop_body.contains("Open in Default Browser"));
    assert!(desktop_body.contains("Neha-2026.12.2-mac-arm64.dmg"));

    // The exact versioned filename stays a pure binary download even for WeChat.
    let exact = fixture
        .client
        .get(format!(
            "{}/downloads/Neha-2026.12.2-release.apk",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::USER_AGENT, android_wechat)
        .send()
        .await
        .expect("an exact asset response");
    assert_eq!(exact.status(), reqwest::StatusCode::OK);
    assert_eq!(
        exact
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/vnd.android.package-archive")
    );
    assert_eq!(
        exact.bytes().await.expect("apk bytes").as_ref(),
        b"apk-bytes"
    );
}

#[tokio::test]
async fn ios_wechat_on_multi_space_links_to_console_instead_of_root() {
    let (fixture, _downloads) =
        multi_space_fixture_with_downloads(&[("Neha-2026.12.2-release.apk", b"apk-bytes")]).await;
    let ios_wechat = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49";

    for (accept_language, expected_lang) in [
        ("en-US,en;q=0.9", r#"<html lang="en">"#),
        ("zh-CN,zh;q=0.9", r#"<html lang="zh-CN">"#),
    ] {
        let response = fixture
            .client
            .get(format!("{}/downloads/android", fixture.base))
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::USER_AGENT, ios_wechat)
            .header(reqwest::header::ACCEPT_LANGUAGE, accept_language)
            .send()
            .await
            .expect("an iOS WeChat multi-Space response");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body = response.text().await.expect("iOS WeChat HTML");
        assert!(body.contains(expected_lang));
        assert!(
            body.contains(r#"href="/console""#),
            "multi-Space iOS WeChat landing page must link to /console: {body}"
        );
        assert!(
            !body.contains(r#"href="/""#),
            "multi-Space iOS WeChat landing page must not link to bare /: {body}"
        );
    }
}

#[tokio::test]
async fn the_bare_prefix_is_not_found_with_or_without_its_trailing_slash() {
    let (fixture, _downloads) =
        fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"apk")]).await;
    // The wildcard under the prefix does not match `/downloads/`, which would
    // otherwise fall through to the browser shell and answer `200`.
    for path in ["/downloads", "/downloads/"] {
        let response = fixture.get(path, DOMAIN, None).await;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        assert_eq!(
            status,
            reqwest::StatusCode::NOT_FOUND,
            "{path} must not serve the browser shell, but answered {status} with {body:.120}"
        );
        let head = fixture
            .client
            .head(format!("{}{path}", fixture.base))
            .header(reqwest::header::HOST, DOMAIN)
            .send()
            .await
            .expect("a head response");
        assert_eq!(head.status(), reqwest::StatusCode::NOT_FOUND, "HEAD {path}");
    }
}

#[tokio::test]
async fn a_path_traversal_or_unlisted_file_is_not_found() {
    let (fixture, _downloads) =
        fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"apk")]).await;
    // A literal `..` segment is resolved by the HTTP client before the request
    // goes on the wire, so the attempts that matter are the encoded ones.
    for path in [
        "/downloads/%2e%2e%2fetc%2fpasswd",
        "/downloads//etc/passwd",
        "/downloads/manifest.json",
        "/downloads/Neha-2026.12.1-release.apk.part",
        "/downloads/..%5cetc%5cpasswd",
    ] {
        let response = fixture.get(path, DOMAIN, None).await;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        assert_eq!(
            status,
            reqwest::StatusCode::NOT_FOUND,
            "{path} must not be served, but answered {status} with {body:.120}"
        );
    }
}

#[tokio::test]
async fn the_control_plane_config_names_the_hosted_assets_and_no_github_link() {
    let (fixture, _downloads) =
        fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"apk")]).await;
    let response = fixture.get("/api/host/config", DOMAIN, None).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let config: serde_json::Value = response.json().await.expect("the config");
    let downloads = &config["client_downloads"];
    assert_eq!(downloads["source"], "hosted");
    assert_eq!(downloads["version"], "2026.12.1");
    assert_eq!(
        downloads["android_apk"],
        format!("{ORIGIN}/downloads/Neha-2026.12.1-release.apk")
    );
    assert!(
        downloads.get("releases_url").is_none(),
        "an air-gapped directory leaks no GitHub link"
    );
    assert!(
        downloads.get("macos_arm64").is_none(),
        "a slot the directory does not hold offers no link"
    );
    assert_eq!(
        config["client_downloads_disabled"],
        serde_json::Value::Null,
        "an enabled distribution never claims to be disabled"
    );
    assert!(
        !config.to_string().contains("github.com"),
        "no external link leaks into the config"
    );
}

#[tokio::test]
async fn a_subdomain_space_bootstrap_reports_the_same_distribution() {
    let (fixture, _downloads) =
        multi_space_fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"apk")]).await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Team").await;
    let space_host = format!(
        "{}.{DOMAIN}",
        space["address"].as_str().expect("a Space address")
    );
    // The Subdomain Space page reads this route and never /api/host/config, so
    // it must carry the whole distribution on its own.
    let response = fixture.get("/api/space/bootstrap", &space_host, None).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let bootstrap: serde_json::Value = response.json().await.expect("the bootstrap");
    assert_eq!(
        bootstrap["client_downloads"]["android_apk"],
        format!("{ORIGIN}/downloads/Neha-2026.12.1-release.apk")
    );
    assert_eq!(bootstrap["client_downloads"]["version"], "2026.12.1");
    assert!(
        bootstrap["client_downloads"]["releases_url"].is_null(),
        "an air-gapped Space page leaks no GitHub link"
    );
    assert!(
        bootstrap["client_downloads_disabled"].is_null(),
        "an enabled distribution never claims to be disabled"
    );
}

#[tokio::test]
async fn a_subdomain_space_bootstrap_obeys_the_off_switch() {
    let fixture = Fixture::builder()
        .client_downloads(ClientDownloads::from_plan(ClientDownloadsPlan::Off))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Team").await;
    let space_host = format!(
        "{}.{DOMAIN}",
        space["address"].as_str().expect("a Space address")
    );
    let response = fixture.get("/api/space/bootstrap", &space_host, None).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let bootstrap: serde_json::Value = response.json().await.expect("the bootstrap");
    assert!(
        bootstrap["client_downloads"].is_null(),
        "the off switch reaches a Subdomain Space page too"
    );
    assert_eq!(bootstrap["client_downloads_disabled"], true);
}

#[tokio::test]
async fn an_off_distribution_hides_every_native_download_in_the_config() {
    let fixture = Fixture::builder()
        .single_space()
        .client_downloads(ClientDownloads::from_plan(ClientDownloadsPlan::Off))
        .start()
        .await;
    let response = fixture.get("/api/host/config", DOMAIN, None).await;
    let config: serde_json::Value = response.json().await.expect("the config");
    assert!(
        config["client_downloads"].is_null(),
        "the off mode sends no distribution"
    );
    assert_eq!(config["client_downloads_disabled"], true);
    let download = fixture
        .get("/downloads/Neha-2026.12.1-release.apk", DOMAIN, None)
        .await;
    assert_eq!(
        download.status(),
        reqwest::StatusCode::NOT_FOUND,
        "an off deployment serves no file even when one is on disk"
    );
}

#[tokio::test]
async fn the_admin_system_view_names_the_distribution_without_a_host_path() {
    let (fixture, downloads) =
        fixture_with_downloads(&[("Neha-2026.12.1-release.apk", b"apk")]).await;
    // The fixture is a Hosted Standalone deployment, whose first Account names
    // an email; the Console reads the same admin route.
    let setup_url = fixture
        ._running
        .setup_url()
        .expect("an uninitialized deployment offers a setup URL");
    let token = reqwest::Url::parse(setup_url)
        .expect("a setup URL")
        .fragment()
        .expect("the one-time token in the setup URL")
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "owner@example.com",
                "display_name": "Operator",
                "password": "correct horse battery staple",
            }),
        )
        .await;
    assert_eq!(
        setup.status(),
        reqwest::StatusCode::OK,
        "{:?}",
        setup.text().await
    );
    let operator = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .into_iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next())
        .find(|cookie| cookie.starts_with("__Host-neha_host=") || cookie.starts_with("neha_host="))
        .expect("the Operator Session cookie")
        .to_owned();
    let response = fixture
        .get("/api/host/admin/system", DOMAIN, Some(&operator))
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let system: serde_json::Value = response.json().await.expect("the system view");
    let status = &system["client_downloads"];
    assert_eq!(status["source"], "hosted");
    assert_eq!(status["disabled"], false);
    assert_eq!(status["version"], "2026.12.1");
    assert_eq!(status["platforms"], serde_json::json!(["android"]));
    assert!(
        !system
            .to_string()
            .contains(&downloads.path().display().to_string()),
        "the Console never learns where the host keeps the files"
    );
}

#[test]
fn a_distribution_plan_is_never_built_from_a_directory_on_a_cluster() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let env = neha::client_downloads::ClientDownloadsEnv {
        dir: Some(directory.path().display().to_string()),
        ..neha::client_downloads::ClientDownloadsEnv::default()
    };
    let error = neha::client_downloads::resolve_plan(
        &env,
        neha::client_downloads::ClientDownloadsFacts {
            cluster: true,
            official_version: None,
        },
    )
    .expect_err("a Cluster deployment owns no local volumes");
    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
}

#[test]
fn a_distribution_platform_slot_names_its_media_type() {
    assert_eq!(
        ClientDownloadPlatform::MacosArm64.content_type(),
        "application/octet-stream"
    );
    assert_eq!(
        ClientDownloadPlatform::MacosX64.content_type(),
        "application/octet-stream"
    );
    assert_eq!(
        ClientDownloadPlatform::WindowsX64.content_type(),
        "application/octet-stream"
    );
    assert_eq!(
        ClientDownloadPlatform::Android.content_type(),
        "application/vnd.android.package-archive"
    );
}

#[test]
fn the_source_label_matches_the_resolved_plan() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let hosted = distribution_with(directory.path(), &[]);
    assert_eq!(hosted.status().source, ClientDownloadSource::Hosted);
    let official = ClientDownloads::from_plan(ClientDownloadsPlan::Official {
        version: Some("2026.12.1".to_owned()),
    });
    assert_eq!(official.status().source, ClientDownloadSource::Official);
    assert_eq!(
        ClientDownloads::default().status().source,
        ClientDownloadSource::Official
    );
}
