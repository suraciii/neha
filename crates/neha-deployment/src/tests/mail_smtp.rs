//! Account email through a native SMTP relay.

use super::*;
use neha_host::control_plane::mail::{self, MailFailure, MailLocale};
use neha_host::{MailTransport, SmtpScheme, SmtpUrl};

const MAIL_TEST_PATH: &str = "/api/host/admin/mail/test";
const RECIPIENT: &str = "ops@example.test";

/// The mailer one deployment configures for one loopback endpoint.
fn smtp_mailer_for(url: &str, from: &str) -> Mailer {
    let relay = SmtpUrl::parse(url).expect("the loopback relay URL");
    Mailer::new(MailTransport::Smtp(relay), from)
}

/// The mailer one deployment configures for the fake loopback relay.
fn smtp_mailer(relay: &SmtpServer, from: &str) -> Mailer {
    smtp_mailer_for(&relay.url(), from)
}

/// The same relay with userinfo, as a deployment that authenticates does.
fn authenticated_smtp_mailer(relay: &SmtpServer, from: &str) -> Mailer {
    smtp_mailer_for(
        &format!("smtp://relay-user:relay-secret@127.0.0.1:{}", relay.port),
        from,
    )
}

/// Delivers one message without the HTTP surface, so the failure itself is
/// observable.
async fn deliver_directly(mailer: &Mailer, to: &str) -> MailFailure {
    let http = mail::build_http_client().expect("a mail client");
    let message = mail::test_message(MailLocale::En, "neha.test");
    mail::deliver(&http, mailer, to, &message)
        .await
        .expect_err("the delivery fails")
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
    let fixture = Fixture::builder()
        .mailer(smtp_mailer(&relay, "Neha <no-reply@neha.test>"))
        .start()
        .await;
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
async fn a_relay_refusal_answers_only_the_generated_diagnostic() {
    let relay = SmtpServer::start_with(SmtpReply::RejectRecipient).await;
    // The relay is configured with a password and its 550 echo names a
    // recipient, a code, and that password. Neither the operator answer nor
    // the log line (which records the same detail) may keep any of them.
    let fixture = Fixture::builder()
        .mailer(authenticated_smtp_mailer(&relay, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let refused = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    let refused: Value = refused.json().await.expect("the refusal");
    assert_eq!(refused["code"], json!("email_failed"));
    let message = refused["message"].as_str().expect("a message");
    assert_eq!(
        message, "mail relay rejected the message with SMTP 550",
        "only the relay's numeric reply code and the generated sentence survive"
    );
    for secret in ["owner@example.test", "123456", "relay-secret", RECIPIENT] {
        assert!(
            !message.contains(secret),
            "the relay's own text leaked {secret}: {message}"
        );
    }
    assert_eq!(
        relay.attempts(),
        1,
        "a permanent SMTP 5xx rejection is not retried"
    );
    assert!(
        relay.deliveries().is_empty(),
        "a refused envelope records no message"
    );
}

#[tokio::test]
async fn a_deferred_reply_names_its_code_and_is_retried_once() {
    let relay = SmtpServer::start_with(SmtpReply::DeferRecipient).await;
    let fixture = Fixture::builder()
        .mailer(smtp_mailer(&relay, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let token = operator_token(&fixture, &root_cookie).await;

    let deferred = post_mail_test(&fixture, &token, Some(ORIGIN), RECIPIENT).await;
    assert_eq!(deferred.status(), StatusCode::BAD_GATEWAY);
    let deferred: Value = deferred.json().await.expect("the refusal");
    assert_eq!(deferred["code"], json!("email_failed"));
    assert_eq!(
        deferred["message"],
        json!("mail relay deferred the message with SMTP 451"),
        "the transient reply keeps its code and the generated outcome"
    );
    assert_eq!(
        relay.attempts(),
        2,
        "a transient SMTP 4xx deferral is retried once"
    );
    assert!(
        relay.deliveries().is_empty(),
        "a deferred envelope records no message"
    );
}

#[tokio::test]
async fn an_unreachable_relay_is_a_connection_failure_without_the_address() {
    // Keep a bound-but-unlistening socket alive so the ephemeral port stays
    // reserved and refuses connections at once without a bind-and-drop race.
    let reserved = tokio::net::TcpSocket::new_v4().expect("a loopback socket");
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .expect("a loopback port");
    let port = reserved.local_addr().expect("the loopback port").port();
    let mailer = smtp_mailer_for(
        &format!("smtp://relay-user:relay-secret@127.0.0.1:{port}"),
        "no-reply@neha.test",
    );

    let failure = deliver_directly(&mailer, RECIPIENT).await;
    let MailFailure::Transport { detail, .. } = failure else {
        panic!("a refused connection is a transport failure");
    };
    assert_eq!(detail, "the mail relay could not be reached (connection)");
    for secret in [
        RECIPIENT.to_owned(),
        "relay-secret".to_owned(),
        "127.0.0.1".to_owned(),
        port.to_string(),
    ] {
        assert!(
            !detail.contains(&secret),
            "the diagnostic names {secret}: {detail}"
        );
    }
    drop(reserved);
}

#[tokio::test]
async fn a_reset_connection_is_a_connection_failure_retried_once() {
    let relay = SmtpServer::start_with(SmtpReply::Disconnect).await;
    let mailer = smtp_mailer(&relay, "no-reply@neha.test");

    let failure = deliver_directly(&mailer, RECIPIENT).await;
    let MailFailure::Transport { detail, .. } = failure else {
        panic!("a reset connection is a transport failure");
    };
    assert_eq!(detail, "the mail relay could not be reached (connection)");
    assert_eq!(relay.attempts(), 2, "a transport failure is retried once");
}

#[test]
fn an_smtp_url_states_its_scheme_defaults_and_decoded_credentials() {
    let relay = SmtpUrl::parse("smtps://AKIA%2Fkey:p%40ss@SMTP.Example.COM").expect("a relay URL");
    assert_eq!(relay.scheme, SmtpScheme::ImplicitTls);
    assert_eq!(relay.host, "smtp.example.com", "the host is lowercased");
    assert_eq!(relay.port, 465, "smtps defaults to implicit TLS");
    assert_eq!(relay.username.as_deref(), Some("AKIA/key"));
    assert_eq!(relay.password.as_deref(), Some("p@ss"));
    let debug = format!("{relay:?}");
    assert!(
        !debug.contains("AKIA/key"),
        "the Debug names no username: {debug}"
    );
    assert!(
        !debug.contains("p@ss"),
        "the Debug names no password: {debug}"
    );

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
fn only_a_loopback_relay_may_stay_plaintext() {
    for url in [
        "smtp://127.0.0.1:1025",
        "smtp://localhost:1025",
        "smtp://[::1]:1025",
    ] {
        assert_eq!(
            SmtpUrl::parse(url).expect("a loopback relay").scheme,
            SmtpScheme::Plaintext,
            "{url}"
        );
    }
    for url in [
        "smtp://10.1.2.3:25",
        "smtp://192.168.1.10:25",
        "smtp://[fd00::1]:25",
        "smtp://mail.example.com:25",
    ] {
        assert_eq!(
            SmtpUrl::parse(url).expect("a non-loopback relay").scheme,
            SmtpScheme::StartTls,
            "only a loopback host may skip TLS: {url}"
        );
    }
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
