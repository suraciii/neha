//! An Operator proves mail delivery through the configured gateway.

use super::*;

const MAIL_TEST_PATH: &str = "/api/host/admin/mail/test";
const RECIPIENT: &str = "ops@example.test";

fn mailer(url: &str) -> Mailer {
    Mailer {
        url: url.to_owned(),
        token: None,
        from: "no-reply@neha.test".to_owned(),
    }
}

/// Signs the Operator in as the CLI does: one Host Session used as a Bearer token.
async fn operator_token(fixture: &Fixture, root_cookie: &str) -> String {
    let operator: HostAccount = fixture
        .get("/api/host/me", DOMAIN, Some(root_cookie))
        .await
        .json()
        .await
        .expect("the Operator");
    fixture
        ._running
        .hosting
        .cp
        .issue_host_session(operator.id, "cli", "test")
        .await
        .expect("a CLI session token")
}

async fn post_mail_test(
    fixture: &Fixture,
    token: &str,
    origin: Option<&str>,
    to: &str,
) -> reqwest::Response {
    let mut request = fixture
        .client
        .post(format!("{}{MAIL_TEST_PATH}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .bearer_auth(token)
        .json(&json!({"to": to}));
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    request.send().await.expect("a response")
}

#[tokio::test]
async fn a_member_cannot_send_a_test_message() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(mailer(mail.url())).await;
    let _root_cookie = fixture.set_up().await;
    let (member, _member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let member_token = fixture
        ._running
        .hosting
        .cp
        .issue_host_session(member.id, "cli", "test")
        .await
        .expect("a Member session token");

    let refused = post_mail_test(&fixture, &member_token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(mail.messages().is_empty(), "a refused test sends nothing");
}

#[tokio::test]
async fn a_test_without_the_deployment_origin_is_refused() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(mailer(mail.url())).await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, None, RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        refused.json::<Value>().await.expect("the refusal")["code"],
        json!("forbidden")
    );
    assert!(mail.messages().is_empty(), "a refused test sends nothing");
}

#[tokio::test]
async fn an_unconfigured_mailer_keeps_the_unavailable_answer() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        refused.json::<Value>().await.expect("the refusal"),
        json!({
            "code": "unavailable",
            "message": "email delivery is not configured",
        })
    );
}

#[tokio::test]
async fn a_configured_mailer_delivers_one_test_message() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(mailer(mail.url())).await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let sent = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(sent.status(), StatusCode::OK);
    assert_eq!(
        sent.json::<Value>().await.expect("the answer"),
        json!({"sent": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1, "one test message");
    assert_eq!(messages[0].body["to"], json!(RECIPIENT));
    assert_eq!(
        messages[0].body["subject"],
        json!(format!("Neha mail delivery test ({DOMAIN})"))
    );
}

#[tokio::test]
async fn a_gateway_refusal_becomes_a_sanitized_bad_gateway() {
    let mail = MailServer::start_with(vec![StatusCode::FORBIDDEN]).await;
    let fixture = Fixture::start_with_mailer(mailer(mail.url())).await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    let refused: Value = refused.json().await.expect("the refusal");
    assert_eq!(refused["code"], json!("email_failed"));
    let message = refused["message"].as_str().expect("a message");
    assert!(message.contains("403"), "{message}");
}

#[tokio::test]
async fn an_invalid_address_is_refused_before_delivery() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(mailer(mail.url())).await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, Some(ORIGIN), "not-an-address").await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.expect("the refusal")["code"],
        json!("invalid_email")
    );
    assert!(
        mail.messages().is_empty(),
        "an invalid address sends nothing"
    );
}
