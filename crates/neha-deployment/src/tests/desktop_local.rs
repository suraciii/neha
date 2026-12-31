//! Passwordless Local Desktop setup, Desktop session restore, and browser
//! handoff, through the real listener and guard rules.

use std::path::{Path, PathBuf};

use data_encoding::BASE32_NOPAD;
use neha_host::control_plane::desktop::{BROWSER_HANDOFF_KIND, DESKTOP_SESSION_TICKET_KIND};
use webauthn_authenticator_rs::AuthenticatorBackend;
use webauthn_authenticator_rs::prelude::{CreationChallengeResponse, Url};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

use super::single_origin::SingleFixture;
use super::*;

/// The one-time setup token from a running fixture's setup URL.
fn setup_token(fixture: &SingleFixture) -> String {
    reqwest::Url::parse(fixture._running.setup_url().expect("a one-time setup URL"))
        .expect("a setup URL")
        .fragment()
        .expect("a setup token")
        .to_owned()
}

/// Sends one POST with explicit Host, Origin, extra headers, cookie, and body.
async fn post(
    fixture: &SingleFixture,
    path: &str,
    host: &str,
    origin: Option<&str>,
    headers: &[(&str, &str)],
    cookie: Option<&str>,
    body: Option<Value>,
) -> reqwest::Response {
    let mut request = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, host);
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    if let Some(cookie) = cookie {
        request = request.header(reqwest::header::COOKIE, cookie);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    request.send().await.expect("a response")
}

/// Sends a POST with malformed JSON so the body extractor would answer `400`
/// if it ran before the Desktop guard.
async fn post_malformed_json(
    fixture: &SingleFixture,
    path: &str,
    origin: Option<&str>,
) -> reqwest::Response {
    let mut request = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::CONTENT_TYPE, "application/json");
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    request.body("{").send().await.expect("a response")
}

/// Sends one request as the Desktop main process does: no `Origin` header.
async fn desktop_post(
    fixture: &SingleFixture,
    path: &str,
    cookie: Option<&str>,
    body: Value,
) -> reqwest::Response {
    post(
        fixture,
        path,
        &fixture.authority,
        None,
        &[],
        cookie,
        Some(body),
    )
    .await
}

/// Returns the Host Session cookie header from one response.
fn session_cookie_header(response: &reqwest::Response) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|cookie| cookie.starts_with("neha_host="))
        .unwrap_or("no Host Session cookie")
        .to_owned()
}

/// Creates the passwordless Owner through the Desktop setup route.
async fn desktop_setup(fixture: &SingleFixture, username: &str) -> (String, Value) {
    let response = desktop_post(
        fixture,
        "/api/host/setup/desktop",
        None,
        json!({
            "token": setup_token(fixture),
            "username": username,
            "display_name": username,
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let header = session_cookie_header(&response);
    assert!(header.contains("HttpOnly"), "{header}");
    assert!(header.contains("SameSite=Strict"), "{header}");
    let cookie = session_cookie(&response, "neha_host");
    let account = response.json::<Value>().await.expect("the Owner Account");
    (cookie, account)
}

/// Returns the fixture's default Space id.
async fn default_space_id(fixture: &SingleFixture, cookie: &str) -> Id {
    let config = fixture
        .get("/api/host/config", Some(cookie))
        .await
        .json::<Value>()
        .await
        .expect("the deployment config");
    serde_json::from_value(config["default_space_id"].clone()).expect("a Space id")
}

/// Returns the Desktop session ticket path for the fixture's Local browser origin.
fn desktop_ticket_path(fixture: &SingleFixture, space_id: Id) -> PathBuf {
    let home = neha_space::Home::resolve(fixture._running.hosting.space_path(space_id))
        .expect("the Space home");
    let host = fixture
        .origin
        .strip_prefix("http://")
        .expect("a local http origin")
        .split(':')
        .next()
        .expect("a browser host");
    neha_space::identity::ticket::desktop_session_path(&home, host).expect("a desktop ticket path")
}

/// Removes the per-Space configuration folder a test wrote under the real
/// configuration directory, so no ticket file outlives its temporary Space.
struct TicketCleanup(PathBuf);

impl Drop for TicketCleanup {
    fn drop(&mut self) {
        if let Some(directory) = self.0.parent() {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}

/// Reads one Desktop session ticket file.
fn read_ticket_file(path: &Path) -> Value {
    let body = std::fs::read(path).expect("the desktop-session ticket file");
    serde_json::from_slice(&body).expect("the ticket JSON")
}

/// Returns the current RFC 6238 code for one base32 seed.
fn totp_code(secret: &str) -> String {
    let seed = BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(&seed, neha_host::authenticator::unix_now())
}

/// Registers one passkey through the real Control Plane routes.
async fn register_passkey(fixture: &SingleFixture, cookie: &str) {
    let mut authenticator = SoftPasskey::new(true);
    let started = post(
        fixture,
        "/api/host/passkeys/register/start",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("registration options");
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).expect("WebAuthn options");
    let credential = authenticator
        .perform_register(
            Url::parse(&fixture.origin).expect("the origin"),
            options.public_key,
            60_000,
        )
        .expect("the software authenticator registers");
    let finished = post(
        fixture,
        "/api/host/passkeys/register/finish",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(cookie),
        Some(json!({
            "challenge": started["challenge"],
            "credential": credential,
            "name": "Phone",
        })),
    )
    .await;
    assert_eq!(finished.status(), StatusCode::OK);
}

/// Starts and confirms one Authenticator through the real Control Plane routes.
async fn enable_authenticator(fixture: &SingleFixture, cookie: &str) {
    let started = post(
        fixture,
        "/api/host/authenticator/start",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("Authenticator setup");
    let secret = started["secret"]
        .as_str()
        .expect("the one-time seed")
        .to_owned();
    let confirmed = post(
        fixture,
        "/api/host/authenticator/confirm",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(cookie),
        Some(json!({"code": totp_code(&secret)})),
    )
    .await;
    assert_eq!(confirmed.status(), StatusCode::NO_CONTENT);
}

/// Joins a second Member to the default Space through the real invitation
/// acceptance path.
async fn join_second_member(fixture: &SingleFixture, space_id: Id, owner: Id) -> HostAccount {
    let cp = &fixture._running.hosting.cp;
    let owner_account = cp
        .store()
        .account(owner)
        .await
        .expect("the Owner lookup")
        .expect("the Owner Account");
    let (url, _invitation) = cp
        .create_space_invitation_idempotent(&owner_account, space_id, None, 1, None, None, None)
        .await
        .expect("a Space invitation");
    let token = reqwest::Url::parse(url.as_deref().expect("an invitation URL"))
        .expect("an invitation URL")
        .fragment()
        .expect("the invitation token")
        .to_owned();
    let member = cp
        .store()
        .create_local_account("member", "Member", "unused-password-hash", false, 1)
        .await
        .expect("the second Account");
    let session = cp
        .store()
        .create_session(
            member.id,
            "browser",
            "",
            &neha_host::store::hash_token("second-member-session"),
        )
        .await
        .expect("the second Member session");
    cp.accept_space_invitation(&member, &session, &token, None)
        .await
        .expect("the invitation is accepted");
    member
}

#[tokio::test]
async fn desktop_setup_creates_a_passwordless_owner_and_consumes_the_token() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;

    // A Local validation error refuses without spending the setup token.
    let invalid = desktop_post(
        &fixture,
        "/api/host/setup/desktop",
        None,
        json!({"token": setup_token(&fixture), "username": ""}),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let space_id = default_space_id(&fixture, &cookie).await;
    let _cleanup = TicketCleanup(desktop_ticket_path(&fixture, space_id));
    assert_eq!(account["username"], json!("owner"));
    assert_eq!(account["display_name"], json!("Owner"));
    assert_eq!(account["is_operator"], json!(true));
    assert_eq!(account["status"], json!("active"));

    let me = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(me["username"], json!("owner"));
    assert_eq!(me["has_password"], json!(false));

    // An empty password hash never signs in with a password.
    for password in ["", "any password at all"] {
        let refused = fixture
            .post(
                "/api/host/login",
                None,
                json!({"identifier": "owner", "password": password}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }

    // The one-time setup token is spent and cannot be replayed.
    let replay = desktop_post(
        &fixture,
        "/api/host/setup/desktop",
        None,
        json!({"token": setup_token(&fixture), "username": "Second"}),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        replay.json::<Value>().await.expect("the refusal")["message"],
        json!("the setup token is not valid or has expired")
    );

    // Once initialized, another setup is a conflict.
    let second = desktop_post(
        &fixture,
        "/api/host/setup/desktop",
        None,
        json!({"token": "A".repeat(43), "username": "Second"}),
    )
    .await;
    assert_eq!(second.status(), StatusCode::CONFLICT);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("Accounts")
            .len(),
        1
    );
}

#[tokio::test]
async fn hosted_and_undesktop_deployments_refuse_the_desktop_routes() {
    // Hosted Standalone refuses every Desktop route even when the Desktop
    // launch flag is on, so removing the Hosted policy gate fails this test.
    let hosted =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Standalone, true)
            .await;
    let refused = desktop_post(
        &hosted,
        "/api/host/setup/desktop",
        None,
        json!({"token": setup_token(&hosted), "username": "Owner"}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let hosted_cookie = hosted.set_up(true).await;
    for (path, body) in [
        (
            "/api/host/setup/desktop",
            Some(json!({"token": "A".repeat(43), "username": "Owner"})),
        ),
        ("/api/host/session/browser-handoff", None),
        (
            "/api/host/session/browser-handoff/redeem",
            Some(json!({"code": "A".repeat(43)})),
        ),
        (
            "/api/host/session/desktop",
            Some(json!({"ticket": "A".repeat(43)})),
        ),
    ] {
        let response = post(
            &hosted,
            path,
            &hosted.authority,
            Some(&hosted.origin),
            &[],
            Some(&hosted_cookie),
            body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // The guard runs before body and session extraction on a Hosted Space:
    // malformed JSON and an unauthenticated handoff are `403`, not `400`/`401`.
    for path in ["/api/host/setup/desktop", "/api/host/session/desktop"] {
        let response = post_malformed_json(&hosted, path, Some(&hosted.origin)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let handoff = post(
        &hosted,
        "/api/host/session/browser-handoff",
        &hosted.authority,
        Some(&hosted.origin),
        &[],
        None,
        None,
    )
    .await;
    assert_eq!(handoff.status(), StatusCode::FORBIDDEN);

    // A Local Space started without the Desktop flag refuses the setup route
    // and every session route, even with a live Desktop ticket.
    let local = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    let refused = desktop_post(
        &local,
        "/api/host/setup/desktop",
        None,
        json!({"token": setup_token(&local), "username": "Owner"}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    // The Control Plane still allows the Local policy directly; only the
    // route's Desktop flag refuses it.
    let cp = &local._running.hosting.cp;
    let (account, session_token) = cp
        .setup_local_desktop_operator(&setup_token(&local), "Owner", "Owner", None)
        .await
        .expect("the passwordless Local Owner");
    let space_id = cp
        .default_space_id()
        .await
        .expect("the default Space")
        .expect("a default Space");
    let _cleanup = TicketCleanup(desktop_ticket_path(&local, space_id));
    let ticket = cp
        .refresh_desktop_session_ticket(space_id, account.id)
        .await
        .expect("a Desktop ticket")
        .expect("a fresh ticket");
    let cookie = format!("neha_host={session_token}");
    for (path, cookie, body) in [
        (
            "/api/host/session/browser-handoff",
            Some(cookie.as_str()),
            None,
        ),
        (
            "/api/host/session/browser-handoff/redeem",
            None,
            Some(json!({"code": "A".repeat(43)})),
        ),
        (
            "/api/host/session/desktop",
            None,
            Some(json!({"ticket": ticket})),
        ),
    ] {
        let response = post(
            &local,
            path,
            &local.authority,
            Some(&local.origin),
            &[],
            cookie,
            body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // The ordinary setup form keeps working with the flag off. Its Desktop
    // routes also answer `403` before parsing or authenticating: malformed
    // JSON is not `400` and the unauthenticated handoff is not `401`.
    let ordinary = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
    for path in ["/api/host/setup/desktop", "/api/host/session/desktop"] {
        let response = post_malformed_json(&ordinary, path, Some(&ordinary.origin)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let handoff = post(
        &ordinary,
        "/api/host/session/browser-handoff",
        &ordinary.authority,
        Some(&ordinary.origin),
        &[],
        None,
        None,
    )
    .await;
    assert_eq!(handoff.status(), StatusCode::FORBIDDEN);
    let ordinary_cookie = ordinary.set_up(false).await;
    let space_id = default_space_id(&ordinary, &ordinary_cookie).await;
    let _cleanup = TicketCleanup(desktop_ticket_path(&ordinary, space_id));
    let me = ordinary
        .get("/api/host/me", Some(&ordinary_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(me["has_password"], json!(true));
}

#[tokio::test]
async fn desktop_routes_refuse_proxied_or_foreign_requests() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let token = setup_token(&fixture);
    let setup = || json!({"token": token, "username": "Owner"});
    for (name, value) in [
        ("x-forwarded-for", "203.0.113.7"),
        ("forwarded", "for=203.0.113.7"),
        ("via", "1.1 proxy"),
        ("x-real-ip", "203.0.113.7"),
    ] {
        let refused = post(
            &fixture,
            "/api/host/setup/desktop",
            &fixture.authority,
            Some(&fixture.origin),
            &[(name, value)],
            None,
            Some(setup()),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{name}");
    }
    let crossed = post(
        &fixture,
        "/api/host/setup/desktop",
        &fixture.authority,
        Some("https://attacker.example"),
        &[],
        None,
        Some(setup()),
    )
    .await;
    assert_eq!(crossed.status(), StatusCode::FORBIDDEN);

    // No refusal spent the setup token.
    let (cookie, _) = desktop_setup(&fixture, "Owner").await;
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());

    // A proxied ticket exchange is refused and leaves the ticket live.
    let ticket = read_ticket_file(&ticket_path)["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let proxied_exchange = post(
        &fixture,
        "/api/host/session/desktop",
        &fixture.authority,
        Some(&fixture.origin),
        &[("x-forwarded-for", "203.0.113.7")],
        None,
        Some(json!({"ticket": ticket})),
    )
    .await;
    assert_eq!(proxied_exchange.status(), StatusCode::FORBIDDEN);

    // A proxied create is refused; the same code cannot be redeemed through a
    // proxy or a foreign Host, and those refusals do not spend it.
    let proxied_create = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[("x-forwarded-for", "203.0.113.7")],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(proxied_create.status(), StatusCode::FORBIDDEN);
    let created = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let code = created.json::<Value>().await.expect("the handoff")["code"]
        .as_str()
        .expect("a code")
        .to_owned();
    let proxied_redeem = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[("forwarded", "for=203.0.113.7")],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(proxied_redeem.status(), StatusCode::FORBIDDEN);
    let redeemed = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::OK);

    // A Local Space that also serves an external HTTPS origin refuses the
    // external Host even with no proxy marker: it is not the Local origin.
    let external = SingleFixture::start_with_desktop_and_external_origin(
        neha_space::config::DeploymentMode::Local,
        false,
        "https://pc.example.test",
    )
    .await;
    let refused = post(
        &external,
        "/api/host/setup/desktop",
        "pc.example.test",
        Some("https://pc.example.test"),
        &[],
        None,
        Some(json!({"token": setup_token(&external), "username": "Owner"})),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let (cookie, _) = desktop_setup(&external, "Owner").await;
    let space_id = default_space_id(&external, &cookie).await;
    let _cleanup = TicketCleanup(desktop_ticket_path(&external, space_id));
    let created = post(
        &external,
        "/api/host/session/browser-handoff",
        &external.authority,
        Some(&external.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let code = created.json::<Value>().await.expect("the handoff")["code"]
        .as_str()
        .expect("a code")
        .to_owned();
    let external_exchange = post(
        &external,
        "/api/host/session/desktop",
        "pc.example.test",
        Some("https://pc.example.test"),
        &[],
        None,
        Some(json!({"ticket": "A".repeat(43)})),
    )
    .await;
    assert_eq!(external_exchange.status(), StatusCode::FORBIDDEN);
    let external_redeem = post(
        &external,
        "/api/host/session/browser-handoff/redeem",
        "pc.example.test",
        Some("https://pc.example.test"),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(external_redeem.status(), StatusCode::FORBIDDEN);
    let proxied_redeem = post(
        &external,
        "/api/host/session/browser-handoff/redeem",
        &external.authority,
        Some(&external.origin),
        &[("forwarded", "for=203.0.113.7")],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(proxied_redeem.status(), StatusCode::FORBIDDEN);
    // The external-origin and proxied refusals did not spend the code.
    let redeemed = post(
        &external,
        "/api/host/session/browser-handoff/redeem",
        &external.authority,
        Some(&external.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
}

#[tokio::test]
async fn direct_loopback_accepts_mapped_ipv4_and_refuses_forwarding_markers() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let cp = &fixture._running.hosting.cp;
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        reqwest::header::HOST,
        fixture.authority.parse().expect("the Space Host"),
    );
    assert!(cp.is_direct_loopback("127.0.0.1".parse().expect("an address"), &headers));
    assert!(
        cp.is_direct_loopback("::ffff:127.0.0.1".parse().expect("an address"), &headers),
        "an IPv4-mapped IPv6 loopback peer reaches the same interface"
    );
    assert!(!cp.is_direct_loopback("203.0.113.7".parse().expect("an address"), &headers));
    headers.insert(
        "x-forwarded-for",
        "127.0.0.1".parse().expect("a forwarding marker"),
    );
    assert!(!cp.is_direct_loopback("127.0.0.1".parse().expect("an address"), &headers));
    let mut foreign = axum::http::HeaderMap::new();
    foreign.insert(
        reqwest::header::HOST,
        "attacker.example".parse().expect("a foreign Host"),
    );
    assert!(!cp.is_direct_loopback("127.0.0.1".parse().expect("an address"), &foreign));
}

#[tokio::test]
async fn a_local_desktop_session_ticket_is_private_one_use_and_one_use_only() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());

    let stored = read_ticket_file(&ticket_path);
    assert_eq!(stored["url"], json!(fixture.origin));
    let ticket = stored["ticket"].as_str().expect("a ticket").to_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&ticket_path)
            .expect("the ticket metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the ticket file is private to the Owner");
    }

    // A redeemed ticket signs the Desktop in with a fresh HttpOnly session.
    let redeemed = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": ticket}),
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    assert!(
        !ticket_path.exists(),
        "a redeemed ticket is removed from disk"
    );
    let header = session_cookie_header(&redeemed);
    assert!(header.contains("HttpOnly"), "{header}");
    let session_cookie_value = session_cookie(&redeemed, "neha_host");
    let me = fixture
        .get("/api/host/me", Some(&session_cookie_value))
        .await
        .json::<Value>()
        .await
        .expect("the restored Account");
    assert_eq!(me["id"], account["id"]);
    assert_eq!(me["has_password"], json!(false));
    let sessions = fixture
        ._running
        .hosting
        .cp
        .store()
        .sessions_for(owner)
        .await
        .expect("the Owner's sessions");
    assert_eq!(
        sessions
            .iter()
            .filter(|session| session.kind == "desktop")
            .count(),
        2,
        "the setup and restored sessions both carry the Desktop kind"
    );

    // The same ticket cannot be redeemed twice.
    let replay = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": ticket}),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        replay.json::<Value>().await.expect("the refusal")["message"],
        json!("the desktop session ticket is not valid or has expired")
    );

    // A forged ticket of the right shape is refused, and so is an expired one.
    let mut forged = ticket.clone().into_bytes();
    forged[0] = if forged[0] == b'A' { b'B' } else { b'A' };
    let forged = String::from_utf8(forged).expect("a forged ticket");
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": forged}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    let cp = &fixture._running.hosting.cp;
    let fresh = cp
        .refresh_desktop_session_ticket(space_id, owner)
        .await
        .expect("a ticket refresh")
        .expect("a fresh ticket");
    let live = cp
        .auth_state
        .entries(DESKTOP_SESSION_TICKET_KIND)
        .await
        .expect("the ticket state");
    let [(key, state)] = live.as_slice() else {
        panic!("exactly one live ticket, found {}", live.len());
    };
    cp.auth_state
        .put(
            DESKTOP_SESSION_TICKET_KIND,
            key,
            state.value.clone(),
            neha_net::auth_state::unix_micros_now() - 1,
        )
        .await
        .expect("the expired ticket");
    let expired = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": fresh}),
    )
    .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_second_member_withdraws_the_desktop_session_ticket() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    assert!(ticket_path.exists());
    let cp = &fixture._running.hosting.cp;
    let outstanding = cp
        .refresh_desktop_session_ticket(space_id, owner)
        .await
        .expect("a ticket refresh")
        .expect("a fresh ticket");

    let _member = join_second_member(&fixture, space_id, owner).await;
    assert!(
        !ticket_path.exists(),
        "the second Member's join removes the ticket file promptly"
    );

    // The outstanding ticket is refused and consumed.
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty()
    );
    // No new ticket is issued for a multi-member Space.
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none()
    );

    // Reopening the Space writes no ticket file and leaves no live ticket.
    fixture._running.stop_runtime_for_test(space_id).await;
    fixture
        ._running
        .open_runtime_for_test("default")
        .await
        .expect("the default Space reopens");
    assert!(
        !ticket_path.exists(),
        "a multi-member Space must not write a desktop ticket"
    );
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty()
    );
}

#[tokio::test]
async fn registering_through_a_space_invitation_withdraws_the_desktop_session_ticket() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let cp = &fixture._running.hosting.cp;
    let owner_account = cp
        .store()
        .account(owner)
        .await
        .expect("the Owner lookup")
        .expect("the Owner Account");
    let (url, _invitation) = cp
        .create_space_invitation_idempotent(&owner_account, space_id, None, 1, None, None, None)
        .await
        .expect("a Space invitation");
    let token = reqwest::Url::parse(url.as_deref().expect("an invitation URL"))
        .expect("an invitation URL")
        .fragment()
        .expect("the invitation token")
        .to_owned();
    let outstanding = read_ticket_file(&ticket_path)["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();

    let registered = post(
        &fixture,
        "/api/host/space-invitations/register",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({
            "token": token,
            "username": "member",
            "display_name": "Member",
            "password": "correct horse battery",
        })),
    )
    .await;
    assert_eq!(registered.status(), StatusCode::OK);
    assert!(
        !ticket_path.exists(),
        "registering through a Space invitation removes the ticket file promptly"
    );
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty(),
        "registering through a Space invitation clears every live ticket"
    );
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none(),
        "a Space invitation registration withdraws automatic Desktop restore"
    );
}

#[tokio::test]
async fn open_registration_withdraws_the_desktop_session_ticket() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let cp = &fixture._running.hosting.cp;
    let outstanding = read_ticket_file(&ticket_path)["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let opened = fixture
        .patch(
            "/api/host/admin/admission",
            &cookie,
            json!({"registration_mode": "open"}),
        )
        .await;
    assert_eq!(opened.status(), StatusCode::OK);

    let registered = fixture
        .post(
            "/api/host/register",
            None,
            json!({
                "username": "newcomer",
                "display_name": "Newcomer",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::CREATED);
    assert!(
        !ticket_path.exists(),
        "open registration removes the ticket file promptly when the newcomer joins"
    );
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty(),
        "open registration clears every live ticket"
    );
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none(),
        "a newcomer joining through open registration withdraws automatic Desktop restore"
    );
}

#[tokio::test]
async fn setting_a_password_withdraws_the_desktop_session_ticket() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let cp = &fixture._running.hosting.cp;
    let caller = cp
        .store()
        .sessions_for(owner)
        .await
        .expect("the Owner's sessions")
        .into_iter()
        .next()
        .expect("the caller's Session");
    let outstanding = cp
        .refresh_desktop_session_ticket(space_id, owner)
        .await
        .expect("a ticket refresh")
        .expect("a fresh ticket");

    cp.change_password(owner, caller.id, "", "correct horse battery")
        .await
        .expect("the new password");
    assert!(
        !ticket_path.exists(),
        "setting a password removes the ticket file promptly"
    );

    // The caller stays signed in and now has a password.
    let me = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(me["has_password"], json!(true));
    let login = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "owner", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);

    // Browser handoff remains an explicit way in after a password is set.
    let created = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let code = created.json::<Value>().await.expect("the handoff")["code"]
        .as_str()
        .expect("a code")
        .to_owned();
    let handed = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(handed.status(), StatusCode::OK);

    // The outstanding ticket is refused and consumed; no new one is issued.
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty()
    );
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none()
    );

    // Reopening the Space removes the old ticket file.
    fixture._running.stop_runtime_for_test(space_id).await;
    fixture
        ._running
        .open_runtime_for_test("default")
        .await
        .expect("the default Space reopens");
    assert!(!ticket_path.exists());
}

#[tokio::test]
async fn a_browser_handoff_signs_in_once_with_60_seconds_and_browser_kind() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let _cleanup = TicketCleanup(desktop_ticket_path(&fixture, space_id));
    let cp = &fixture._running.hosting.cp;

    // Creation needs the signed-in Host Session.
    let unauthenticated = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        None,
    )
    .await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    // An empty body is accepted for the authenticated creator.
    let created = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let handoff = created.json::<Value>().await.expect("the handoff");
    assert_eq!(handoff["expires_in"], json!(60));
    let code = handoff["code"].as_str().expect("a code").to_owned();
    assert_eq!(code.len(), 43);

    // Only the digest and the Account id reach transient state.
    let state = cp
        .auth_state
        .entries(BROWSER_HANDOFF_KIND)
        .await
        .expect("the handoff state");
    let [(key, stored)] = state.as_slice() else {
        panic!("exactly one handoff code, found {}", state.len());
    };
    assert!(!key.contains(&code));
    assert_eq!(
        std::str::from_utf8(&stored.value).expect("the Account id"),
        account["id"].as_str().expect("an Account id")
    );

    // Redeeming signs the browser in with a fresh HttpOnly session.
    let redeemed = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let header = session_cookie_header(&redeemed);
    assert!(header.contains("HttpOnly"), "{header}");
    let browser_cookie = session_cookie(&redeemed, "neha_host");
    let me = fixture
        .get("/api/host/me", Some(&browser_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the browser Account");
    assert_eq!(me["id"], account["id"]);
    let sessions = cp
        .store()
        .sessions_for(owner)
        .await
        .expect("the Owner's sessions");
    assert_eq!(
        sessions
            .iter()
            .filter(|session| session.kind == "browser")
            .count(),
        1
    );

    // The code works once.
    let replay = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        replay.json::<Value>().await.expect("the refusal")["message"],
        json!("the browser handoff code is not valid or has expired")
    );

    // An unknown code of the right shape is refused the same way.
    let unknown = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": "A".repeat(43)})),
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);

    // An expired code is refused too.
    let created = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let code = created.json::<Value>().await.expect("the handoff")["code"]
        .as_str()
        .expect("a code")
        .to_owned();
    let live = cp
        .auth_state
        .entries(BROWSER_HANDOFF_KIND)
        .await
        .expect("the handoff state");
    let [(key, state)] = live.as_slice() else {
        panic!("exactly one live handoff, found {}", live.len());
    };
    cp.auth_state
        .put(
            BROWSER_HANDOFF_KIND,
            key,
            state.value.clone(),
            neha_net::auth_state::unix_micros_now() - 1,
        )
        .await
        .expect("the expired handoff");
    let expired = post(
        &fixture,
        "/api/host/session/browser-handoff/redeem",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        None,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.auth_state
            .entries(BROWSER_HANDOFF_KIND)
            .await
            .expect("the handoff state")
            .is_empty()
    );
}

#[tokio::test]
async fn a_disabled_owner_cannot_redeem_the_desktop_session_ticket() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let ticket = read_ticket_file(&ticket_path)["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let cp = &fixture._running.hosting.cp;
    cp.store()
        .disable_account(owner)
        .await
        .expect("the disabled Owner");

    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": ticket}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        !ticket_path.exists(),
        "a refused redemption removes the spent ticket file"
    );
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none(),
        "a disabled Account never receives a fresh Desktop ticket"
    );
}

#[tokio::test]
async fn a_cross_origin_request_is_refused_on_every_desktop_route() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, _account) = desktop_setup(&fixture, "Owner").await;
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let ticket = read_ticket_file(&ticket_path)["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let created = post(
        &fixture,
        "/api/host/session/browser-handoff",
        &fixture.authority,
        Some(&fixture.origin),
        &[],
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let code = created.json::<Value>().await.expect("the handoff")["code"]
        .as_str()
        .expect("a code")
        .to_owned();

    for (path, cookie, body) in [
        (
            "/api/host/setup/desktop",
            None,
            Some(json!({"token": "A".repeat(43), "username": "Owner"})),
        ),
        (
            "/api/host/session/desktop",
            None,
            Some(json!({"ticket": ticket.clone()})),
        ),
        (
            "/api/host/session/browser-handoff",
            Some(cookie.as_str()),
            None,
        ),
        (
            "/api/host/session/browser-handoff/redeem",
            None,
            Some(json!({"code": code.clone()})),
        ),
    ] {
        let refused = post(
            &fixture,
            path,
            &fixture.authority,
            Some("https://attacker.example"),
            &[],
            cookie,
            body,
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // The refusals spent neither credential: the Desktop ticket still redeems.
    let redeemed = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": ticket}),
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
}

#[tokio::test]
async fn require_origin_fails_closed_on_repeated_or_unreadable_origin_headers() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let cp = &fixture._running.hosting.cp;
    let hosts = |map: &mut axum::http::HeaderMap| {
        map.insert(
            axum::http::header::HOST,
            fixture.authority.parse().expect("the Host header"),
        );
    };
    let require = neha_host::control_plane::routes::require_origin;

    let mut absent = axum::http::HeaderMap::new();
    hosts(&mut absent);
    assert!(require(&absent, cp).is_ok(), "no Origin is a plain request");
    let mut valid = axum::http::HeaderMap::new();
    hosts(&mut valid);
    valid.insert(
        axum::http::header::ORIGIN,
        fixture.origin.parse().expect("the Origin header"),
    );
    assert!(
        require(&valid, cp).is_ok(),
        "the deployment's own Origin passes"
    );
    let mut repeated = axum::http::HeaderMap::new();
    hosts(&mut repeated);
    repeated.append(
        axum::http::header::ORIGIN,
        fixture.origin.parse().expect("an Origin header"),
    );
    repeated.append(
        axum::http::header::ORIGIN,
        "https://attacker.example"
            .parse()
            .expect("a foreign Origin"),
    );
    assert!(
        require(&repeated, cp).is_err(),
        "a repeated Origin fails closed instead of looking absent"
    );
    let mut unreadable = axum::http::HeaderMap::new();
    hosts(&mut unreadable);
    unreadable.append(
        axum::http::header::ORIGIN,
        axum::http::HeaderValue::from_bytes(b"\xff\xfe").expect("an opaque header value"),
    );
    assert!(
        require(&unreadable, cp).is_err(),
        "a non-UTF-8 Origin fails closed instead of looking absent"
    );
}

#[tokio::test]
async fn require_admin_origin_requires_one_readable_origin_header() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let cp = &fixture._running.hosting.cp;
    let hosts = |map: &mut axum::http::HeaderMap| {
        map.insert(
            axum::http::header::HOST,
            fixture.authority.parse().expect("the Host header"),
        );
    };
    let require = neha_host::control_plane::routes::require_admin_origin;

    let mut absent = axum::http::HeaderMap::new();
    hosts(&mut absent);
    assert!(
        require(&absent, cp).is_err(),
        "an admin request without Origin is refused"
    );
    let mut valid = axum::http::HeaderMap::new();
    hosts(&mut valid);
    valid.insert(
        axum::http::header::ORIGIN,
        fixture.origin.parse().expect("the Origin header"),
    );
    assert!(
        require(&valid, cp).is_ok(),
        "the deployment's own Origin passes"
    );
    let mut repeated = axum::http::HeaderMap::new();
    hosts(&mut repeated);
    repeated.append(
        axum::http::header::ORIGIN,
        fixture.origin.parse().expect("an Origin header"),
    );
    repeated.append(
        axum::http::header::ORIGIN,
        "https://attacker.example"
            .parse()
            .expect("a foreign Origin"),
    );
    assert!(
        require(&repeated, cp).is_err(),
        "a repeated Origin fails closed instead of reading the first"
    );
    let mut unreadable = axum::http::HeaderMap::new();
    hosts(&mut unreadable);
    unreadable.append(
        axum::http::header::ORIGIN,
        axum::http::HeaderValue::from_bytes(b"\xff\xfe").expect("an opaque header value"),
    );
    assert!(
        require(&unreadable, cp).is_err(),
        "a non-UTF-8 Origin fails closed instead of looking absent"
    );
}

#[tokio::test]
async fn a_multi_space_or_email_required_deployment_refuses_desktop_credentials() {
    // A multi-Space deployment resolves a multi-Space, email-required policy.
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .expect("the host store");
    let hosting = Hosting::for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        store,
    );
    let cp = &hosting.cp;
    let token = "A".repeat(43);
    assert!(
        matches!(
            cp.setup_local_desktop_operator(&token, "owner", "Owner", None)
                .await,
            Err(neha_host::HostingError::Forbidden(_))
        ),
        "a multi-Space deployment never issues a passwordless Local Owner"
    );
    assert!(
        cp.refresh_desktop_session_ticket(Id::new(), Id::new())
            .await
            .expect("a ticket refresh")
            .is_none()
    );
    assert!(cp.redeem_browser_handoff(&token).await.is_err());

    // A Local policy that requires an email address refuses the same routes.
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .expect("the host store");
    let mut policy = neha_space::config::DeploymentPolicy::resolve(
        neha_space::config::DeploymentMode::Local,
        false,
        Some(DOMAIN),
        false,
        false,
        None,
    )
    .expect("a Local policy");
    policy.security.require_email = true;
    let hosting = Hosting::for_test_with_policy(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        store,
        policy,
    );
    assert!(matches!(
        hosting
            .cp
            .setup_local_desktop_operator(&token, "owner", "Owner", None)
            .await,
        Err(neha_host::HostingError::Forbidden(_))
    ));
    assert!(
        hosting
            .cp
            .refresh_desktop_session_ticket(Id::new(), Id::new())
            .await
            .expect("a ticket refresh")
            .is_none()
    );
}

#[tokio::test]
async fn a_passkey_alone_withdraws_the_desktop_session_ticket_and_file() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let cp = &fixture._running.hosting.cp;
    let outstanding = cp
        .refresh_desktop_session_ticket(space_id, owner)
        .await
        .expect("a ticket refresh")
        .expect("a fresh ticket");

    register_passkey(&fixture, &cookie).await;

    let me = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(me["has_password"], json!(false));
    assert_eq!(me["has_passkey"], json!(true));
    assert_eq!(me["has_authenticator"], json!(false));
    assert!(
        !ticket_path.exists(),
        "binding a passkey removes the ticket file promptly"
    );
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty(),
        "binding a passkey clears every live ticket"
    );
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none(),
        "a passkey alone withdraws automatic Desktop restore"
    );
}

#[tokio::test]
async fn an_authenticator_alone_withdraws_the_desktop_session_ticket_and_file() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, account) = desktop_setup(&fixture, "Owner").await;
    let owner: Id = serde_json::from_value(account["id"].clone()).expect("an Owner id");
    let space_id = default_space_id(&fixture, &cookie).await;
    let ticket_path = desktop_ticket_path(&fixture, space_id);
    let _cleanup = TicketCleanup(ticket_path.clone());
    let cp = &fixture._running.hosting.cp;
    let outstanding = cp
        .refresh_desktop_session_ticket(space_id, owner)
        .await
        .expect("a ticket refresh")
        .expect("a fresh ticket");

    enable_authenticator(&fixture, &cookie).await;

    let me = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(me["has_password"], json!(false));
    assert_eq!(me["has_authenticator"], json!(true));
    assert_eq!(me["has_passkey"], json!(false));
    assert!(
        !ticket_path.exists(),
        "confirming an Authenticator removes the ticket file promptly"
    );
    assert!(
        cp.auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .expect("the ticket state")
            .is_empty(),
        "confirming an Authenticator clears every live ticket"
    );
    let refused = desktop_post(
        &fixture,
        "/api/host/session/desktop",
        None,
        json!({"ticket": outstanding}),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cp.refresh_desktop_session_ticket(space_id, owner)
            .await
            .expect("a ticket refresh")
            .is_none(),
        "a confirmed Authenticator alone withdraws automatic Desktop restore"
    );
}

#[tokio::test]
async fn a_desktop_setup_uses_the_computer_name_sent_by_the_shell() {
    let fixture =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let response = desktop_post(
        &fixture,
        "/api/host/setup/desktop",
        None,
        json!({
            "token": setup_token(&fixture),
            "username": "owner",
            "display_name": "Owner",
            "space_name": "  Alice's MacBook Pro  ",
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response, "neha_host");
    let config: Value = fixture
        .get("/api/host/config", Some(&cookie))
        .await
        .json()
        .await
        .expect("the Local deployment config");
    assert_eq!(
        config["space_name"],
        json!("Alice's MacBook Pro"),
        "the Desktop sends the computer name as the first Local Space's name"
    );
}

#[tokio::test]
async fn a_desktop_setup_cleans_or_falls_back_from_an_unusable_machine_name() {
    // A blank, control-only request name falls through to the injected
    // computer name rather than failing setup.
    let injected = SingleFixture::start_with_local_space_name(
        neha_space::config::DeploymentMode::Local,
        false,
        true,
        "Studio Mac",
    )
    .await;
    let response = desktop_post(
        &injected,
        "/api/host/setup/desktop",
        None,
        json!({
            "token": setup_token(&injected),
            "username": "owner",
            "display_name": "Owner",
            "space_name": "  \u{7}\n\t ",
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response, "neha_host");
    let config: Value = injected
        .get("/api/host/config", Some(&cookie))
        .await
        .json()
        .await
        .expect("the Local deployment config");
    assert_eq!(config["space_name"], json!("Studio Mac"));

    // Without a computer name or request name, the Owner's display name is
    // the fallback, exactly as a Hosted SingleOrigin Space would name it.
    let plain =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let (cookie, _) = desktop_setup(&plain, "Owner").await;
    let config: Value = plain
        .get("/api/host/config", Some(&cookie))
        .await
        .json()
        .await
        .expect("the Local deployment config");
    assert_eq!(config["space_name"], json!("Owner"));

    // An over-long name with a control character is cleaned and bounded.
    let bounded =
        SingleFixture::start_with_desktop(neha_space::config::DeploymentMode::Local, false).await;
    let response = desktop_post(
        &bounded,
        "/api/host/setup/desktop",
        None,
        json!({
            "token": setup_token(&bounded),
            "username": "owner",
            "display_name": "Owner",
            "space_name": format!("{}\u{1}", "N".repeat(70)),
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response, "neha_host");
    let config: Value = bounded
        .get("/api/host/config", Some(&cookie))
        .await
        .json()
        .await
        .expect("the Local deployment config");
    assert_eq!(config["space_name"], json!("N".repeat(64)));
}
