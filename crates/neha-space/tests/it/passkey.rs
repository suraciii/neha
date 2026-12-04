//! Passkey ceremonies, as the browser reaches them.

use base64::Engine as _;
use neha_space::server::start_with_ui_public;
use serde_json::{Value, json};
use webauthn_authenticator_rs::AuthenticatorBackend;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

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
async fn a_local_space_runs_a_ceremony_on_its_browser_origin() {
    // A Space with no public origin answers on `<home>.localhost`, which a
    // browser treats as secure: the ceremony runs on that origin and its
    // host is the relying party.
    let dir = tempfile::tempdir().unwrap();
    let running = crate::start(test_home(dir.path()), 0).await.unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let origin = running.browser_url();
    let host = origin
        .strip_prefix("http://")
        .expect("a Local Space serves over http")
        .to_owned();
    let client = public_client();
    let secret = invite.split_once('#').unwrap().1;
    let joined = client
        .post(format!("{}/api/join", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .json(
            &json!({"secret": secret, "display_name": "Ada", "password": "correct horse battery"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(joined.status(), reqwest::StatusCode::OK);
    let cookie = joined
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .expect("the join sets a session cookie")
        .to_owned();
    let started = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), reqwest::StatusCode::OK);
    let body: Value = started.json().await.unwrap();
    let challenge = body["challenge"].as_str().unwrap().to_owned();
    let expected = host.split(':').next().unwrap();
    assert_eq!(
        body["options"]["publicKey"]["rp"]["id"], expected,
        "the relying party is the browser host's name"
    );
    // The ceremony completes on that origin: the browser performs it there,
    // not on the address the proxy forwards to.
    let options: CreationChallengeResponse =
        serde_json::from_value(body["options"].clone()).unwrap();
    let mut authenticator = SoftPasskey::new(true);
    let credential = authenticator
        .perform_register(Url::parse(&origin).unwrap(), options.public_key, 60_000)
        .expect("the software authenticator makes a credential");
    let finished = client
        .post(format!("{}/api/passkey/register/finish", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &cookie)
        .json(&json!({"challenge": challenge, "credential": credential}))
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    let listed: Value = client
        .get(format!("{}/api/passkey", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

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
        .header("origin", "https://chat.example.org")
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
                .header("origin", "https://chat.example.org")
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
        .header("origin", "https://chat.example.org")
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

/// The origin a browser performs these ceremonies on: the Space's public one.
fn ceremony_origin() -> Url {
    Url::parse("https://chat.example.org").unwrap()
}

/// Answers a registration the Space started with a software authenticator.
async fn register(
    client: &reqwest::Client,
    running: &crate::Running,
    cookie: &str,
    authenticator: &mut SoftPasskey,
) -> Value {
    register_with_name(client, running, cookie, authenticator, None).await
}

/// Answers a registration with an optional name, as a new client sends it.
async fn register_with_name(
    client: &reqwest::Client,
    running: &crate::Running,
    cookie: &str,
    authenticator: &mut SoftPasskey,
    name: Option<&str>,
) -> Value {
    let started: Value = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let challenge = started["challenge"].as_str().unwrap().to_owned();
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).unwrap();
    let credential = authenticator
        .perform_register(ceremony_origin(), options.public_key, 60_000)
        .expect("the software authenticator makes a credential");
    let mut request = json!({"challenge": challenge, "credential": credential});
    if let Some(name) = name {
        request["name"] = json!(name);
    }
    let finished = client
        .post(format!("{}/api/passkey/register/finish", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", cookie)
        .json(&request)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);
    finished.json().await.unwrap()
}

/// Lists the passkeys as the signed-in browser sees them.
async fn listed_passkeys(
    client: &reqwest::Client,
    running: &crate::Running,
    cookie: &str,
) -> Value {
    client
        .get(format!("{}/api/passkey", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// Answers a sign-in the Space started with a software authenticator.
async fn sign_in(
    client: &reqwest::Client,
    running: &crate::Running,
    name: &str,
    authenticator: &mut SoftPasskey,
) -> (reqwest::StatusCode, Option<String>, String) {
    let started = client
        .post(format!("{}/api/passkey/login/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"displayName": name}))
        .send()
        .await
        .unwrap();
    let status = started.status();
    let body: Value = started.json().await.unwrap();
    if status != reqwest::StatusCode::OK {
        return (status, None, body.to_string());
    }
    let challenge = body["challenge"].as_str().unwrap().to_owned();
    let options: RequestChallengeResponse =
        serde_json::from_value(body["options"].clone()).unwrap();
    let assertion = authenticator
        .perform_auth(ceremony_origin(), options.public_key, 60_000)
        .expect("the software authenticator signs");
    let finished = client
        .post(format!("{}/api/passkey/login/finish", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({
            "displayName": name,
            "challenge": challenge,
            "credential": assertion,
        }))
        .send()
        .await
        .unwrap();
    let status = finished.status();
    let cookie = finished
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned);

    (status, cookie, String::new())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passkey_signs_in_and_can_be_removed() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    // A software authenticator that reports user verification, as a phone or a
    // security key with a PIN does.
    let mut authenticator = SoftPasskey::new(true);

    let stored = register(&client, &running, &cookie, &mut authenticator).await;
    assert_eq!(stored["name"], Value::Null, "an older client gives no name");
    assert_eq!(stored["currentSession"], false);
    assert_eq!(stored["sessionCount"], 0);
    let stored_id = stored["id"].as_str().unwrap().to_owned();
    let listed: Value = client
        .get(format!("{}/api/passkey", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // Signing out leaves no session, and the assertion makes one.
    client
        .post(format!("{}/api/logout", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .json(&json!({"all": false}))
        .send()
        .await
        .unwrap();
    let (status, signed_in, refusal) = sign_in(&client, &running, "Ada", &mut authenticator).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{refusal}");
    let signed_in = signed_in.expect("a passkey sign-in sets a session cookie");
    let me: Value = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &signed_in)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["display_name"], "Ada");

    // A second client signs in with the password, and removes the credential
    // the first one used.
    let password: reqwest::Response = client
        .post(format!("{}/api/login", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(password.status(), reqwest::StatusCode::OK);
    let other = password
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .expect("a password sign-in sets a session cookie")
        .to_owned();
    let removed = client
        .delete(format!("{}/api/passkey/{stored_id}", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &other)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::NO_CONTENT);
    // The session the passkey made ended with it; the password one stays.
    let ended = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &signed_in)
        .send()
        .await
        .unwrap();
    assert_eq!(ended.status(), reqwest::StatusCode::UNAUTHORIZED);
    let stayed = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &other)
        .send()
        .await
        .unwrap();
    assert_eq!(stayed.status(), reqwest::StatusCode::OK);
    let (status, _, _) = sign_in(&client, &running, "Ada", &mut authenticator).await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    let password = client
        .post(format!("{}/api/login", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(password.status(), reqwest::StatusCode::OK);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passkey_names_and_session_counts_follow_the_signed_in_device() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let mut named_authenticator = SoftPasskey::new(true);
    let mut unnamed_authenticator = SoftPasskey::new(true);
    let named = register_with_name(
        &client,
        &running,
        &cookie,
        &mut named_authenticator,
        Some("  Phone  "),
    )
    .await;
    let named_id = named["id"].as_str().unwrap().to_owned();
    assert_eq!(named["name"], "Phone");
    assert_eq!(named["currentSession"], false);
    assert_eq!(named["sessionCount"], 0);
    // The established request shape still works: omitting the name stores no
    // name rather than inventing a default.
    let unnamed = register(&client, &running, &cookie, &mut unnamed_authenticator).await;
    assert_eq!(unnamed["name"], Value::Null);
    assert_eq!(unnamed["currentSession"], false);
    assert_eq!(unnamed["sessionCount"], 0);

    let listed = listed_passkeys(&client, &running, &cookie).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|view| { view["currentSession"] == false && view["sessionCount"] == 0 }),
        "the password session belongs to no passkey: {listed}"
    );

    let patch = |id: &str, name: &str| {
        let client = client.clone();
        let running = &running;
        let cookie = &cookie;
        let id = id.to_owned();
        let name = name.to_owned();
        async move {
            client
                .patch(format!("{}/api/passkey/{id}", running.url()))
                .header("host", "chat.example.org")
                .header("origin", "https://chat.example.org")
                .header("cookie", cookie)
                .json(&json!({"name": name}))
                .send()
                .await
                .unwrap()
        }
    };
    for invalid in ["a\0b".to_owned(), "a\u{202E}b".to_owned(), "x".repeat(65)] {
        let refused = patch(&named_id, &invalid).await;
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.unwrap()["code"],
            "invalid_argument"
        );
    }
    assert_eq!(
        patch("not!base64", "Name").await.status(),
        reqwest::StatusCode::NOT_FOUND
    );
    let missing = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"missing");
    assert_eq!(
        patch(&missing, "Name").await.status(),
        reqwest::StatusCode::NOT_FOUND
    );
    assert_eq!(
        patch(&named_id, "  ").await.status(),
        reqwest::StatusCode::NO_CONTENT,
        "a blank name clears it"
    );
    assert_eq!(
        listed_passkeys(&client, &running, &cookie)
            .await
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["id"] == named_id)
            .unwrap()["name"],
        Value::Null
    );
    assert_eq!(
        patch(&named_id, "  Work phone  ").await.status(),
        reqwest::StatusCode::NO_CONTENT
    );

    // The password session leaves; the passkey sign-in is the current device.
    client
        .post(format!("{}/api/logout", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .json(&json!({"all": false}))
        .send()
        .await
        .unwrap();
    let (status, first, refusal) =
        sign_in(&client, &running, "Ada", &mut named_authenticator).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{refusal}");
    let first = first.expect("the passkey signs the browser in");
    let listed = listed_passkeys(&client, &running, &first).await;
    let used = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == named_id)
        .unwrap();
    assert_eq!(used["name"], "Work phone");
    assert_eq!(used["currentSession"], true);
    assert_eq!(used["sessionCount"], 1);

    // A second device raises the count, and each sees itself as current.
    let (status, second, refusal) =
        sign_in(&client, &running, "Ada", &mut named_authenticator).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{refusal}");
    let second = second.expect("the second passkey sign-in sets a cookie");
    let listed = listed_passkeys(&client, &running, &second).await;
    let used = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == named_id)
        .unwrap();
    assert_eq!(used["currentSession"], true);
    assert_eq!(used["sessionCount"], 2);

    // Removing the current device's credential ends its session immediately.
    let removed = client
        .delete(format!("{}/api/passkey/{named_id}", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &second)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::NO_CONTENT);
    for ended in [&first, &second] {
        let response = client
            .get(format!("{}/api/me", running.url()))
            .header("host", "chat.example.org")
            .header("origin", "https://chat.example.org")
            .header("cookie", ended)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_registration_name_does_not_spend_the_ceremony() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let started: Value = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let challenge = started["challenge"].as_str().unwrap().to_owned();
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).unwrap();
    let mut authenticator = SoftPasskey::new(true);
    let credential = authenticator
        .perform_register(ceremony_origin(), options.public_key, 60_000)
        .unwrap();
    let finish = |name: &str| {
        let client = client.clone();
        let running = &running;
        let cookie = &cookie;
        let challenge = challenge.clone();
        let name = name.to_owned();
        let credential = credential.clone();
        async move {
            client
                .post(format!("{}/api/passkey/register/finish", running.url()))
                .header("host", "chat.example.org")
                .header("origin", "https://chat.example.org")
                .header("cookie", cookie)
                .json(&json!({"challenge": challenge, "credential": credential, "name": name}))
                .send()
                .await
                .unwrap()
        }
    };
    let refused = finish("a\u{202E}b").await;
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.unwrap()["code"],
        "invalid_argument"
    );
    // Validation belongs before the one-shot ceremony: the User can correct
    // the name without making another credential.
    let accepted = finish("  Phone  ").await;
    assert_eq!(accepted.status(), reqwest::StatusCode::OK);
    let accepted: Value = accepted.json().await.unwrap();
    assert_eq!(accepted["name"], "Phone");
    assert_eq!(accepted["currentSession"], false);
    assert_eq!(accepted["sessionCount"], 0);

    running.shutdown().await;
}

/// Starts a sign-in and returns the challenge the Space named it by.
async fn start_sign_in(
    client: &reqwest::Client,
    running: &crate::Running,
) -> (String, RequestChallengeResponse) {
    let started: Value = client
        .post(format!("{}/api/passkey/login/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"displayName": "Ada"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let challenge = started["challenge"].as_str().unwrap().to_owned();
    let options = serde_json::from_value(started["options"].clone()).unwrap();

    (challenge, options)
}

/// Answers one sign-in with an assertion the software authenticator signs.
fn assertion(authenticator: &mut SoftPasskey, options: RequestChallengeResponse) -> Value {
    let assertion = authenticator
        .perform_auth(ceremony_origin(), options.public_key, 60_000)
        .expect("the software authenticator signs");

    serde_json::to_value(assertion).unwrap()
}

/// Submits an assertion for one challenge.
async fn submit_assertion(
    client: &reqwest::Client,
    running: &crate::Running,
    challenge: &str,
    credential: Value,
) -> reqwest::StatusCode {
    client
        .post(format!("{}/api/passkey/login/finish", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"challenge": challenge, "credential": credential}))
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assertion_started_before_the_budget_ran_out_is_still_refused() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let mut authenticator = SoftPasskey::new(true);
    register(&client, &running, &cookie, &mut authenticator).await;

    // One challenge is held aside: it was issued while the budget was open.
    let (held, held_options) = start_sign_in(&client, &running).await;
    // Five answers that do not verify spend the account's budget.
    for _ in 0..neha_space::server::LOGIN_ATTEMPTS {
        let (challenge, _options) = start_sign_in(&client, &running).await;
        let refused = client
            .post(format!("{}/api/passkey/login/finish", running.url()))
            .header("host", "chat.example.org")
            .header("origin", "https://chat.example.org")
            .json(&json!({
                "challenge": challenge,
                "credential": {
                    "id": "AAAA", "rawId": "AAAA", "type": "public-key",
                    "clientExtensionResults": {},
                    "response": {"clientDataJSON": "AAAA", "authenticatorData": "AAAA",
                                 "signature": "AAAA", "userHandle": null},
                },
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), reqwest::StatusCode::UNAUTHORIZED);
    }
    // The held challenge is answered by a real signature, and the exhausted
    // budget refuses it before that assertion is checked.
    let held_assertion = assertion(&mut authenticator, held_options);
    let refused = submit_assertion(&client, &running, &held, held_assertion).await;
    assert_eq!(refused, reqwest::StatusCode::TOO_MANY_REQUESTS);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_counter_passed_by_another_sign_in_does_not_sign_in_again() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let mut authenticator = SoftPasskey::new(true);
    register(&client, &running, &cookie, &mut authenticator).await;

    // Two ceremonies are open at once. Their assertions sign counters 1 and 2
    // against the credential both started with, and they finish out of order.
    let (early, early_options) = start_sign_in(&client, &running).await;
    let (late, late_options) = start_sign_in(&client, &running).await;
    let early_assertion = assertion(&mut authenticator, early_options);
    let late_assertion = assertion(&mut authenticator, late_options);
    let advanced = submit_assertion(&client, &running, &late, late_assertion).await;
    assert_eq!(advanced, reqwest::StatusCode::OK);

    // The earlier assertion still verifies against its own snapshot, and the
    // record has already passed counter 1, so it is a replay and admits
    // nothing.
    let replayed = submit_assertion(&client, &running, &early, early_assertion).await;
    assert_eq!(replayed, reqwest::StatusCode::UNAUTHORIZED);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_flood_cannot_displace_a_registration() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let mut authenticator = SoftPasskey::new(true);
    register(&client, &running, &cookie, &mut authenticator).await;

    // The signed-in User starts adding a second passkey.
    let started: Value = client
        .post(format!("{}/api/passkey/register/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let challenge = started["challenge"].as_str().unwrap().to_owned();
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).unwrap();

    // An anonymous caller fills the sign-in ceremonies for that name. Past
    // the cap it is refused, and it never displaces the registration.
    for _ in 0..neha_space::passkey::MAX_CEREMONIES_PER_ACCOUNT {
        let _ = start_sign_in(&client, &running).await;
    }
    let refused = client
        .post(format!("{}/api/passkey/login/start", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .json(&json!({"displayName": "Ada"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

    // The registration the User started still completes.
    let credential = authenticator
        .perform_register(ceremony_origin(), options.public_key, 60_000)
        .expect("the software authenticator makes a credential");
    let finished = client
        .post(format!("{}/api/passkey/register/finish", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .json(&json!({"challenge": challenge, "credential": credential}))
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), reqwest::StatusCode::OK);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_passkey_closes_the_socket_it_signed_in() {
    let (_dir, running, invite) = public_space().await;
    let cookie = join_from_public(&running, &invite).await;
    let client = public_client();
    let mut authenticator = SoftPasskey::new(true);
    let stored = register(&client, &running, &cookie, &mut authenticator).await;
    let stored_id = stored["id"].as_str().unwrap().to_owned();

    // A client that names no browser origin signs in and is answered a
    // bearer token, which is what a socket speaks with.
    let started: Value = client
        .post(format!("{}/api/passkey/login/start", running.url()))
        .header("host", "chat.example.org")
        .json(&json!({"displayName": "Ada"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let challenge = started["challenge"].as_str().unwrap().to_owned();
    let options: RequestChallengeResponse =
        serde_json::from_value(started["options"].clone()).unwrap();
    let assertion = assertion(&mut authenticator, options);
    let finished: Value = client
        .post(format!("{}/api/passkey/login/finish", running.url()))
        .header("host", "chat.example.org")
        .json(&json!({"challenge": challenge, "credential": assertion}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = finished["token"].as_str().unwrap().to_owned();
    let mut socket = crate::server::open_socket(&running, &token).await;

    // Another session removes the credential, and the socket hears it.
    let removed = client
        .delete(format!("{}/api/passkey/{stored_id}", running.url()))
        .header("host", "chat.example.org")
        .header("origin", "https://chat.example.org")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        crate::server::wait_for_unauthorized(&mut socket).await,
        "the removed session is told why its socket closes"
    );
    let me = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "chat.example.org")
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::UNAUTHORIZED);

    running.shutdown().await;
}
