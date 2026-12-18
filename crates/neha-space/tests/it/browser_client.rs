//! The Space serves a browser client on a per-Space hostname and admits it with a cookie.

use neha_space::{Home, Running, start_with_ui};
use serde_json::json;

fn browser_authority(running: &Running) -> String {
    format!("{}:{}", running.browser_host, running.addr.port())
}

fn browser_get(running: &Running, path: &str) -> reqwest::RequestBuilder {
    crate::server::http_client()
        .clone()
        .get(format!("{}{path}", running.url()))
        .header("host", browser_authority(running))
}

fn fresh_ui(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
    ui
}

#[tokio::test(flavor = "multi_thread")]
async fn the_space_serves_the_browser_client() {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).unwrap();
    std::fs::write(
        ui.join("index.html"),
        "<!doctype html><title>Neha</title><div id=\"root\"></div>",
    )
    .unwrap();
    std::fs::write(ui.join("assets/app.js"), "console.log('neha')").unwrap();
    let home = Home::open(dir.path().join("home")).unwrap();
    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();

    let root = browser_get(&running, "/").send().await.unwrap();
    assert_eq!(root.status(), reqwest::StatusCode::OK);
    assert!(
        root.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(root.text().await.unwrap().contains("<title>Neha"));

    let invite = browser_get(&running, "/invite").send().await.unwrap();
    assert_eq!(invite.status(), reqwest::StatusCode::OK);
    assert!(invite.text().await.unwrap().contains("<title>Neha"));

    let asset = browser_get(&running, "/assets/app.js")
        .send()
        .await
        .unwrap();
    assert_eq!(asset.status(), reqwest::StatusCode::OK);
    assert!(asset.text().await.unwrap().contains("console.log"));

    let shared_alias = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("{}/", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        shared_alias.status(),
        reqwest::StatusCode::TEMPORARY_REDIRECT
    );
    assert_eq!(
        shared_alias.headers()["location"],
        format!("{}/", running.browser_url())
    );

    // A device link's code rides through the redirect to the page.
    let device_link = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("{}/device?code=ABCD-EFGH", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        device_link.headers()["location"],
        format!("{}/device?code=ABCD-EFGH", running.browser_url())
    );

    running.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_symlink_out_of_the_client_directory_is_not_served() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let ui = fresh_ui(&dir);
    let secret = dir.path().join("outside.txt");
    std::fs::write(&secret, "do not serve").unwrap();
    symlink(&secret, ui.join("leak.txt")).unwrap();
    let home = Home::open(dir.path().join("home")).unwrap();
    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();

    let response = browser_get(&running, "/leak.txt").send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_guard_covers_served_pages() {
    let dir = tempfile::tempdir().unwrap();
    let ui = fresh_ui(&dir);
    let home = Home::open(dir.path().join("home")).unwrap();
    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();

    let response = crate::server::http_client()
        .clone()
        .get(format!("{}/", running.url()))
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relative_home_paths_are_isolated_by_canonical_identity() {
    let original = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();

    let mut hosts = Vec::new();
    for cwd in [&first, &second] {
        std::env::set_current_dir(cwd).unwrap();
        let home = Home::open("space").unwrap();
        let running = start_with_ui(home, 0, None).await.unwrap();
        hosts.push(running.browser_host.clone());
        running.shutdown().await;
    }
    std::env::set_current_dir(original).unwrap();
    assert_ne!(hosts[0], hosts[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_spaces_use_different_browser_hosts() {
    let mut hosts = Vec::new();
    for _ in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        let ui = fresh_ui(&dir);
        let home = Home::open(dir.path().join("home")).unwrap();
        let running = start_with_ui(home, 0, Some(ui)).await.unwrap();
        hosts.push(running.browser_host.clone());
        running.shutdown().await;
    }
    assert_ne!(hosts[0], hosts[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_directory_that_contains_the_home_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("space");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><title>Neha</title>",
    )
    .unwrap();
    let opened = Home::open(home).unwrap();
    let result = start_with_ui(opened, 0, Some(dir.path().to_path_buf())).await;
    assert!(matches!(
        result,
        Err(neha_space::ServerError::UiOverlapsHome(_))
    ));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_point_outside_the_client_directory_is_rejected() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    let outside = dir.path().join("outside.html");
    std::fs::write(&outside, "<!doctype html><title>Outside</title>").unwrap();
    symlink(&outside, ui.join("index.html")).unwrap();
    let home = Home::open(dir.path().join("home")).unwrap();
    let result = start_with_ui(home, 0, Some(ui)).await;
    assert!(matches!(result, Err(neha_space::ServerError::Ui(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_client_entry_point_is_a_start_error() {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("empty-ui");
    std::fs::create_dir_all(&ui).unwrap();
    let home = Home::open(dir.path().join("home")).unwrap();
    let result = start_with_ui(home, 0, Some(ui)).await;
    assert!(matches!(result, Err(neha_space::ServerError::Ui(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_api_path_does_not_fall_back_to_the_client() {
    let dir = tempfile::tempdir().unwrap();
    let ui = fresh_ui(&dir);
    let home = Home::open(dir.path().join("home")).unwrap();
    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();

    for path in ["/api", "/api/", "/api/not-a-route"] {
        let response = reqwest::get(format!("{}{path}", running.url()))
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["code"], "not_found");
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_local_auth_routes_are_absent() {
    let dir = tempfile::tempdir().unwrap();
    let ui = fresh_ui(&dir);
    let home = Home::open(dir.path().join("home")).unwrap();
    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();
    neha_space::test_support::server::sign_in(&running, "Ada").await;

    for path in [
        "/api/join",
        "/api/login",
        "/api/passkey",
        "/api/passkey/register/start",
        "/api/passkey/login/start",
        "/api/devices/login",
        "/api/devices/login/device",
    ] {
        let response = crate::server::http_client()
            .clone()
            .post(format!("{}{path}", running.url()))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
    }
    running.shutdown().await;
}
