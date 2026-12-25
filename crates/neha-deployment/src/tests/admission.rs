//! Admission policy (invite-only vs. open registration), passwordless Email OTP,
//! verified-email initial credit gating, and reusable Space invitations.

use super::*;

fn otp_totp_code(secret: &str, steps: u64) -> String {
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(
        &seed,
        neha_host::authenticator::unix_now() + steps * neha_host::authenticator::PERIOD_SECS,
    )
}

async fn start_mail_capture() -> (Mailer, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let mail_calls = Arc::clone(&calls);
    let router = Router::new().route(
        "/mail",
        post(move |Json(body): Json<Value>| {
            let calls = Arc::clone(&mail_calls);
            async move {
                calls.lock().unwrap().push(body);
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a mail listener");
    let address = listener.local_addr().expect("a mail address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (
        Mailer::http(format!("http://{address}/mail"), None, "no-reply@neha.test"),
        calls,
        task,
    )
}

#[tokio::test]
async fn open_registration_and_admission_toggle_work_in_multi_and_single_space() {
    // 1. Multi-Space: closed by default, toggleable by Operator, lands open sign-up on guided first-Space creation.
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let initial_cfg = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(initial_cfg["registration_mode"], json!("invite_only"));
    assert_eq!(initial_cfg["email_otp_enabled"], json!(false));

    let closed = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "email": "blocked@example.com",
                "display_name": "Blocked",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(closed.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        closed.json::<Value>().await.expect("closed error")["code"],
        json!("registration_closed")
    );

    // Non-operator cannot read or update admission policy.
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 0).await;
    assert_eq!(
        fixture
            .get("/api/host/admin/admission", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/admission",
                DOMAIN,
                Some(&member_cookie),
                json!({ "registration_mode": "open" }),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // Operator opens registration with default Space quota 1.
    let opened = fixture
        .patch(
            "/api/host/admin/admission",
            DOMAIN,
            Some(&root_cookie),
            json!({ "registration_mode": "open", "default_space_quota": 1 }),
        )
        .await;
    assert_eq!(opened.status(), StatusCode::OK);
    let opened_body = opened.json::<Value>().await.expect("admission settings");
    assert_eq!(opened_body["registration_mode"], json!("open"));
    assert_eq!(opened_body["default_space_quota"], json!(1));

    let live_cfg = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(live_cfg["registration_mode"], json!("open"));
    assert_eq!(live_cfg["default_space_quota"], json!(1));

    let registered = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "email": "newcomer@example.com",
                "display_name": "Newcomer",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::CREATED);
    let newcomer_cookie = session_cookie(&registered, "__Host-neha_host");
    let newcomer_body = registered.json::<Value>().await.expect("registered body");
    assert_eq!(newcomer_body["email"], json!("newcomer@example.com"));
    assert_eq!(newcomer_body["space_quota"], json!(1));
    assert!(
        newcomer_body.get("url").is_none() || newcomer_body["url"].is_null(),
        "multi-Space open registration should not silently create a Space: {newcomer_body}"
    );
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&newcomer_cookie))
        .await
        .json::<Value>()
        .await
        .expect("spaces");
    assert_eq!(spaces["spaces"].as_array().unwrap().len(), 0);
    assert_eq!(spaces["suggested_address"], json!("newcomer"));

    // Creating the first Space using the suggested address succeeds and clears suggested_address.
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&newcomer_cookie),
            json!({ "name": "Newcomer's Space", "address": "newcomer" }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let spaces_after = fixture
        .get("/api/host/spaces", DOMAIN, Some(&newcomer_cookie))
        .await
        .json::<Value>()
        .await
        .expect("spaces after create");
    assert_eq!(spaces_after["spaces"].as_array().unwrap().len(), 1);
    assert!(spaces_after.get("suggested_address").is_none());

    // 2. Single-Space: Owner (Operator) switches to open; new Users join the default Space with display-name disambiguation.
    let single = Fixture::builder()
        .single_space()
        .deployment(neha_space::config::DeploymentMode::Local)
        .start()
        .await;
    let setup_url = single._running.setup_url().expect("setup URL");
    let setup_token = reqwest::Url::parse(setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let owner_setup = single
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": setup_token,
                "username": "owner",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(owner_setup.status(), StatusCode::OK);
    let owner_cookie = session_cookie(&owner_setup, "__Host-neha_host");

    assert_eq!(
        single
            .post(
                "/api/host/register",
                DOMAIN,
                None,
                json!({
                    "username": "alex1",
                    "display_name": "Alex",
                    "password": "correct horse battery",
                }),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        single
            .patch(
                "/api/host/admin/admission",
                DOMAIN,
                Some(&owner_cookie),
                json!({ "registration_mode": "open" }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    for (username, display_name) in [("alex1", "Alex"), ("alex2", "Alex")] {
        let reg = single
            .post(
                "/api/host/register",
                DOMAIN,
                None,
                json!({
                    "username": username,
                    "display_name": display_name,
                    "password": "correct horse battery",
                }),
            )
            .await;
        assert_eq!(
            reg.status(),
            StatusCode::CREATED,
            "registration for {username}"
        );
    }

    let members = single
        .get("/api/space/members", DOMAIN, Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("members");
    let names: Vec<&str> = members
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["display_name"].as_str())
        .collect();
    assert_eq!(
        names.len(),
        3,
        "owner + two openly registered members: {names:?}"
    );
    assert!(names.contains(&"Alex"));
    assert!(
        names.contains(&"Alex 2"),
        "expected disambiguated name in {names:?}"
    );
}

#[tokio::test]
async fn email_otp_handles_anti_enumeration_totp_passwordless_signup_and_initial_password() {
    let (mailer, calls, mail_task) = start_mail_capture().await;
    let fixture = Fixture::builder().mailer(mailer).start().await;
    let root_cookie = fixture.set_up().await;

    let cfg = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(cfg["email_otp_enabled"], json!(true));
    assert_eq!(cfg["registration_mode"], json!("invite_only"));

    // Configure $5.00 automatic initial credit.
    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/billing/config",
                DOMAIN,
                Some(&root_cookie),
                json!({ "default_initial_credit_micro_usd": 5_000_000 }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    // 1. Anti-enumeration in invite_only: unknown email returns 200 sent:true and delivers no email.
    let unknown_req = fixture
        .post(
            "/api/host/login/code/request",
            DOMAIN,
            None,
            json!({ "email": "stranger@example.com" }),
        )
        .await;
    assert_eq!(unknown_req.status(), StatusCode::OK);
    assert_eq!(
        unknown_req.json::<Value>().await.unwrap(),
        json!({ "sent": true })
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        calls.lock().unwrap().is_empty(),
        "must not send mail to unknown email in invite_only"
    );

    // 2. Existing Account with TOTP enabled still requires TOTP after Email OTP verification.
    let started = fixture
        .post(
            "/api/host/authenticator/start",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .expect("totp start");
    let secret = started["secret"].as_str().unwrap().to_owned();
    assert_eq!(
        fixture
            .post(
                "/api/host/authenticator/confirm",
                DOMAIN,
                Some(&root_cookie),
                json!({ "code": otp_totp_code(&secret, 0) }),
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let owner_otp_req = fixture
        .post(
            "/api/host/login/code/request",
            DOMAIN,
            None,
            json!({ "email": "owner@example.com" }),
        )
        .await;
    assert_eq!(owner_otp_req.status(), StatusCode::OK);
    let sent = wait_for_recorded(1, || calls.lock().unwrap().clone()).await;
    let owner_code = email_code_text(sent[0]["text"].as_str().unwrap());

    let owner_otp_verify = fixture
        .post(
            "/api/host/login/code/verify",
            DOMAIN,
            None,
            json!({ "email": "owner@example.com", "code": owner_code }),
        )
        .await;
    assert_eq!(owner_otp_verify.status(), StatusCode::OK);
    let challenge_body = owner_otp_verify.json::<Value>().await.unwrap();
    assert_eq!(challenge_body["authenticator_required"], json!(true));
    let challenge = challenge_body["challenge"].as_str().unwrap();

    let totp_done = fixture
        .post(
            "/api/host/login/authenticator",
            DOMAIN,
            None,
            json!({ "challenge": challenge, "code": otp_totp_code(&secret, 1) }),
        )
        .await;
    assert_eq!(totp_done.status(), StatusCode::OK);

    // 3. Switch to open registration: unknown email receives OTP, creates passwordless verified Account;
    //    creating its first Space grants the $5 initial credit.
    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/admission",
                DOMAIN,
                Some(&root_cookie),
                json!({ "registration_mode": "open", "default_space_quota": 1 }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    let new_req = fixture
        .post(
            "/api/host/login/code/request",
            DOMAIN,
            None,
            json!({ "email": "fastjoin@example.com" }),
        )
        .await;
    assert_eq!(new_req.status(), StatusCode::OK);
    let sent = wait_for_recorded(2, || calls.lock().unwrap().clone()).await;
    let otp = email_code_text(sent[1]["text"].as_str().unwrap());

    let verified = fixture
        .post(
            "/api/host/login/code/verify",
            DOMAIN,
            None,
            json!({ "email": "fastjoin@example.com", "code": otp }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    let fast_cookie = session_cookie(&verified, "__Host-neha_host");
    let fast_body = verified.json::<Value>().await.unwrap();
    assert_eq!(fast_body["created"], json!(true));
    assert_eq!(fast_body["email_verified"], json!(true));
    assert!(fast_body.get("url").is_none() || fast_body["url"].is_null());

    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&fast_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(me["has_password"], json!(false));

    // Guided first-Space creation receives a verified suggested_address, and
    // the Account received $5.00 initial credit because email was verified via OTP.
    let spaces_before = fixture
        .get("/api/host/spaces", DOMAIN, Some(&fast_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(spaces_before["spaces"].as_array().unwrap().len(), 0);
    let suggested = spaces_before["suggested_address"]
        .as_str()
        .expect("suggested_address for 0-space account with quota");
    assert_eq!(suggested, "fastjoin");

    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&fast_cookie),
            json!({ "name": "Fastjoin's Space", "address": suggested }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let account_id = me["id"].as_str().unwrap();
    let credit = fixture
        .get(
            &format!("/api/host/admin/credits/{account_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(credit["account"]["granted_micro_usd"], json!(5_000_000));

    // Passwordless account refuses password login until it sets its first password.
    for pw in ["", "anything at all"] {
        assert_eq!(
            fixture
                .post(
                    "/api/host/login",
                    DOMAIN,
                    None,
                    json!({ "email": "fastjoin@example.com", "password": pw }),
                )
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    // Setting first password succeeds without current password.
    let set_pw = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&fast_cookie),
            json!({ "new": "brand new secret password" }),
        )
        .await;
    assert_eq!(set_pw.status(), StatusCode::NO_CONTENT);
    let me_after = fixture
        .get("/api/host/me", DOMAIN, Some(&fast_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(me_after["has_password"], json!(true));
    assert_eq!(
        fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({
                    "email": "fastjoin@example.com",
                    "password": "brand new secret password",
                }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    // 4. 5 wrong OTP guesses on a new email exhaust the email_codes 5-attempt cap.
    let brute_req = fixture
        .post(
            "/api/host/login/code/request",
            DOMAIN,
            None,
            json!({ "email": "brute@example.com" }),
        )
        .await;
    assert_eq!(brute_req.status(), StatusCode::OK);
    let sent = wait_for_recorded(3, || calls.lock().unwrap().clone()).await;
    let real_code = email_code_text(sent[2]["text"].as_str().unwrap());
    let wrong_code = different_email_code(&real_code);
    for _ in 0..5 {
        let wrong = fixture
            .post(
                "/api/host/login/code/verify",
                DOMAIN,
                None,
                json!({ "email": "brute@example.com", "code": wrong_code }),
            )
            .await;
        assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    }
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .check_email_code("email_otp", "brute@example.com", &real_code)
            .await
            .expect("check code"),
        "the 5-attempt cap must invalidate the code after 5 wrong guesses"
    );

    mail_task.abort();
}

#[tokio::test]
async fn initial_credit_waits_for_email_verification_when_mailer_is_configured() {
    let (mailer, calls, mail_task) = start_mail_capture().await;
    let fixture = Fixture::builder().mailer(mailer).start().await;
    let root_cookie = fixture.set_up().await;

    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/billing/config",
                DOMAIN,
                Some(&root_cookie),
                json!({ "default_initial_credit_micro_usd": 5_000_000 }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/admission",
                DOMAIN,
                Some(&root_cookie),
                json!({ "registration_mode": "open", "default_space_quota": 2 }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    // Password open registration without email code is rejected when mailer is configured.
    let missing_code = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "email": "unverified@example.com",
                "display_name": "Unverified",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(missing_code.status(), StatusCode::BAD_REQUEST);

    // An existing unverified Account (e.g., Operator created by setup) gets $0 initial credit
    // until it verifies its email address.
    let owner_me = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(owner_me["email_verified"], json!(false));
    let owner_id = owner_me["id"].as_str().unwrap().to_owned();

    let _space = fixture.create_space(&root_cookie, "Owner Space").await;
    let before = fixture
        .get(
            &format!("/api/host/admin/credits/{owner_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(before["account"]["granted_micro_usd"], json!(0));

    // Verifying email grants the one-time $5.00 initial credit to the Account.
    assert_eq!(
        fixture
            .post(
                "/api/host/email/verify/request",
                DOMAIN,
                Some(&root_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let sent = wait_for_recorded(1, || calls.lock().unwrap().clone()).await;
    let code = email_code_text(sent[0]["text"].as_str().unwrap());
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.unwrap()["email_verified"],
        json!(true)
    );

    let after = fixture
        .get(
            &format!("/api/host/admin/credits/{owner_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(after["account"]["granted_micro_usd"], json!(5_000_000));

    mail_task.abort();
}

#[tokio::test]
async fn reusable_space_invitations_enforce_max_uses_and_support_unlimited() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Team").await;
    let space_id = space["id"].as_str().unwrap();
    let address = space["address"].as_str().unwrap();
    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;

    let (_m1, cookie1) = fixture.account_cookie("m1@example.com", 0).await;
    let (_m2, cookie2) = fixture.account_cookie("m2@example.com", 0).await;
    let (_m3, cookie3) = fixture.account_cookie("m3@example.com", 0).await;

    // 1. Bounded multi-use invitation (max_uses = 2).
    let created = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({ "label": "Team batch", "max_uses": 2 }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created_body = created.json::<Value>().await.unwrap();
    assert_eq!(created_body["invitation"]["max_uses"], json!(2));
    assert_eq!(created_body["invitation"]["use_count"], json!(0));
    let token = space_invitation_token(&created_body);
    let inv_id = created_body["invitation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // First member joins -> use_count becomes 1, invitation remains pending.
    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie1),
                json!({ "token": token, "display_name": "Member 1" }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    // Same member re-accepting does not burn a second use.
    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie1),
                json!({ "token": token, "display_name": "Member 1" }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let listed = fixture
        .get("/api/space/invitations", &host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == inv_id)
        .unwrap();
    assert_eq!(row["use_count"], json!(1));
    assert_eq!(row["max_uses"], json!(2));
    assert_eq!(row["status"], json!("pending"));

    // Second member joins -> invitation exhausted (use_count == 2, used_at set).
    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie2),
                json!({ "token": token, "display_name": "Member 2" }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    // Third member is rejected.
    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie3),
                json!({ "token": token, "display_name": "Member 3" }),
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    // 2. Unlimited invitation (max_uses = 0) admits m3 until revoked.
    let unlimited = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({ "label": "Open cohort", "max_uses": 0 }),
        )
        .await;
    assert_eq!(unlimited.status(), StatusCode::OK);
    let unlimited_body = unlimited.json::<Value>().await.unwrap();
    assert_eq!(unlimited_body["invitation"]["max_uses"], json!(0));
    let unlim_token = space_invitation_token(&unlimited_body);
    let unlim_id = unlimited_body["invitation"]["id"].as_str().unwrap();

    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie3),
                json!({ "token": unlim_token, "display_name": "Member 3" }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    // Still pending after 1 use -> revoking succeeds and blocks further accepts.
    assert_eq!(
        fixture
            .post(
                &format!("/api/space/invitations/{unlim_id}/revoke"),
                &host,
                Some(&space_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let (_m4, cookie4) = fixture.account_cookie("m4@example.com", 0).await;
    assert_eq!(
        fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&cookie4),
                json!({ "token": unlim_token, "display_name": "Member 4" }),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn zero_quota_account_with_pending_invitation_defaults_console_to_invitations() {
    let (mailer, _calls, mail_task) = start_mail_capture().await;
    let fixture = Fixture::builder().mailer(mailer).start().await;
    let owner_cookie = fixture.set_up().await;

    // Owner creates one Space and enters it to send a direct invitation.
    let space = fixture.create_space(&owner_cookie, "Team").await;
    let space_id = space["id"].as_str().unwrap();
    let address = space["address"].as_str().unwrap();
    let (host, space_cookie) = fixture.enter_space(&owner_cookie, space_id, address).await;

    // Verified zero-quota member with no Spaces yet.
    let (member, member_cookie) = fixture.account_cookie("invitee@example.com", 0).await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(member.id)
        .await
        .unwrap();

    // Without pending invitations, default_section is "spaces".
    let before = fixture
        .get("/api/host/config", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(before["console"]["default_section"], json!("spaces"));

    // Send a direct invitation to the zero-quota member.
    let invited = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({ "recipient": "invitee@example.com" }),
        )
        .await;
    assert_eq!(invited.status(), StatusCode::OK);
    let invite_id = invited.json::<Value>().await.unwrap()["invitation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Now the zero-quota, 0-Space account defaults to "invitations".
    let with_pending = fixture
        .get("/api/host/config", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        with_pending["console"]["default_section"],
        json!("invitations")
    );
    assert_eq!(
        with_pending["console"]["invitations"]["pending_count"],
        json!(1)
    );

    // After accepting the invitation, the account belongs to a Space and defaults back to "spaces".
    let accepted = fixture
        .post(
            &format!("/api/host/space-invitations/received/{invite_id}/accept"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let after = fixture
        .get("/api/host/config", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(after["console"]["default_section"], json!("spaces"));
    mail_task.abort();
}

#[tokio::test]
async fn open_registration_with_existing_account_otp_reports_email_taken_without_enumeration() {
    let (mailer, calls, mail_task) = start_mail_capture().await;
    let fixture = Fixture::builder().mailer(mailer).start().await;
    let root_cookie = fixture.set_up().await;

    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/admission",
                DOMAIN,
                Some(&root_cookie),
                json!({ "registration_mode": "open", "default_space_quota": 1 }),
            )
            .await
            .status(),
        StatusCode::OK
    );

    let (_existing, _existing_cookie) = fixture.account_cookie("existing@example.com", 1).await;

    // Request an email OTP code for the already-registered address.
    assert_eq!(
        fixture
            .post(
                "/api/host/login/code/request",
                DOMAIN,
                None,
                json!({ "email": "existing@example.com" }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let sent = wait_for_recorded(1, || calls.lock().unwrap().clone()).await;
    let real_code = email_code_text(sent[0]["text"].as_str().unwrap());
    let wrong_code = different_email_code(&real_code);

    // Wrong code still returns invalid_email_code (preserves anti-enumeration).
    let wrong = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "email": "existing@example.com",
                "display_name": "Existing",
                "password": "correct horse battery",
                "code": wrong_code,
            }),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        wrong.json::<Value>().await.unwrap()["code"],
        json!("invalid_email_code")
    );

    // Proving inbox ownership with the real OTP tells the user the email is
    // already registered instead of looping on invalid_email_code.
    let real = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "email": "existing@example.com",
                "display_name": "Existing",
                "password": "correct horse battery",
                "code": real_code,
            }),
        )
        .await;
    assert_eq!(real.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        real.json::<Value>().await.unwrap()["code"],
        json!("forbidden")
    );

    mail_task.abort();
}
