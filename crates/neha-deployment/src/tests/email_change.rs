//! An Account changes the email address it signs in with.

use super::*;

const REQUEST: &str = "/api/host/email/change/request";
const CONFIRM: &str = "/api/host/email/change/confirm";
const PASSWORD: &str = "correct horse battery";
const OLD_ADDRESS: &str = "owner@example.com";

/// The HTTP-gateway mailer one deployment configures for the fake gateway.
fn mailer(mail: &MailServer) -> Mailer {
    Mailer::http(mail.url(), None, "no-reply@neha.test")
}

/// Computes a test Authenticator code without depending on wall-clock sleeps.
fn totp_code(secret: &str, steps: u64) -> String {
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(
        &seed,
        neha_host::authenticator::unix_now() + steps * neha_host::authenticator::PERIOD_SECS,
    )
}

/// Enables an Authenticator through the real Control Plane routes.
async fn enable_authenticator(fixture: &Fixture, cookie: &str) -> String {
    let started = fixture
        .post(
            "/api/host/authenticator/start",
            DOMAIN,
            Some(cookie),
            json!({}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("Authenticator setup");
    let secret = started["secret"]
        .as_str()
        .expect("the one-time seed")
        .to_owned();
    let confirmed = fixture
        .post(
            "/api/host/authenticator/confirm",
            DOMAIN,
            Some(cookie),
            json!({"code": totp_code(&secret, 0)}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::NO_CONTENT);
    secret
}

/// Asserts one refusal body carries the expected error code and returns it.
async fn refusal(response: reqwest::Response, status: StatusCode, code: &str) -> Value {
    assert_eq!(response.status(), status);
    let body: Value = response.json().await.expect("the refusal");
    assert_eq!(body["code"], json!(code), "{body}");
    body
}

/// Asserts no six-digit word appears in one rendered text.
fn assert_no_code(text: &str) {
    assert!(
        !text
            .split(|character: char| !character.is_ascii_digit())
            .any(|digits| digits.len() == 6),
        "the text carries no six-digit code: {text}"
    );
}

#[tokio::test]
async fn an_unverified_account_changes_its_email_by_code_without_a_notice() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder().mailer(mailer(&mail)).start().await;
    let root_cookie = fixture.set_up().await;

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "new@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);
    assert_eq!(
        requested.json::<Value>().await.expect("the request answer"),
        json!({"sent": true, "account": null})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages[0].body["to"], json!("new@example.com"));
    assert_eq!(
        messages[0].body["subject"],
        json!("Your Neha email change code")
    );
    let code = email_code(&messages[0]);

    let confirmed = fixture
        .post(
            CONFIRM,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "new@example.com", "code": code}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let account = confirmed
        .json::<Value>()
        .await
        .expect("the changed Account");
    assert_eq!(account["email"], json!("new@example.com"));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK,
        "the calling Session stays signed in"
    );
    assert_eq!(
        mail.messages().len(),
        1,
        "an address that was never verified receives no notice"
    );
}

#[tokio::test]
async fn a_verified_account_changes_its_email_and_notifies_the_previous_address() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder().mailer(mailer(&mail)).start().await;
    let root_cookie = fixture.set_up().await;

    // Prove the current address through the real verification flow.
    let verification = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification.status(), StatusCode::OK);
    let messages = wait_for_messages(&mail, 1).await;
    let verification_code = email_code(&messages[0]);
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({"code": verification_code}),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("the verified Account")["email_verified"],
        json!(true)
    );

    let second_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": OLD_ADDRESS, "password": PASSWORD}),
        )
        .await;
    assert_eq!(second_login.status(), StatusCode::OK);
    let second_cookie = session_cookie(&second_login, "__Host-neha_host");
    let (space_host, space_cookie) = fixture.open_space(&second_cookie, "Email Space").await;
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "moved@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);
    assert_eq!(
        requested.json::<Value>().await.expect("the request answer"),
        json!({"sent": true, "account": null})
    );
    let messages = wait_for_messages(&mail, 2).await;
    assert_eq!(messages[1].body["to"], json!("moved@example.com"));
    assert_eq!(
        messages[1].body["subject"],
        json!("Your Neha email change code")
    );
    let code = email_code(&messages[1]);

    let confirmed = fixture
        .post(
            CONFIRM,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "moved@example.com", "code": code}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let account = confirmed
        .json::<Value>()
        .await
        .expect("the changed Account");
    assert_eq!(account["email"], json!("moved@example.com"));
    assert_eq!(
        account["email_verified"],
        json!(true),
        "the address stays proven"
    );

    let messages = wait_for_messages(&mail, 3).await;
    let notice = &messages[2];
    assert_eq!(notice.body["to"], json!(OLD_ADDRESS));
    assert_eq!(
        notice.body["subject"],
        json!("Your Neha email address changed")
    );
    let notice_text = notice.body["text"].as_str().expect("the notice text");
    assert!(notice_text.contains(DOMAIN), "{notice_text}");
    assert!(!notice_text.contains(&code), "{notice_text}");
    assert_no_code(notice_text);
    assert!(
        !notice_text.contains("http://") && !notice_text.contains("https://"),
        "the notice carries no link: {notice_text}"
    );

    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK,
        "the calling Session survives the change"
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&second_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "every other Session ends"
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({"identifier": OLD_ADDRESS, "password": PASSWORD}),
            )
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "the previous address no longer signs in"
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({"identifier": "moved@example.com", "password": PASSWORD}),
            )
            .await
            .status(),
        StatusCode::OK,
        "the new address signs in with the same password"
    );
}

#[tokio::test]
async fn a_taken_address_is_refused_at_request_and_at_confirm() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder().mailer(mailer(&mail)).start().await;
    let root_cookie = fixture.set_up().await;
    fixture.account_cookie("taken@example.com", 1).await;

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "Taken@Example.com", "password": PASSWORD}),
        )
        .await;
    let body = refusal(requested, StatusCode::CONFLICT, "email_taken").await;
    assert_eq!(body["message"], json!("that email is already registered"));

    // The request proves the address is free, but another Account takes it
    // before the confirm. The store's unique constraint decides then.
    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "race@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);
    let messages = wait_for_messages(&mail, 1).await;
    let code = email_code(&messages[0]);
    fixture.account_cookie("race@example.com", 1).await;
    let confirmed = fixture
        .post(
            CONFIRM,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "race@example.com", "code": code}),
        )
        .await;
    refusal(confirmed, StatusCode::CONFLICT, "email_taken").await;
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the unchanged Account");
    assert_eq!(me["email"], json!(OLD_ADDRESS));
}

#[tokio::test]
async fn the_credentials_offered_at_request_must_hold() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let wrong = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next@example.com", "password": "wrong horse battery"}),
        )
        .await;
    let body = refusal(wrong, StatusCode::BAD_REQUEST, "invalid_current_password").await;
    assert_eq!(
        body["message"],
        json!("the current password is not correct")
    );

    let secret = enable_authenticator(&fixture, &root_cookie).await;
    let missing = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next@example.com", "password": PASSWORD}),
        )
        .await;
    refusal(
        missing,
        StatusCode::BAD_REQUEST,
        "invalid_authenticator_code",
    )
    .await;

    let wrong_code = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next@example.com", "password": PASSWORD, "authenticator": "12345"}),
        )
        .await;
    refusal(
        wrong_code,
        StatusCode::BAD_REQUEST,
        "invalid_authenticator_code",
    )
    .await;

    // Both factors hold, so a deployment without email delivery moves the
    // address at once even though the Account was never verified.
    let spent_step = totp_code(&secret, 1);
    let changed = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next@example.com", "password": PASSWORD, "authenticator": spent_step}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);
    let answer: Value = changed.json().await.expect("the changed Account");
    assert_eq!(answer["sent"], json!(false));
    assert_eq!(answer["account"]["email"], json!("next@example.com"));
    assert_eq!(answer["account"]["email_verified"], json!(false));

    // The code's step is spent: the same one cannot authorize another change.
    let reused = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({
                "email": "next-two@example.com",
                "password": PASSWORD,
                "authenticator": spent_step,
            }),
        )
        .await;
    refusal(
        reused,
        StatusCode::BAD_REQUEST,
        "invalid_authenticator_code",
    )
    .await;

    // The five attempts above consumed the Account's bounded budget, so the
    // next request is refused before any proof work.
    let exhausted = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next-three@example.com", "password": PASSWORD}),
        )
        .await;
    refusal(exhausted, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
}

#[tokio::test]
async fn a_deployment_without_email_delivery_moves_an_unverified_address_at_once() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "new@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);
    let answer: Value = requested.json().await.expect("the changed Account");
    assert_eq!(answer["sent"], json!(false));
    assert_eq!(answer["account"]["email"], json!("new@example.com"));
    assert_eq!(answer["account"]["email_verified"], json!(false));
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Account");
    assert_eq!(me["email"], json!("new@example.com"));
}

#[tokio::test]
async fn a_deployment_without_email_delivery_refuses_a_verified_address_change() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Account");
    let account: Id = me["id"].as_str().expect("an id").parse().expect("an id");
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(account)
        .await
        .expect("a verified address");

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "new@example.com", "password": PASSWORD}),
        )
        .await;
    let body = refusal(requested, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_eq!(body["message"], json!("email delivery is not configured"));
}

#[tokio::test]
async fn a_local_deployment_refuses_both_email_change_routes() {
    let fixture = Fixture::builder()
        .single_space()
        .deployment(neha_space::config::DeploymentMode::Local)
        .start()
        .await;
    let setup_url = fixture
        ._running
        .setup_url()
        .expect("the one-time setup URL");
    let setup_token = reqwest::Url::parse(setup_url)
        .expect("the setup URL")
        .fragment()
        .expect("the setup token")
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": setup_token,
                "username": "owner",
                "display_name": "Owner",
                "password": PASSWORD,
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    let cookie = session_cookie(&setup, "__Host-neha_host");

    for (path, body) in [
        (
            REQUEST,
            json!({"email": "new@example.com", "password": PASSWORD}),
        ),
        (
            CONFIRM,
            json!({"email": "new@example.com", "code": "123456"}),
        ),
    ] {
        let refused = fixture.post(path, DOMAIN, Some(&cookie), body).await;
        let answer = refusal(refused, StatusCode::BAD_REQUEST, "invalid_argument").await;
        assert_eq!(
            answer["message"],
            json!("email invitation registration is unavailable for this deployment"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn hosted_without_require_email_allows_email_bearing_accounts_and_refuses_email_less_accounts()
 {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(mailer(&mail))
        .auth(neha_space::config::AuthConfig {
            password_login: true,
            require_email: Some(false),
            ..neha_space::config::AuthConfig::default()
        })
        .start()
        .await;
    let token = std::fs::read_to_string(fixture._directory.path().join("host/operator-token"))
        .expect("operator token")
        .trim()
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "username": "owner",
                "display_name": "Owner",
                "password": PASSWORD,
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    let no_email_cookie = session_cookie(&setup, "__Host-neha_host");

    // Email-less Account on require_email = false cannot use email-change and
    // is not advertised console.account.email.
    let no_email_config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&no_email_cookie))
        .await
        .json()
        .await
        .expect("config");
    assert_eq!(no_email_config["console"]["account"]["email"], json!(false));
    for (path, body) in [
        (
            REQUEST,
            json!({"email": "new@example.com", "password": PASSWORD}),
        ),
        (
            CONFIRM,
            json!({"email": "new@example.com", "code": "123456"}),
        ),
    ] {
        let refused = fixture
            .post(path, DOMAIN, Some(&no_email_cookie), body)
            .await;
        let answer = refusal(refused, StatusCode::BAD_REQUEST, "invalid_argument").await;
        assert_eq!(
            answer["message"],
            json!("email invitation registration is unavailable for this deployment"),
            "{path}"
        );
    }

    // An Account that carries an email (e.g. from an external provider) on the
    // same require_email = false Hosted deployment CAN change its email.
    let store = fixture._running.hosting.cp.store();
    let hash = neha_host::password::hash_password(PASSWORD).expect("password hash");
    let _email_account = store
        .create_account(OLD_ADDRESS, "Email User", &hash, false, 0)
        .await
        .expect("email-bearing account");
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": OLD_ADDRESS, "password": PASSWORD}),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let email_cookie = session_cookie(&login, "__Host-neha_host");

    let email_config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&email_cookie))
        .await
        .json()
        .await
        .expect("config");
    assert_eq!(email_config["console"]["account"]["email"], json!(true));

    let requested = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&email_cookie),
            json!({"email": "updated@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages[0].body["to"], json!("updated@example.com"));
    let code = email_code(&messages[0]);

    let confirmed = fixture
        .post(
            CONFIRM,
            DOMAIN,
            Some(&email_cookie),
            json!({"email": "updated@example.com", "code": code}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let body: Value = confirmed.json().await.expect("updated account");
    assert_eq!(body["email"], json!("updated@example.com"));
}

#[tokio::test]
async fn the_current_address_is_not_a_change() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let refused = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "OWNER@Example.com", "password": PASSWORD}),
        )
        .await;
    let body = refusal(refused, StatusCode::BAD_REQUEST, "email_unchanged").await;
    assert_eq!(body["message"], json!("that is already your email"));
}

#[tokio::test]
async fn a_wrong_confirm_code_changes_nothing() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let refused = fixture
        .post(
            CONFIRM,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "new@example.com", "code": "123456"}),
        )
        .await;
    refusal(refused, StatusCode::BAD_REQUEST, "invalid_email_code").await;
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the unchanged Account");
    assert_eq!(me["email"], json!(OLD_ADDRESS));
}

#[tokio::test]
async fn a_taken_address_is_hidden_until_the_factors_hold() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    fixture.account_cookie("taken@example.com", 1).await;

    let wrong = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "taken@example.com", "password": "wrong horse battery"}),
        )
        .await;
    refusal(wrong, StatusCode::BAD_REQUEST, "invalid_current_password").await;

    let missing = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "taken@example.com"}),
        )
        .await;
    refusal(missing, StatusCode::BAD_REQUEST, "invalid_current_password").await;

    let proved = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "taken@example.com", "password": PASSWORD}),
        )
        .await;
    refusal(proved, StatusCode::CONFLICT, "email_taken").await;
}

/// A Space control seam that refuses every Session-revocation broadcast.
struct FailingSpaceControl;

impl neha_host::control_plane::seam::SpaceControl for FailingSpaceControl {
    fn sync_space_id(
        &self,
        _space_id: Id,
    ) -> neha_host::control_plane::seam::BoxFuture<'_, Result<(), neha_host::HostingError>> {
        Box::pin(async { Ok(()) })
    }

    fn ensure_default_space<'a>(
        &'a self,
        _account: &'a neha_host::HostAccount,
    ) -> neha_host::control_plane::seam::BoxFuture<
        'a,
        Result<neha_host::HostSpace, neha_host::HostingError>,
    > {
        Box::pin(async { unreachable!("the failing seam only broadcasts") })
    }

    fn ensure_default_space_named<'a>(
        &'a self,
        _account: &'a neha_host::HostAccount,
        _requested_name: Option<&'a str>,
    ) -> neha_host::control_plane::seam::BoxFuture<
        'a,
        Result<neha_host::HostSpace, neha_host::HostingError>,
    > {
        Box::pin(async { unreachable!("the failing seam only broadcasts") })
    }

    fn complete_open_onboarding<'a>(
        &'a self,
        _account: &'a neha_host::HostAccount,
        _session: &'a neha_host::HostSession,
    ) -> neha_host::control_plane::seam::BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn enter_space_named<'a>(
        &'a self,
        _account: &'a neha_host::HostAccount,
        _session: &'a neha_host::HostSession,
        _space_id: Id,
        _display_name: Option<&'a str>,
    ) -> neha_host::control_plane::seam::BoxFuture<'a, Result<String, neha_host::HostingError>>
    {
        Box::pin(async { unreachable!("the failing seam only broadcasts") })
    }

    fn ensure_space_open<'a>(
        &'a self,
        _address: &'a str,
    ) -> neha_host::control_plane::seam::BoxFuture<'a, Result<(), neha_host::HostingError>> {
        Box::pin(async { Ok(()) })
    }

    fn notify_account_frozen(
        &self,
        _account: Id,
    ) -> neha_host::control_plane::seam::BoxFuture<'_, Result<(), neha_host::HostingError>> {
        Box::pin(async { Ok(()) })
    }

    fn notify_revoked_sessions<'a>(
        &'a self,
        _space_ids: &'a [Id],
        _revoked: &'a neha_host::store::SessionRevocation,
        _stop_work: bool,
    ) -> neha_host::control_plane::seam::BoxFuture<'a, Result<(), neha_host::HostingError>> {
        Box::pin(async { Err(neha_host::HostingError::NotificationPending) })
    }

    fn record_invitation_changed<'a>(
        &'a self,
        _space_id: Id,
        _caller: Id,
        _command: &'a str,
    ) -> neha_host::control_plane::seam::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn directory_sync_lock(
        &self,
        _space_id: Id,
    ) -> neha_host::control_plane::seam::BoxFuture<'_, Arc<tokio::sync::Mutex<()>>> {
        Box::pin(async { unreachable!("the failing seam only broadcasts") })
    }

    fn clear_directory_sync_pending(&self, _space_id: Id) {}

    fn notify_compute_policy_changed<'a>(
        &'a self,
        _space_ids: &'a [Id],
    ) -> neha_host::control_plane::seam::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn a_committed_direct_change_survives_a_pending_space_notice() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    fixture
        ._running
        .hosting
        .cp
        .install_space_control(Arc::new(FailingSpaceControl));

    let changed = fixture
        .post(
            REQUEST,
            DOMAIN,
            Some(&root_cookie),
            json!({"email": "next@example.com", "password": PASSWORD}),
        )
        .await;
    assert_eq!(
        changed.status(),
        StatusCode::OK,
        "a committed direct change answers its clean success"
    );
    let answer: Value = changed.json().await.expect("the committed answer");
    assert_eq!(answer["sent"], json!(false));
    assert_eq!(answer["account"]["email"], json!("next@example.com"));
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the changed Account");
    assert_eq!(me["email"], json!("next@example.com"));
}
