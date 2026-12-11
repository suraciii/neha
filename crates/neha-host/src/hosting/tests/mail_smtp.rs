//! Account email through a native SMTP relay.

use super::super::{MailTransport, SmtpScheme, SmtpUrl};
use super::*;

const MAIL_TEST_PATH: &str = "/api/host/admin/mail/test";
const RECIPIENT: &str = "ops@example.test";

/// The mailer one deployment configures for the fake loopback relay.
fn smtp_mailer(relay: &SmtpServer, from: &str) -> Mailer {
    let relay = SmtpUrl::parse(&relay.url()).expect("the loopback relay URL");
    Mailer::new(MailTransport::Smtp(relay), from)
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

/// The six-digit code a rendered text part carries on its own line.
fn smtp_code(text: &str) -> String {
    text.split("\r\n")
        .map(str::trim)
        .find(|line| line.len() == 6 && line.bytes().all(|byte| byte.is_ascii_digit()))
        .expect("the six-digit code")
        .to_owned()
}

#[tokio::test]
async fn a_code_message_reaches_the_relay_with_its_envelope_and_parts() {
    let relay = SmtpServer::start().await;
    let fixture =
        Fixture::start_with_mailer(smtp_mailer(&relay, "Neha <no-reply@neha.test>")).await;
    let root_cookie = fixture.set_up().await;
    let requested = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);

    let deliveries = wait_for_recorded(1, || relay.deliveries()).await;
    assert_eq!(deliveries.len(), 1, "one message");
    let delivery = &deliveries[0];
    assert_eq!(delivery.from, "no-reply@neha.test", "the envelope sender");
    assert_eq!(delivery.recipients, vec!["owner@example.com".to_owned()]);
    let data = &delivery.data;
    assert!(
        data.contains("Subject: Your Neha email verification code"),
        "the subject line"
    );
    assert!(
        data.contains("Neha <no-reply@neha.test>"),
        "the From display name"
    );
    assert!(data.contains("Message-ID:"), "a Message-ID header");
    let text_start = data.find("Content-Type: text/plain").expect("a text part");
    let html_start = data.find("Content-Type: text/html").expect("an HTML part");
    assert!(
        text_start < html_start,
        "an alternative body lists the text part first"
    );
    let code = smtp_code(&data[text_start..html_start]);
    assert!(
        data[html_start..].contains(&code),
        "the HTML part carries the same code as the text part"
    );
}

#[tokio::test]
async fn a_refused_recipient_is_a_sanitized_bad_gateway_with_the_smtp_code() {
    let relay = SmtpServer::start_with(SmtpReply::RejectRecipient).await;
    let fixture = Fixture::start_with_mailer(smtp_mailer(&relay, "no-reply@neha.test")).await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    let refused: Value = refused.json().await.expect("the refusal");
    assert_eq!(refused["code"], json!("email_failed"));
    let message = refused["message"].as_str().expect("a message");
    assert!(
        message.contains("550"),
        "the SMTP code reaches the Operator: {message}"
    );
    assert!(
        !message.contains(RECIPIENT),
        "the recipient is scrubbed: {message}"
    );
    assert!(
        relay.deliveries().is_empty(),
        "a refused envelope records no message"
    );
}

#[test]
fn an_smtp_url_states_its_scheme_defaults_and_decoded_credentials() {
    let relay = SmtpUrl::parse("smtps://AKIA%2Fkey:p%40ss@SMTP.Example.COM").expect("a relay URL");
    assert_eq!(relay.scheme, SmtpScheme::ImplicitTls);
    assert_eq!(relay.host, "smtp.example.com", "the host is lowercased");
    assert_eq!(relay.port, 465, "smtps defaults to implicit TLS");
    assert_eq!(relay.username.as_deref(), Some("AKIA/key"));
    assert_eq!(relay.password.as_deref(), Some("p@ss"));

    let relay = SmtpUrl::parse("smtp://smtp.example.com").expect("a relay URL");
    assert_eq!(
        relay.scheme,
        SmtpScheme::StartTls,
        "a public host requires STARTTLS"
    );
    assert_eq!(relay.port, 587, "smtp defaults to the submission port");
    assert_eq!(relay.username, None);
    assert_eq!(relay.password, None);

    let relay = SmtpUrl::parse("smtp://relay.example.com:2525").expect("a relay URL");
    assert_eq!(relay.port, 2525, "an explicit port wins");
}

#[test]
fn only_a_local_relay_may_stay_plaintext() {
    for url in [
        "smtp://127.0.0.1:1025",
        "smtp://localhost:1025",
        "smtp://10.1.2.3:25",
        "smtp://[::1]:1025",
    ] {
        assert_eq!(
            SmtpUrl::parse(url).expect("a local relay").scheme,
            SmtpScheme::Plaintext,
            "{url}"
        );
    }
    assert_eq!(
        SmtpUrl::parse("smtp://mail.example.com:25")
            .expect("a public relay")
            .scheme,
        SmtpScheme::StartTls
    );
}

#[test]
fn a_malformed_relay_url_is_refused_without_echoing_its_credentials() {
    assert!(
        SmtpUrl::parse("http://smtp.example.com").is_err(),
        "only smtp and smtps are relay schemes"
    );
    assert!(
        SmtpUrl::parse("smtp://").is_err(),
        "a relay host is required"
    );
    let error =
        SmtpUrl::parse("http://user:relay-secret@smtp.example.com").expect_err("a refused scheme");
    assert!(!error.contains("relay-secret"), "{error}");
    assert!(!error.contains("smtp.example.com"), "{error}");
}
