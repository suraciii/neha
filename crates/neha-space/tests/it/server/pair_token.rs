//! One-way pairing tokens: minting, redeeming, retries, expiry, and limits.

use super::*;

fn mint_body(name: Option<&str>) -> Value {
    match name {
        Some(name) => json!({"name": name}),
        None => json!({}),
    }
}

async fn mint(running: &Running, session_token: &str, name: Option<&str>) -> reqwest::Response {
    http_client()
        .post(format!("{}/api/computers/pair-token", running.url()))
        .bearer_auth(session_token)
        .json(&mint_body(name))
        .send()
        .await
        .unwrap()
}

async fn minted_token(running: &Running, session_token: &str, name: Option<&str>) -> String {
    let response = mint(running, session_token, name).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["expires_in"], json!(600));
    body["token"]
        .as_str()
        .expect("the mint answer carries the token")
        .to_owned()
}

fn redeem_body(token: &str, request_id: &str, credential: &str, name: Option<&str>) -> Value {
    let mut body = json!({
        "token": token,
        "request_id": request_id,
        "credential": credential,
        "workspace": MACHINE_WORKSPACE,
    });
    if let Some(name) = name {
        body["name"] = json!(name);
    }
    body
}

async fn redeem(running: &Running, body: &Value) -> reqwest::Response {
    http_client()
        .post(format!("{}/api/computer/pair-token", running.url()))
        .json(body)
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_adds_an_owned_local_computer_once() {
    let (_dir, running, invite) = running().await;
    let unauthenticated = mint(&running, "not-a-session", Some("Builder Box")).await;
    assert_eq!(unauthenticated.status(), reqwest::StatusCode::UNAUTHORIZED);

    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let session_token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = minted_token(&running, &session_token, Some("Builder Box")).await;
    let credential = machine_token_n(51);
    let request_id = "request-one";

    let paired = redeem(
        &running,
        &redeem_body(&token, request_id, &credential, Some("ai's laptop")),
    )
    .await;
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    assert!(
        paired.get("credential").is_none(),
        "the answer does not echo the credential"
    );

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let created: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ComputerCreated && event.data["kind"] == json!("local")
        })
        .collect();
    assert_eq!(created.len(), 1, "one token records one Local Computer");
    assert_eq!(created[0].data["computer"], json!(computer));
    assert_eq!(created[0].data["owner"], json!(owner));
    assert_eq!(
        created[0].data["name"],
        json!("Builder Box"),
        "the preset name the minting User chose wins over the machine's own name"
    );
    assert_eq!(created[0].data["workspace"], json!(MACHINE_WORKSPACE));

    // The new Computer signs in with the credential the machine generated.
    let mut admin = open_socket(&running, &session_token).await;
    let mut device = connect_computer(&running, &credential, computer).await;
    wait_online(&mut admin, computer).await;
    let listed = command(&mut admin, Id::new(), CommandCall::ComputerList).await;
    let view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the paired Computer is listed");
    assert_eq!(view["kind"], "local");
    assert_eq!(view["name"], json!("Builder Box"));
    assert_eq!(view["owner"], json!(owner));

    // A retry with the same request id and credential returns the same
    // Computer and records nothing new.
    let retried = redeem(
        &running,
        &redeem_body(&token, request_id, &credential, Some("ai's laptop")),
    )
    .await;
    assert_eq!(retried.status(), reqwest::StatusCode::OK);
    let retried: Value = retried.json().await.unwrap();
    assert_eq!(retried["computer"], json!(computer));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::ComputerCreated
                    && event.data["computer"] == json!(computer)
            })
            .count(),
        1,
        "a retry mints no second Computer"
    );

    // Another machine cannot use the spent token.
    let second = redeem(
        &running,
        &redeem_body(&token, "request-two", &machine_token_n(52), Some("other")),
    )
    .await;
    assert_eq!(second.status(), reqwest::StatusCode::UNAUTHORIZED);
    let second: Value = second.json().await.unwrap();
    assert_eq!(
        second["message"],
        json!("the pairing token is not valid or has expired")
    );

    device.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_without_a_preset_name_uses_the_machine_name() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let session_token = session["token"].as_str().unwrap().to_owned();
    let token = minted_token(&running, &session_token, None).await;
    let credential = machine_token_n(53);
    let paired = redeem(
        &running,
        &redeem_body(&token, "request-name", &credential, Some("Ada's laptop")),
    )
    .await;
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ComputerCreated && event.data["computer"] == json!(computer)
        })
        .expect("the pairing recorded its Computer");
    assert_eq!(created.data["name"], json!("Ada's laptop"));
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_creates_a_computer_owned_by_the_user_who_minted_it() {
    let (_dir, running, invite) = running().await;
    let ada = join(&running, &invite, "Ada", "correct horse battery").await;
    let ada_token = ada["token"].as_str().unwrap().to_owned();
    let ada_id: Id = serde_json::from_value(ada["account"]["id"].clone()).unwrap();
    let token = minted_token(&running, &ada_token, Some("Ada's box")).await;

    // Bob is signed in, mints his own token, and tries to spend Ada's. The
    // request's own account never decides the Computer's owner.
    let (bob_id, bob_token) = add_joined_member(&running, "Bob").await;
    let bob_minted = minted_token(&running, &bob_token, Some("Bob's box")).await;
    let morphed = json!({
        "token": token,
        "request_id": "bob-request",
        "credential": machine_token_n(54),
        "name": "not Bob's",
        "owner": ada_id,
    });
    let redeemed = rpm_post(
        &running,
        "/api/computer/pair-token",
        &morphed,
        Some(&bob_token),
    )
    .await;
    assert_eq!(redeemed.status(), reqwest::StatusCode::OK);
    let redeemed: Value = redeemed.json().await.unwrap();
    let computer: Id = serde_json::from_value(redeemed["computer"].clone()).unwrap();
    let owner = running.test_fields().state.read().unwrap().computers[&computer].owner;
    assert_eq!(owner, ada_id, "the minting account owns the Computer");

    // Bob's own token makes a Computer he owns.
    let paired = redeem(
        &running,
        &redeem_body(
            &bob_minted,
            "bob-own",
            &machine_token_n(55),
            Some("Bob's box"),
        ),
    )
    .await;
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    let bob_computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&bob_computer].owner,
        bob_id
    );
    running.shutdown().await;
}

/// Sends one JSON POST with an optional bearer token.
async fn rpm_post(
    running: &Running,
    path: &str,
    body: &Value,
    bearer: Option<&str>,
) -> reqwest::Response {
    let mut request = http_client()
        .post(format!("{}{path}", running.url()))
        .json(body);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    request.send().await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_token_attempts_are_rate_limited_per_source() {
    let (_dir, running, _invite) = running().await;
    let unknown = machine_token_n(56);
    for attempt in 0..neha::identity::MAX_PAIR_ATTEMPTS {
        let response = redeem(
            &running,
            &redeem_body(
                &unknown,
                &format!("attempt-{attempt}"),
                &machine_token_n(57),
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    }
    let limited = redeem(
        &running,
        &redeem_body(&unknown, "attempt-over", &machine_token_n(57), None),
    )
    .await;
    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_pairing_token_redemptions_mint_one_computer() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let session_token = session["token"].as_str().unwrap().to_owned();
    let token = minted_token(&running, &session_token, Some("Concurrent box")).await;

    let mut tasks = Vec::new();
    for index in 0..4_u8 {
        let url = format!("{}/api/computer/pair-token", running.url());
        let body = redeem_body(
            &token,
            &format!("concurrent-{index}"),
            &machine_token_n(60 + index),
            None,
        );
        tasks.push(tokio::spawn(async move {
            http_client()
                .post(url)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    let mut succeeded = 0;
    for task in tasks {
        if task.await.unwrap() == reqwest::StatusCode::OK {
            succeeded += 1;
        }
    }
    assert_eq!(succeeded, 1, "one token mints exactly one Computer");
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::ComputerCreated
                    && event.data["kind"] == json!("local")
                    && event.data["name"] == json!("Concurrent box")
            })
            .count(),
        1
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_token_expires_after_ten_minutes() {
    use neha_record::clock::ManualClock;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = neha_space::test_support::server::start_with_clock(
        test_home(dir.path()),
        0,
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>,
    )
    .await
    .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let session_token = session["token"].as_str().unwrap().to_owned();
    let token = minted_token(&running, &session_token, None).await;
    let before = redeem(
        &running,
        &redeem_body(&token, "expiry", &machine_token_n(70), None),
    )
    .await;
    assert_eq!(before.status(), reqwest::StatusCode::OK);

    let second = minted_token(&running, &session_token, None).await;
    clock.advance(std::time::Duration::from_secs(601));
    let expired = redeem(
        &running,
        &redeem_body(&second, "expired", &machine_token_n(71), None),
    )
    .await;
    assert_eq!(expired.status(), reqwest::StatusCode::UNAUTHORIZED);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_token_requests_validate_their_fields() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let session_token = session["token"].as_str().unwrap().to_owned();

    let bad_name = mint(&running, &session_token, Some("bad\u{7}name")).await;
    assert_eq!(bad_name.status(), reqwest::StatusCode::BAD_REQUEST);
    let token = minted_token(&running, &session_token, None).await;
    let credential = machine_token_n(72);

    let short_token = redeem(
        &running,
        &redeem_body("short", "request-short-token", &credential, None),
    )
    .await;
    assert_eq!(short_token.status(), reqwest::StatusCode::UNAUTHORIZED);

    let short_credential = redeem(
        &running,
        &redeem_body(&token, "request-short-credential", "short", None),
    )
    .await;
    assert_eq!(short_credential.status(), reqwest::StatusCode::BAD_REQUEST);

    let bad_request = redeem(
        &running,
        &redeem_body(&token, "bad\u{7}request", &credential, None),
    )
    .await;
    assert_eq!(bad_request.status(), reqwest::StatusCode::BAD_REQUEST);

    let bad_machine = redeem(
        &running,
        &redeem_body(
            &token,
            "request-bad-name",
            &credential,
            Some("bad\u{7}name"),
        ),
    )
    .await;
    assert_eq!(bad_machine.status(), reqwest::StatusCode::BAD_REQUEST);

    let mut relative = redeem_body(&token, "request-relative", &credential, None);
    relative["workspace"] = json!("relative/path");
    let relative = redeem(&running, &relative).await;
    assert_eq!(relative.status(), reqwest::StatusCode::BAD_REQUEST);

    let accepted = redeem(
        &running,
        &redeem_body(&token, "request-valid", &credential, None),
    )
    .await;
    assert_eq!(
        accepted.status(),
        reqwest::StatusCode::OK,
        "a refused field leaves the token unused"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_computer_is_not_replayed_by_a_spent_token() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let session_token = session["token"].as_str().unwrap().to_owned();
    let token = minted_token(&running, &session_token, None).await;
    let credential = machine_token_n(73);
    let paired = redeem(
        &running,
        &redeem_body(&token, "request-revoke", &credential, None),
    )
    .await;
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();

    let mut socket = open_socket(&running, &session_token).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;

    // The token entry still names the Computer, but the credential no longer
    // belongs to it; replaying the id would save a pairing that cannot work.
    let retried = redeem(
        &running,
        &redeem_body(&token, "request-revoke", &credential, None),
    )
    .await;
    assert_eq!(retried.status(), reqwest::StatusCode::UNAUTHORIZED);
    let retried: Value = retried.json().await.unwrap();
    assert_eq!(
        retried["message"],
        json!("the pairing token is not valid or has expired")
    );

    // The spent token cannot mint a second Computer either.
    let second = redeem(
        &running,
        &redeem_body(&token, "request-revoke-2", &machine_token_n(74), None),
    )
    .await;
    assert_eq!(second.status(), reqwest::StatusCode::UNAUTHORIZED);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
