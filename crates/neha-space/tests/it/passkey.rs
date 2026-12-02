//! Passkey ceremonies, as the browser reaches them.

use neha_space::server::start_with_ui_public;
use serde_json::{Value, json};

use crate::server::test_home;

/// Starts a Space that answers on the HTTPS origin a browser needs.
async fn public_space() -> (tempfile::TempDir, crate::Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let ui = tempfile::tempdir().unwrap();
    std::fs::write(ui.path().join("index.html"), "<!doctype html>").unwrap();
    std::fs::create_dir(ui.path().join("assets")).unwrap();
    std::fs::write(ui.path().join("assets/app-abc.js"), "console.log(1)").unwrap();
    std::fs::write(
        ui.path().join("sw.js"),
        "self.addEventListener('fetch', () => {})",
    )
    .unwrap();
    std::fs::write(ui.path().join("manifest.webmanifest"), "{}").unwrap();
    std::fs::create_dir(ui.path().join("icons")).unwrap();
    std::fs::write(ui.path().join("icons/icon-192.png"), b"png").unwrap();
    let running = start_with_ui_public(
        test_home(dir.path()),
        0,
        Some(ui.path().to_path_buf()),
        Some("https://chat.example.org".to_owned()),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");

    (dir, running, invite)
}

/// Joins the Space from the public origin and returns the session cookie.
async fn join_from_public(running: &crate::Running, invite: &str) -> String {
    let secret = invite.split_once('#').unwrap().1;
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .post(format!("{}/api/join", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(
            &json!({"secret": secret, "display_name": "Ada", "password": "correct horse battery"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    response
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .expect("the join sets a session cookie")
        .to_owned()
}

fn public_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_offers_its_passkeys_only_on_a_public_https_origin() {
    // A Space on a bare address performs no ceremony, and says so.
    let (_dir, running, invite) = crate::server::running().await;
    let joined = crate::server::join(&running, &invite, "Ada", "correct horse battery").await;
    let _ = joined;
    let started = reqwest::Client::new()
        .post(format!("{}/api/passkey/register/start", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), reqwest::StatusCode::UNAUTHORIZED);
    running.shutdown().await;

    // The same endpoints on a public origin answer, and the options name the
    // origin's host as the relying party.
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let listed = client
        .get(format!("{}/api/passkey", running.url()))
        .header("host", "chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), reqwest::StatusCode::OK);
    assert_eq!(listed.json::<Value>().await.unwrap(), json!([]));

    let started = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", "chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), reqwest::StatusCode::OK);
    let body: Value = started.json().await.unwrap();
    assert!(body["challenge"].is_string(), "{body}");
    assert_eq!(
        body["options"]["publicKey"]["rp"]["id"], "chat.example.org",
        "{body}"
    );
    assert_eq!(
        body["options"]["publicKey"]["authenticatorSelection"]["userVerification"], "required",
        "a passkey signs in on its own only with user verification"
    );

    // A challenge nobody issued admits nothing, and the answer says why.
    let refused = client
        .post(format!("{}/api/passkey/register/finish", running.url()))
        .header("host", "chat.example.org")
        .header("cookie", &cookie)
        .json(&json!({
            "challenge": "not-a-challenge",
            "credential": {
                "id": "AAAA",
                "rawId": "AAAA",
                "type": "public-key",
                "response": {"clientDataJSON": "AAAA", "attestationObject": "AAAA", "transports": []},
                "clientExtensionResults": {},
            },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::UNAUTHORIZED);
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["code"], "challenge_expired", "{body}");

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passkey_ceremony_settles_once() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let started: Value = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", "chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let challenge = started["challenge"].as_str().unwrap().to_owned();
    // An answer that does not verify settles the challenge all the same.
    let answer = |credential: Value| {
        let client = client.clone();
        let url = running.url().to_owned();
        let cookie = cookie.clone();
        let challenge = challenge.clone();
        async move {
            client
                .post(format!("{url}/api/passkey/register/finish"))
                .header("host", "chat.example.org")
                .header("cookie", &cookie)
                .json(&json!({"challenge": challenge, "credential": credential}))
                .send()
                .await
                .unwrap()
        }
    };
    let credential = json!({
        "id": "AAAA",
        "rawId": "AAAA",
        "type": "public-key",
        "response": {"clientDataJSON": "AAAA", "attestationObject": "AAAA", "transports": []},
        "clientExtensionResults": {},
    });
    let first = answer(credential.clone()).await;
    assert_eq!(first.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(first.json::<Value>().await.unwrap()["code"], "unauthorized");
    let second = answer(credential).await;
    assert_eq!(second.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        second.json::<Value>().await.unwrap()["code"],
        "challenge_expired",
        "a settled challenge takes no second answer"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passkey_sign_in_for_an_unknown_name_is_refused() {
    let (_dir, running, _invite) = public_space().await;
    let refused = public_client()
        .post(format!("{}/api/passkey/login/start", running.url()))
        .header("host", "chat.example.org")
        .json(&json!({"displayName": "Nobody"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.json::<Value>().await.unwrap()["code"],
        "unauthorized"
    );

    running.shutdown().await;
}
