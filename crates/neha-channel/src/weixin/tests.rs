//! Client tests over an in-process axum server reached through the loopback
//! constructor.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use data_encoding::HEXLOWER;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::client::DOWNLOAD_TIMEOUT;
use super::crypto;
use super::{MAX_MEDIA_BYTES, WeixinClient, WeixinConfig};
use crate::types::{ChannelError, InboundMedia, MediaKind, OutboundMedia, QrStatus};

/// The AES key the media tests share.
const KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

#[derive(Clone, Debug)]
struct Recorded {
    method: Method,
    path: String,
    query: Option<String>,
    headers: HeaderMap,
    body: Bytes,
}

impl Recorded {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("the recorded request body is JSON")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

struct MockResponse {
    status: StatusCode,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay: Option<Duration>,
}

impl MockResponse {
    fn json(status: u16, value: Value) -> Self {
        Self {
            status: StatusCode::from_u16(status).expect("a valid status"),
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(&value).expect("the response body is JSON"),
            delay: None,
        }
    }

    fn ok(value: Value) -> Self {
        Self::json(200, value)
    }

    fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::from_u16(status).expect("a valid status"),
            headers: vec![("content-type".to_owned(), content_type.to_owned())],
            body,
            delay: None,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status: StatusCode::from_u16(status).expect("a valid status"),
            headers: Vec::new(),
            body: Vec::new(),
            delay: None,
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn after(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

#[derive(Clone)]
struct MockState {
    requests: Arc<Mutex<Vec<Recorded>>>,
    responder: Arc<dyn Fn(&Recorded) -> MockResponse + Send + Sync>,
}

struct TestServer {
    base: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("the request log lock").clone()
    }
}

/// A raw TCP server that answers one request with fixed response bytes.
///
/// The in-process axum mock always sends a complete body, so a body that
/// outlives the request timeout or stops before its declared length needs a
/// hand-written response.
struct RawServer {
    base: String,
    task: JoinHandle<()>,
}

impl Drop for RawServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serves one response, then either closes the connection or holds it open
/// without sending the rest of the declared body.
async fn raw_server(head: String, body: Vec<u8>, hold_open: bool) -> RawServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the raw server binds");
    let address = listener.local_addr().expect("the raw server address");
    let task = tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut request = vec![0_u8; 8192];
        let _ = socket.read(&mut request).await;
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(&body).await;
        let _ = socket.flush().await;
        if hold_open {
            // The client's request timeout must fire first.
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
    RawServer {
        base: format!("http://{address}"),
        task,
    }
}

fn raw_client(server: &RawServer) -> WeixinClient {
    WeixinClient::with_loopback(
        WeixinConfig {
            api_base: Some(server.base.clone()),
            cdn_base: None,
            bot_token: Some("bot-token-1".to_owned()),
            channel_version: "9.9.9".to_owned(),
            bot_agent: "Neha".to_owned(),
        },
        no_redirect_client(),
    )
    .expect("the loopback client builds")
}

async fn mock(responder: impl Fn(&Recorded) -> MockResponse + Send + Sync + 'static) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock server binds");
    let address = listener.local_addr().expect("the mock server address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = MockState {
        requests: Arc::clone(&requests),
        responder: Arc::new(responder),
    };
    let router = Router::new().fallback(handle).with_state(state);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer {
        base: format!("http://{address}"),
        requests,
        task,
    }
}

async fn handle(
    State(state): State<MockState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let recorded = Recorded {
        method,
        path: uri.path().to_owned(),
        query: uri.query().map(str::to_owned),
        headers,
        body,
    };
    let mocked = (state.responder)(&recorded);
    state
        .requests
        .lock()
        .expect("the request log lock")
        .push(recorded);
    if let Some(delay) = mocked.delay {
        tokio::time::sleep(delay).await;
    }
    let mut response = Response::builder().status(mocked.status);
    for (name, value) in &mocked.headers {
        response = response.header(name.as_str(), value.as_str());
    }
    response
        .body(Body::from(mocked.body))
        .expect("the mock response builds")
}

fn no_redirect_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the test HTTP client builds")
}

fn client_for(server: &TestServer, token: Option<&str>) -> WeixinClient {
    WeixinClient::with_loopback(
        WeixinConfig {
            api_base: Some(server.base.clone()),
            cdn_base: Some(format!("{}/c2c", server.base)),
            bot_token: token.map(str::to_owned),
            channel_version: "9.9.9".to_owned(),
            bot_agent: "Neha".to_owned(),
        },
        no_redirect_client(),
    )
    .expect("the loopback client builds")
}

fn query_params(recorded: &Recorded) -> Vec<(String, String)> {
    let Some(query) = recorded.query.as_deref() else {
        return Vec::new();
    };
    query
        .split('&')
        .filter_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            Some((percent_decode(name), percent_decode(value)))
        })
        .collect()
}

fn query_param(recorded: &Recorded, name: &str) -> Option<String> {
    query_params(recorded)
        .into_iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn url_query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (percent_decode(key) == name).then(|| percent_decode(value))
        })
        .next()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let digits = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn assert_common_headers(recorded: &Recorded, token: Option<&str>) {
    assert_eq!(recorded.header("content-type"), Some("application/json"));
    assert_eq!(recorded.header("iLink-App-Id"), Some("bot"));
    assert_eq!(recorded.header("iLink-App-ClientVersion"), Some("1"));
    let uin = recorded.header("X-WECHAT-UIN").expect("the UIN header");
    let decoded = STANDARD.decode(uin).expect("the UIN is base64");
    let text = String::from_utf8(decoded).expect("the UIN is text");
    text.parse::<u32>().expect("the UIN is a decimal u32");
    match token {
        Some(token) => {
            assert_eq!(
                recorded.header("AuthorizationType"),
                Some("ilink_bot_token")
            );
            assert_eq!(
                recorded.header("authorization"),
                Some(format!("Bearer {token}").as_str())
            );
        }
        None => {
            assert!(recorded.header("AuthorizationType").is_none());
            assert!(recorded.header("authorization").is_none());
        }
    }
}

fn outbound_image() -> OutboundMedia {
    OutboundMedia {
        kind: MediaKind::Image,
        name: "photo.png".to_owned(),
        media_type: "image/png".to_owned(),
        bytes: b"the image bytes".to_vec(),
    }
}

fn inbound_media(
    server: &TestServer,
    path: &str,
    kind: MediaKind,
    name: Option<&str>,
    key: Option<[u8; 16]>,
) -> InboundMedia {
    InboundMedia {
        kind,
        name: name.map(str::to_owned),
        url: format!("{}{}", server.base, path),
        aes_key: key,
        encrypted_size: None,
        plain_size: None,
        duration_secs: None,
    }
}

#[tokio::test]
async fn request_qr_returns_the_challenge_with_common_headers() {
    let server = mock(|_| {
        MockResponse::ok(json!({
            "qrcode": "qr-cookie-1",
            "qrcode_img_content": "https://example.test/qr/1",
        }))
    })
    .await;
    let client = client_for(&server, None);
    let challenge = client.request_qr().await.expect("the QR challenge");
    assert_eq!(challenge.qrcode, "qr-cookie-1");
    assert_eq!(challenge.content, "https://example.test/qr/1");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.path, "/ilink/bot/get_bot_qrcode");
    assert_eq!(query_param(request, "bot_type").as_deref(), Some("3"));
    assert_common_headers(request, None);
    assert_eq!(request.json(), json!({"local_token_list": []}));
}

#[tokio::test]
async fn poll_qr_follows_wait_scanned_and_confirmed() {
    let polls = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&polls);
    let server = mock(move |_| {
        let poll = counter.fetch_add(1, Ordering::SeqCst);
        match poll {
            0 => MockResponse::ok(json!({"status": "wait"})),
            1 => MockResponse::ok(json!({"status": "scaned"})),
            _ => MockResponse::ok(json!({
                "status": "confirmed",
                "bot_token": "bot-token-1",
                "ilink_bot_id": "bot-1",
                "ilink_user_id": "user-1",
                "baseurl": "https://idc-1.weixin.qq.com",
            })),
        }
    })
    .await;
    let client = client_for(&server, None);
    assert_eq!(
        client.poll_qr("qr cookie+1").await.expect("wait"),
        QrStatus::Wait
    );
    assert_eq!(
        client.poll_qr("qr cookie+1").await.expect("scaned"),
        QrStatus::Scanned
    );
    match client.poll_qr("qr cookie+1").await.expect("confirmed") {
        QrStatus::Confirmed(credentials) => {
            assert_eq!(credentials.bot_token, "bot-token-1");
            assert_eq!(credentials.bot_id, "bot-1");
            assert_eq!(credentials.user_id, "user-1");
            assert_eq!(credentials.base_url, "https://idc-1.weixin.qq.com");
        }
        other => panic!("expected confirmed credentials, got {other:?}"),
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.method, Method::GET);
        assert_eq!(request.path, "/ilink/bot/get_qrcode_status");
        assert_eq!(
            query_param(request, "qrcode").as_deref(),
            Some("qr cookie+1")
        );
        assert_eq!(request.header("iLink-App-Id"), Some("bot"));
        assert_eq!(request.header("iLink-App-ClientVersion"), Some("1"));
        assert!(request.header("authorization").is_none());
        assert!(request.header("AuthorizationType").is_none());
        assert!(request.header("X-WECHAT-UIN").is_none());
        assert!(request.header("content-type").is_none());
    }
}

#[tokio::test]
async fn poll_qr_maps_every_documented_status_and_refuses_a_401() {
    let server = mock(|request| {
        let qrcode = query_param(request, "qrcode").unwrap_or_default();
        match qrcode.as_str() {
            "redirect" => MockResponse::ok(json!({
                "status": "scaned_but_redirect",
                "redirect_host": "idc-9.weixin.qq.com",
            })),
            "bound" => MockResponse::ok(json!({"status": "binded_redirect"})),
            "verify" => MockResponse::ok(json!({"status": "need_verifycode"})),
            "blocked" => MockResponse::ok(json!({"status": "verify_code_blocked"})),
            "expired" => MockResponse::ok(json!({"status": "expired"})),
            "unknown" => MockResponse::ok(json!({"status": "something_new"})),
            "server-error" => MockResponse::status(503),
            "unauthorized" => MockResponse::status(401),
            "rate-limited" => MockResponse::status(429),
            "forbidden" => MockResponse::status(403),
            "not-found" => MockResponse::status(404),
            "business-error" => MockResponse::ok(json!({"status": "wait", "ret": 7})),
            "business-errcode" => MockResponse::ok(json!({"status": "expired", "errcode": 9})),
            "no-status" => MockResponse::ok(json!({"ret": 0})),
            _ => MockResponse::ok(json!({"status": "wait"})),
        }
    })
    .await;
    let client = client_for(&server, None);
    assert_eq!(
        client.poll_qr("redirect").await.expect("redirect"),
        QrStatus::Redirect("idc-9.weixin.qq.com".to_owned())
    );
    assert_eq!(
        client.poll_qr("bound").await.expect("bound"),
        QrStatus::AlreadyBound
    );
    assert_eq!(
        client.poll_qr("verify").await.expect("verify"),
        QrStatus::NeedsVerify
    );
    assert_eq!(
        client.poll_qr("blocked").await.expect("blocked"),
        QrStatus::Blocked
    );
    assert_eq!(
        client.poll_qr("expired").await.expect("expired"),
        QrStatus::Expired
    );
    assert_eq!(
        client.poll_qr("unknown").await.expect("unknown"),
        QrStatus::Unknown("something_new".to_owned())
    );
    assert_eq!(
        client.poll_qr("server-error").await.expect("server error"),
        QrStatus::Wait
    );
    assert!(matches!(
        client.poll_qr("unauthorized").await,
        Err(ChannelError::Http(401))
    ));
    assert!(matches!(
        client.poll_qr("rate-limited").await,
        Err(ChannelError::RateLimited)
    ));
    assert!(matches!(
        client.poll_qr("forbidden").await,
        Err(ChannelError::Http(403))
    ));
    assert!(matches!(
        client.poll_qr("not-found").await,
        Err(ChannelError::Http(404))
    ));
    assert!(matches!(
        client.poll_qr("business-error").await,
        Err(ChannelError::Protocol(_))
    ));
    assert!(matches!(
        client.poll_qr("business-errcode").await,
        Err(ChannelError::Protocol(_))
    ));
    assert!(matches!(
        client.poll_qr("no-status").await,
        Err(ChannelError::Protocol(_))
    ));
}

#[tokio::test]
async fn poll_qr_refuses_a_server_supplied_url_outside_the_host_policy() {
    let server = mock(|request| {
        let qrcode = query_param(request, "qrcode").unwrap_or_default();
        match qrcode.as_str() {
            "bad-base-scheme" => MockResponse::ok(json!({
                "status": "confirmed",
                "bot_token": "bot-token-1",
                "ilink_bot_id": "bot-1",
                "ilink_user_id": "user-1",
                "baseurl": "http://idc-1.weixin.qq.com",
            })),
            "bad-base-host" => MockResponse::ok(json!({
                "status": "confirmed",
                "bot_token": "bot-token-1",
                "ilink_bot_id": "bot-1",
                "ilink_user_id": "user-1",
                "baseurl": "https://evil.example.com",
            })),
            "bad-base-path" => MockResponse::ok(json!({
                "status": "confirmed",
                "bot_token": "bot-token-1",
                "ilink_bot_id": "bot-1",
                "ilink_user_id": "user-1",
                "baseurl": "https://idc-1.weixin.qq.com/ilink",
            })),
            "bad-base-query" => MockResponse::ok(json!({
                "status": "confirmed",
                "bot_token": "bot-token-1",
                "ilink_bot_id": "bot-1",
                "ilink_user_id": "user-1",
                "baseurl": "https://idc-1.weixin.qq.com/?token=1",
            })),
            "bad-redirect-scheme" => MockResponse::ok(json!({
                "status": "scaned_but_redirect",
                "redirect_host": "https://evil.example.com",
            })),
            "bad-redirect-host" => MockResponse::ok(json!({
                "status": "scaned_but_redirect",
                "redirect_host": "evil.example.com",
            })),
            "bad-redirect-path" => MockResponse::ok(json!({
                "status": "scaned_but_redirect",
                "redirect_host": "idc-9.weixin.qq.com/path",
            })),
            _ => MockResponse::ok(json!({"status": "wait"})),
        }
    })
    .await;
    let client = client_for(&server, None);
    for qrcode in [
        "bad-base-scheme",
        "bad-base-host",
        "bad-base-path",
        "bad-base-query",
        "bad-redirect-scheme",
        "bad-redirect-host",
        "bad-redirect-path",
    ] {
        match client.poll_qr(qrcode).await {
            Err(ChannelError::Protocol(message)) => {
                assert!(!message.is_empty(), "{qrcode} produced an empty error");
            }
            other => panic!("{qrcode} was not refused: {other:?}"),
        }
    }
}

#[tokio::test]
async fn poll_qr_treats_an_unreachable_server_as_wait() {
    let reserved = tokio::net::TcpSocket::new_v4().expect("the probe socket opens");
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .expect("the probe socket binds");
    let address = reserved.local_addr().expect("the probe address");
    let client = WeixinClient::with_loopback(
        WeixinConfig {
            api_base: Some(format!("http://{address}")),
            cdn_base: Some(format!("http://{address}/c2c")),
            bot_token: None,
            channel_version: "9.9.9".to_owned(),
            bot_agent: "Neha".to_owned(),
        },
        no_redirect_client(),
    )
    .expect("the loopback client builds");
    assert_eq!(client.poll_qr("qr").await.expect("wait"), QrStatus::Wait);
    drop(reserved);
}

#[tokio::test]
async fn get_updates_parses_every_deliverable_item_and_advances_the_cursor() {
    let server = mock(|request| {
        assert_eq!(request.path, "/ilink/bot/getupdates");
        MockResponse::ok(json!({
            "ret": 0,
            "errcode": 0,
            "get_updates_buf": "cursor-2",
            "longpolling_timeout_ms": 35_000,
            "msgs": [
                {
                    "seq": 11,
                    "message_id": 1001,
                    "from_user_id": "user-1",
                    "context_token": "ctx-1",
                    "create_time_ms": 1_700_000_000_123_u64,
                    "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
                },
                {
                    "seq": 12,
                    "message_id": "1002",
                    "from_user_id": "user-2",
                    "item_list": [{
                        "type": 2,
                        "image_item": {
                            "aeskey": HEXLOWER.encode(&KEY),
                            "mid_size": 4096,
                            "media": {"encrypt_query_param": "image-param"},
                        },
                    }],
                },
                {
                    "seq": 13,
                    "client_id": "client-3",
                    "from_user_id": "user-3",
                    "item_list": [{
                        "type": 4,
                        "file_item": {
                            "media": {"encrypt_query_param": "file-param"},
                            "file_name": "report.pdf",
                            "len": "1234",
                        },
                    }],
                },
                {
                    "seq": 14,
                    "message_id": 1004,
                    "from_user_id": "user-4",
                    "item_list": [{
                        "type": 3,
                        "voice_item": {
                            "text": "voice transcript",
                            "media": {
                                "encrypt_query_param": "voice-param",
                                "aes_key": STANDARD.encode(HEXLOWER.encode(&KEY)),
                            },
                        },
                    }],
                },
                {
                    "seq": 15,
                    "message_id": 1005,
                    "from_user_id": "user-5",
                    "item_list": [{
                        "type": 1,
                        "text_item": {"text": "reply one"},
                        "ref_msg": {"title": "quoted title"},
                    }],
                },
                {
                    "seq": 16,
                    "message_id": 1006,
                    "from_user_id": "user-6",
                    "item_list": [{
                        "type": 1,
                        "text_item": {"text": "reply two"},
                        "ref_msg": {
                            "message_item": {"type": 1, "text_item": {"text": "nested quote"}},
                        },
                    }],
                },
                {
                    "seq": 161,
                    "message_id": 10061,
                    "from_user_id": "user-6",
                    "item_list": [{
                        "type": 1,
                        "text_item": {"text": "reply three"},
                        "ref_msg": {
                            "message_item": {"type": 4, "file_item": {"file_name": "quoted.pdf"}},
                        },
                    }],
                },
                {
                    "seq": 17,
                    "message_id": 1007,
                    "from_user_id": "user-7",
                    "item_list": [{"type": 11, "text_item": {"text": "tool progress"}}],
                },
                {
                    "seq": 99,
                    "from_user_id": "user-9",
                    "item_list": [{"type": 1, "text_item": {"text": "sequential"}}],
                },
                {
                    "seq": 18,
                    "message_id": 1008,
                    "from_user_id": "user-8",
                    "group_id": "group-1",
                    "item_list": [{"type": 1, "text_item": {"text": "group message"}}],
                },
            ],
        }))
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let batch = client
        .get_updates("cursor-1", Duration::from_secs(5))
        .await
        .expect("the update batch");
    assert_eq!(batch.cursor, "cursor-2");
    assert_eq!(batch.longpolling_timeout_ms, Some(35_000));
    assert_eq!(batch.messages.len(), 8);

    let text = &batch.messages[0];
    assert_eq!(text.external_message_id, "1001");
    assert_eq!(text.sender_id, "user-1");
    assert_eq!(text.context_token.as_deref(), Some("ctx-1"));
    assert_eq!(text.text.as_deref(), Some("hello"));
    assert_eq!(text.received_at_ms, 1_700_000_000_123);
    assert!(text.files.is_empty());
    assert_eq!(text.quoted_text, None);

    let image = &batch.messages[1];
    assert_eq!(image.external_message_id, "1002");
    let attached = &image.files[0];
    assert_eq!(attached.kind, MediaKind::Image);
    assert_eq!(attached.aes_key, Some(KEY));
    assert_eq!(attached.encrypted_size, Some(4096));
    assert_eq!(attached.plain_size, None);
    assert!(
        attached
            .url
            .starts_with(&format!("{}/c2c/download?", server.base))
    );
    assert_eq!(
        url_query_param(&attached.url, "encrypted_query_param").as_deref(),
        Some("image-param")
    );

    let file = &batch.messages[2];
    assert_eq!(file.external_message_id, "client-3");
    assert_eq!(file.files[0].kind, MediaKind::File);
    assert_eq!(file.files[0].name.as_deref(), Some("report.pdf"));
    assert_eq!(file.files[0].plain_size, Some(1234));
    assert_eq!(file.files[0].aes_key, None);

    let voice = &batch.messages[3];
    assert_eq!(voice.text.as_deref(), Some("voice transcript"));
    assert!(
        voice.files.is_empty(),
        "a transcript wins over the audio file"
    );

    assert_eq!(
        batch.messages[4].quoted_text.as_deref(),
        Some("quoted title")
    );
    assert_eq!(
        batch.messages[5].quoted_text.as_deref(),
        Some("nested quote")
    );
    assert_eq!(batch.messages[6].quoted_text.as_deref(), Some("quoted.pdf"));
    assert_eq!(batch.messages[7].external_message_id, "seq-99");
    assert!(batch.messages.iter().all(|message| {
        message.sender_id != "user-7"
            && message.sender_id != "user-8"
            && message.text.as_deref() != Some("tool progress")
            && message.text.as_deref() != Some("group message")
    }));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_common_headers(&requests[0], Some("bot-token-1"));
    assert_eq!(
        requests[0].json(),
        json!({
            "get_updates_buf": "cursor-1",
            "base_info": {"channel_version": "9.9.9", "bot_agent": "Neha"},
        })
    );
}

#[tokio::test]
async fn messages_without_a_server_id_get_a_stable_content_digest() {
    let one = |sender: &str, time: u64, text: &str| {
        json!({
            "from_user_id": sender,
            "create_time_ms": time,
            "item_list": [{"type": 1, "text_item": {"text": text}}],
        })
    };
    let server = mock(move |request| {
        let cursor = request.json()["get_updates_buf"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let messages = match cursor.as_str() {
            "same-batch" => vec![
                one("user-1", 1_700_000_000_000, "same"),
                one("user-1", 1_700_000_000_000, "same"),
            ],
            "repeat" => vec![one("user-1", 1_700_000_000_000, "same")],
            "different-content" => vec![one("user-1", 1_700_000_000_000, "other")],
            "different-sender" => vec![one("user-2", 1_700_000_000_000, "same")],
            "different-time" => vec![one("user-1", 1_700_000_000_001, "same")],
            _ => Vec::new(),
        };
        MockResponse::ok(json!({"ret": 0, "msgs": messages}))
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let first = client
        .get_updates("same-batch", Duration::from_secs(5))
        .await
        .expect("the first fallback batch");
    assert_eq!(first.messages.len(), 2);
    let first_id = first.messages[0].external_message_id.clone();
    let second_id = first.messages[1].external_message_id.clone();
    assert!(
        first_id.starts_with("fallback-1700000000000-"),
        "{first_id}"
    );
    assert!(
        second_id.starts_with("fallback-1700000000000-"),
        "{second_id}"
    );
    assert!(!first_id.starts_with("seq-"));
    let digest = first_id
        .strip_prefix("fallback-1700000000000-")
        .expect("the digest suffix");
    assert_eq!(digest.len(), 16);
    assert!(
        digest
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    );

    // The same content at the same position is the same message when it is
    // redelivered; a different position or content is a different message.
    let repeat = client
        .get_updates("repeat", Duration::from_secs(5))
        .await
        .expect("the repeated batch");
    assert_eq!(repeat.messages[0].external_message_id, first_id);
    assert_ne!(second_id, first_id);
    let different_content = client
        .get_updates("different-content", Duration::from_secs(5))
        .await
        .expect("the different-content batch");
    assert_ne!(different_content.messages[0].external_message_id, first_id);
    let different_sender = client
        .get_updates("different-sender", Duration::from_secs(5))
        .await
        .expect("the different-sender batch");
    assert_ne!(different_sender.messages[0].external_message_id, first_id);
    let different_time = client
        .get_updates("different-time", Duration::from_secs(5))
        .await
        .expect("the different-time batch");
    assert_ne!(different_time.messages[0].external_message_id, first_id);
}

#[tokio::test]
async fn get_updates_keeps_the_cursor_and_maps_business_failures() {
    let server = mock(|request| {
        let body = request.json();
        let cursor = body["get_updates_buf"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        match cursor.as_str() {
            "empty" => MockResponse::ok(json!({"ret": 0, "msgs": [], "get_updates_buf": ""})),
            "stale-ret" => MockResponse::ok(json!({"ret": -14})),
            "stale-errcode" => MockResponse::ok(json!({"ret": 0, "errcode": -14})),
            "protocol" => MockResponse::ok(json!({"ret": 7, "errmsg": "nope"})),
            "unauthorized" => MockResponse::status(401),
            "rate-limited" => MockResponse::status(429),
            "slow" => MockResponse::ok(json!({"ret": 0, "msgs": [], "get_updates_buf": "never"}))
                .after(Duration::from_millis(500)),
            _ => MockResponse::ok(json!({"ret": 0, "msgs": []})),
        }
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));

    let batch = client
        .get_updates("empty", Duration::from_secs(5))
        .await
        .expect("the empty batch");
    assert_eq!(batch.cursor, "empty");
    assert!(batch.messages.is_empty());
    assert_eq!(batch.longpolling_timeout_ms, None);

    assert!(matches!(
        client
            .get_updates("stale-ret", Duration::from_secs(5))
            .await,
        Err(ChannelError::StaleToken)
    ));
    assert!(matches!(
        client
            .get_updates("stale-errcode", Duration::from_secs(5))
            .await,
        Err(ChannelError::StaleToken)
    ));
    assert!(matches!(
        client.get_updates("protocol", Duration::from_secs(5)).await,
        Err(ChannelError::Protocol(_))
    ));
    assert!(matches!(
        client
            .get_updates("unauthorized", Duration::from_secs(5))
            .await,
        Err(ChannelError::StaleToken)
    ));
    assert!(matches!(
        client
            .get_updates("rate-limited", Duration::from_secs(5))
            .await,
        Err(ChannelError::RateLimited)
    ));

    let batch = client
        .get_updates("slow", Duration::from_millis(100))
        .await
        .expect("the timed-out batch");
    assert_eq!(batch.cursor, "slow");
    assert!(batch.messages.is_empty());
}

#[tokio::test]
async fn an_authenticated_call_without_a_token_is_a_config_error() {
    let server = mock(|_| MockResponse::ok(json!({"ret": 0}))).await;
    let client = client_for(&server, None);
    assert!(matches!(
        client.get_updates("", Duration::from_secs(1)).await,
        Err(ChannelError::Config(_))
    ));
    assert!(matches!(
        client.send_text("user", "context", "text").await,
        Err(ChannelError::Config(_))
    ));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn send_text_builds_the_reply_body_with_a_unique_client_id() {
    let server = mock(|_| MockResponse::ok(json!({"ret": 0, "errmsg": ""}))).await;
    let client = client_for(&server, Some("bot-token-1"));
    client
        .send_text("user-1", "ctx-1", "hello")
        .await
        .expect("the first send");
    client
        .send_text("user-1", "ctx-1", "again")
        .await
        .expect("the second send");

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let mut client_ids = Vec::new();
    for (request, expected) in requests.iter().zip(["hello", "again"]) {
        assert_eq!(request.method, Method::POST);
        assert_eq!(request.path, "/ilink/bot/sendmessage");
        assert_common_headers(request, Some("bot-token-1"));
        let body = request.json();
        assert_eq!(
            body["base_info"],
            json!({"channel_version": "9.9.9", "bot_agent": "Neha"})
        );
        let message = &body["msg"];
        assert_eq!(message["from_user_id"], "");
        assert_eq!(message["to_user_id"], "user-1");
        assert_eq!(message["context_token"], "ctx-1");
        assert_eq!(message["message_type"], 2);
        assert_eq!(message["message_state"], 2);
        assert_eq!(
            message["item_list"],
            json!([{"type": 1, "text_item": {"text": expected}}])
        );
        let client_id = message["client_id"]
            .as_str()
            .expect("the client id is a string");
        assert!(!client_id.is_empty());
        client_ids.push(client_id.to_owned());
    }
    assert_ne!(client_ids[0], client_ids[1]);
}

#[tokio::test]
async fn send_text_maps_stale_rate_limited_and_protocol_failures() {
    let server = mock(|request| {
        let text = request.json()["msg"]["item_list"][0]["text_item"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        match text.as_str() {
            "stale" => MockResponse::ok(json!({"ret": -14})),
            "unauthorized" => MockResponse::status(401),
            "rate-limited" => MockResponse::status(429),
            "protocol" => MockResponse::ok(json!({"ret": 7, "errmsg": "nope"})),
            "missing-ret" => MockResponse::ok(json!({})),
            _ => MockResponse::ok(json!({"ret": 0})),
        }
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let error = client
        .send_text("user", "context", "stale")
        .await
        .expect_err("a stale token fails");
    assert!(matches!(error, ChannelError::StaleToken));
    assert!(error.is_stale_token());
    assert!(matches!(
        client.send_text("user", "context", "unauthorized").await,
        Err(ChannelError::StaleToken)
    ));
    assert!(matches!(
        client.send_text("user", "context", "rate-limited").await,
        Err(ChannelError::RateLimited)
    ));
    assert!(matches!(
        client.send_text("user", "context", "protocol").await,
        Err(ChannelError::Protocol(_))
    ));
    client
        .send_text("user", "context", "missing-ret")
        .await
        .expect("a response without ret succeeds");
}

#[tokio::test]
async fn typing_ticket_and_status_carry_the_expected_bodies() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getconfig" => MockResponse::ok(json!({"ret": 0, "typing_ticket": "ticket-1"})),
        "/ilink/bot/sendtyping" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    assert_eq!(
        client
            .typing_ticket("user-1", Some("ctx-1"))
            .await
            .expect("the ticket"),
        "ticket-1"
    );
    client
        .set_typing("user-1", "ticket-1", true)
        .await
        .expect("typing on");
    client
        .set_typing("user-1", "ticket-1", false)
        .await
        .expect("typing off");
    client
        .typing_ticket("user-2", None)
        .await
        .expect("a ticket without context");

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].path, "/ilink/bot/getconfig");
    assert_eq!(
        requests[0].json(),
        json!({
            "ilink_user_id": "user-1",
            "context_token": "ctx-1",
            "base_info": {"channel_version": "9.9.9", "bot_agent": "Neha"},
        })
    );
    assert_eq!(requests[1].path, "/ilink/bot/sendtyping");
    assert_eq!(
        requests[1].json(),
        json!({
            "ilink_user_id": "user-1",
            "typing_ticket": "ticket-1",
            "status": 1,
            "base_info": {"channel_version": "9.9.9", "bot_agent": "Neha"},
        })
    );
    assert_eq!(requests[2].json()["status"], 2);
    assert!(requests[3].json().get("context_token").is_none());
}

#[tokio::test]
async fn typing_failures_follow_the_same_error_mapping() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getconfig" => MockResponse::ok(json!({"ret": -14})),
        "/ilink/bot/sendtyping" => MockResponse::ok(json!({"ret": 5})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    assert!(matches!(
        client.typing_ticket("user-1", None).await,
        Err(ChannelError::StaleToken)
    ));
    assert!(matches!(
        client.set_typing("user-1", "ticket", true).await,
        Err(ChannelError::Protocol(_))
    ));
}

#[tokio::test]
async fn send_media_uploads_locally_encrypted_bytes_and_references_them() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param-1"}))
        }
        "/c2c/upload" => MockResponse::status(200).header("x-encrypted-param", "download-param-1"),
        "/ilink/bot/sendmessage" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = outbound_image();
    client
        .send_media("user-1", "ctx-1", &media)
        .await
        .expect("the media send");

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let upload_request = &requests[0];
    assert_eq!(upload_request.path, "/ilink/bot/getuploadurl");
    assert_common_headers(upload_request, Some("bot-token-1"));
    let upload_body = upload_request.json();
    let aeskey = upload_body["aeskey"]
        .as_str()
        .expect("the aeskey is a string");
    let key = crypto::parse_aes_key(aeskey).expect("the aeskey is a key");
    assert_eq!(upload_body["media_type"], 1);
    assert_eq!(upload_body["to_user_id"], "user-1");
    assert_eq!(upload_body["rawsize"], media.bytes.len() as u64);
    assert_eq!(
        upload_body["filesize"],
        crypto::encrypt(&key, &media.bytes).len() as u64
    );
    assert_eq!(upload_body["rawfilemd5"], crypto::md5_hex(&media.bytes));
    assert_eq!(upload_body["no_need_thumb"], true);
    assert_eq!(
        upload_body["base_info"],
        json!({"channel_version": "9.9.9", "bot_agent": "Neha"})
    );
    let filekey = upload_body["filekey"]
        .as_str()
        .expect("the filekey is a string");
    assert!(!filekey.is_empty());

    let cdn_request = &requests[1];
    assert_eq!(cdn_request.method, Method::POST);
    assert_eq!(cdn_request.path, "/c2c/upload");
    assert_eq!(
        cdn_request.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(
        query_param(cdn_request, "encrypted_query_param").as_deref(),
        Some("upload-param-1")
    );
    assert_eq!(
        query_param(cdn_request, "filekey").as_deref(),
        Some(filekey)
    );
    assert_eq!(
        cdn_request.body.as_ref(),
        crypto::encrypt(&key, &media.bytes).as_slice()
    );

    let send_request = &requests[2];
    assert_eq!(send_request.path, "/ilink/bot/sendmessage");
    let item = &send_request.json()["msg"]["item_list"][0];
    assert_eq!(item["type"], 2);
    assert_eq!(
        item["image_item"]["media"]["encrypt_query_param"],
        "download-param-1"
    );
    assert_eq!(
        item["image_item"]["media"]["aes_key"],
        STANDARD.encode(HEXLOWER.encode(&key))
    );
    assert_eq!(item["image_item"]["media"]["encrypt_type"], 1);
    assert_eq!(
        item["image_item"]["mid_size"],
        crypto::encrypt(&key, &media.bytes).len() as u64
    );
    assert!(item["image_item"].get("video_size").is_none());
}

#[tokio::test]
async fn send_media_for_a_file_carries_its_name_and_plaintext_length() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param-2"}))
        }
        "/c2c/upload" => MockResponse::status(200).header("x-encrypted-param", "download-param-2"),
        "/ilink/bot/sendmessage" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = OutboundMedia {
        kind: MediaKind::File,
        name: "report.pdf".to_owned(),
        media_type: "application/pdf".to_owned(),
        bytes: b"the file bytes".to_vec(),
    };
    client
        .send_media("user-2", "ctx-2", &media)
        .await
        .expect("the file send");

    let requests = server.requests();
    assert_eq!(requests[0].json()["media_type"], 3);
    let item = &requests[2].json()["msg"]["item_list"][0];
    assert_eq!(item["type"], 4);
    assert_eq!(item["file_item"]["file_name"], "report.pdf");
    assert_eq!(item["file_item"]["len"], "14");
    assert_eq!(
        item["file_item"]["media"]["encrypt_query_param"],
        "download-param-2"
    );
}

#[tokio::test]
async fn send_media_for_a_video_carries_the_ciphertext_size() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param-3"}))
        }
        "/c2c/upload" => MockResponse::status(200).header("x-encrypted-param", "download-param-3"),
        "/ilink/bot/sendmessage" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = OutboundMedia {
        kind: MediaKind::Video,
        name: "clip.mp4".to_owned(),
        media_type: "video/mp4".to_owned(),
        bytes: b"the video bytes".to_vec(),
    };
    client
        .send_media("user-3", "ctx-3", &media)
        .await
        .expect("the video send");

    let requests = server.requests();
    assert_eq!(requests[0].json()["media_type"], 2);
    let key = crypto::parse_aes_key(
        requests[0].json()["aeskey"]
            .as_str()
            .expect("the aeskey is a string"),
    )
    .expect("the aeskey is a key");
    let ciphertext_len = crypto::encrypt(&key, &media.bytes).len() as u64;
    assert_eq!(requests[0].json()["filesize"], ciphertext_len);

    let item = &requests[2].json()["msg"]["item_list"][0];
    assert_eq!(item["type"], 5);
    assert_eq!(item["video_item"]["video_size"], ciphertext_len);
    assert!(item["video_item"].get("mid_size").is_none());
    assert_eq!(
        item["video_item"]["media"]["encrypt_query_param"],
        "download-param-3"
    );
}

#[tokio::test]
async fn send_media_prefers_a_complete_upload_url() {
    let upload_base = Arc::new(Mutex::new(String::new()));
    let slot = Arc::clone(&upload_base);
    let server = mock(move |request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            let base = slot.lock().expect("the upload base lock").clone();
            assert!(!base.is_empty(), "the test sets the upload base first");
            MockResponse::ok(json!({
                "ret": 0,
                "upload_full_url": format!("{base}/direct/upload?token=abc"),
            }))
        }
        "/direct/upload" => MockResponse::status(200).header("x-encrypted-param", "direct-param"),
        "/ilink/bot/sendmessage" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    *upload_base.lock().expect("the upload base lock") = server.base.clone();

    let client = client_for(&server, Some("bot-token-1"));
    client
        .send_media("user-1", "ctx-1", &outbound_image())
        .await
        .expect("the media send over the complete URL");
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].path, "/direct/upload");
    assert_eq!(query_param(&requests[1], "token").as_deref(), Some("abc"));
    assert_eq!(
        requests[2].json()["msg"]["item_list"][0]["image_item"]["media"]["encrypt_query_param"],
        "direct-param"
    );
}

#[tokio::test]
async fn a_cdn_client_error_fails_immediately() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param"}))
        }
        "/c2c/upload" => MockResponse::status(403),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    assert!(matches!(
        client
            .send_media("user-1", "ctx-1", &outbound_image())
            .await,
        Err(ChannelError::Http(403))
    ));
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn a_cdn_unauthorized_upload_is_one_failed_media_item_not_a_stale_token() {
    let server = mock(|request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param"}))
        }
        "/c2c/upload" => MockResponse::status(401),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let error = client
        .send_media("user-1", "ctx-1", &outbound_image())
        .await
        .expect_err("the CDN refuses the upload");
    assert!(!error.is_stale_token(), "{error:?}");
    assert!(matches!(error, ChannelError::Http(401)), "{error:?}");
    // iLink's own 401 is still a stale login; only the CDN credential is
    // scoped to a single media item.
    let server = mock(|_| MockResponse::status(401)).await;
    let client = client_for(&server, Some("bot-token-1"));
    assert!(matches!(
        client.send_text("user-1", "ctx-1", "hello").await,
        Err(ChannelError::StaleToken)
    ));
}

#[tokio::test]
async fn a_cdn_server_error_is_retried_before_success() {
    let attempts = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&attempts);
    let server = mock(move |request| match request.path.as_str() {
        "/ilink/bot/getuploadurl" => {
            MockResponse::ok(json!({"ret": 0, "upload_param": "upload-param"}))
        }
        "/c2c/upload" => {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                MockResponse::status(500)
            } else {
                MockResponse::status(200).header("x-encrypted-param", "after-retry")
            }
        }
        "/ilink/bot/sendmessage" => MockResponse::ok(json!({"ret": 0})),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    client
        .send_media("user-1", "ctx-1", &outbound_image())
        .await
        .expect("the retried upload succeeds");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn download_decrypts_a_complete_url_and_keeps_the_declared_type() {
    let plaintext = b"decrypted image".to_vec();
    let ciphertext = crypto::encrypt(&KEY, &plaintext);
    let server = mock(move |request| match request.path.as_str() {
        "/media/image" => MockResponse::bytes(200, "image/png; charset=binary", ciphertext.clone()),
        "/media/plain" => MockResponse::bytes(200, "text/plain", b"plain bytes".to_vec()),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));

    let media = inbound_media(
        &server,
        "/media/image",
        MediaKind::Image,
        Some("photo.png"),
        Some(KEY),
    );
    let downloaded = client.download(&media).await.expect("the download");
    assert_eq!(downloaded.bytes, plaintext);
    assert_eq!(downloaded.media_type, "image/png");
    assert_eq!(downloaded.name.as_deref(), Some("photo.png"));

    let media = inbound_media(&server, "/media/plain", MediaKind::File, None, None);
    let downloaded = client.download(&media).await.expect("the plain download");
    assert_eq!(downloaded.bytes, b"plain bytes");
    assert_eq!(downloaded.media_type, "text/plain");
    assert_eq!(downloaded.name, None);

    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn a_cdn_unauthorized_download_is_not_a_stale_token() {
    let server = mock(|_| MockResponse::status(401)).await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = inbound_media(&server, "/media/unauthorized", MediaKind::Image, None, None);
    let error = client.download(&media).await.expect_err("the CDN refuses");
    assert!(!error.is_stale_token(), "{error:?}");
    assert!(matches!(error, ChannelError::Http(401)), "{error:?}");
}

#[test]
fn media_downloads_use_an_explicit_single_request_timeout() {
    assert_eq!(DOWNLOAD_TIMEOUT, Duration::from_secs(60));
}

#[tokio::test]
async fn download_refuses_a_declared_length_above_the_limit() {
    // The mock body sets `Content-Length`; the client must refuse on the
    // declared length before it reads any bytes.
    let body = vec![0_u8; MAX_MEDIA_BYTES + 1];
    let server =
        mock(move |_| MockResponse::bytes(200, "application/octet-stream", body.clone())).await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = inbound_media(&server, "/big", MediaKind::File, None, None);
    assert!(matches!(
        client.download(&media).await,
        Err(ChannelError::TooLarge)
    ));
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn download_does_not_follow_a_redirect() {
    let server = mock(|request| match request.path.as_str() {
        "/media/redirect" => MockResponse::status(302).header("location", "/media/target"),
        "/media/target" => MockResponse::bytes(200, "text/plain", b"followed".to_vec()),
        _ => MockResponse::status(404),
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let media = inbound_media(&server, "/media/redirect", MediaKind::Image, None, None);
    assert!(matches!(
        client.download(&media).await,
        Err(ChannelError::Http(302))
    ));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/media/redirect");
}

#[tokio::test]
async fn the_host_policy_refuses_a_reachable_loopback_base_outside_tests() {
    let server = mock(|_| MockResponse::ok(json!({"ret": 0}))).await;
    let config = WeixinConfig {
        api_base: Some(server.base.clone()),
        cdn_base: Some(format!("{}/c2c", server.base)),
        bot_token: Some("bot-token-1".to_owned()),
        channel_version: "9.9.9".to_owned(),
        bot_agent: "Neha".to_owned(),
    };
    let error = WeixinClient::with_http(config, no_redirect_client())
        .expect_err("a loopback base is refused outside tests");
    assert!(matches!(error, ChannelError::Config(_)));
    assert!(server.requests().is_empty());

    let config = WeixinConfig {
        api_base: Some("http://weixin.qq.com".to_owned()),
        cdn_base: None,
        bot_token: None,
        channel_version: "9.9.9".to_owned(),
        bot_agent: "Neha".to_owned(),
    };
    assert!(matches!(
        WeixinClient::with_http(config, no_redirect_client()),
        Err(ChannelError::Config(_))
    ));

    let config = WeixinConfig {
        api_base: Some("https://weixin.qq.com".to_owned()),
        cdn_base: None,
        bot_token: None,
        channel_version: "9.9.9".to_owned(),
        bot_agent: "Neha".to_owned(),
    };
    WeixinClient::with_http(config, no_redirect_client())
        .expect("a WeChat HTTPS host is permitted");
}

#[tokio::test]
async fn download_refuses_a_url_outside_the_host_policy() {
    let server = mock(|_| MockResponse::ok(json!({"ret": 0}))).await;
    let client = client_for(&server, Some("bot-token-1"));
    for url in [
        "http://169.254.169.254/latest/meta-data",
        "https://evil.example.com/media",
        "https://weixin.qq.com.evil.example.com/media",
    ] {
        let media = InboundMedia {
            kind: MediaKind::File,
            name: None,
            url: url.to_owned(),
            aes_key: None,
            encrypted_size: None,
            plain_size: None,
            duration_secs: None,
        };
        assert!(
            matches!(
                client.download(&media).await,
                Err(ChannelError::Transport(_))
            ),
            "{url} was not refused"
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_updates_keeps_the_cursor_on_a_read_timeout() {
    let server = mock(|_| {
        std::thread::sleep(std::time::Duration::from_millis(400));
        MockResponse::ok(json!({"ret": 0, "get_updates_buf": "new", "msgs": []}))
    })
    .await;
    let client = client_for(&server, Some("bot-token-1"));
    let updates = client
        .get_updates("cursor-1", std::time::Duration::from_millis(80))
        .await
        .expect("a long-poll timeout is normal");
    assert!(updates.messages.is_empty());
    assert_eq!(updates.cursor, "cursor-1");
}

#[tokio::test]
async fn get_updates_surfaces_a_connection_failure() {
    // Port 1 has no listener, so the request fails to connect instead of
    // timing out; the caller must back off rather than spin on an empty page.
    let client = WeixinClient::with_loopback(
        WeixinConfig {
            api_base: Some("http://127.0.0.1:1".to_owned()),
            cdn_base: None,
            bot_token: Some("bot-token-1".to_owned()),
            channel_version: "9.9.9".to_owned(),
            bot_agent: "Neha".to_owned(),
        },
        no_redirect_client(),
    )
    .expect("the loopback client builds");
    let error = client
        .get_updates("", std::time::Duration::from_millis(300))
        .await
        .expect_err("a refused connection is not an empty page");
    assert!(matches!(error, ChannelError::Transport(_)), "{error:?}");
}

#[tokio::test]
async fn get_updates_keeps_the_cursor_when_only_the_body_times_out() {
    let head = "HTTP/1.1 200 OK\r\n\
                content-type: application/json\r\n\
                content-length: 100\r\n\
                connection: close\r\n\r\n"
        .to_owned();
    let server = raw_server(head, Vec::new(), true).await;
    let client = raw_client(&server);
    let updates = client
        .get_updates("cursor-1", Duration::from_millis(100))
        .await
        .expect("a body timeout is a normal empty long-poll");
    assert!(updates.messages.is_empty());
    assert_eq!(updates.cursor, "cursor-1");
}

#[tokio::test]
async fn get_updates_reports_a_broken_body_without_repeating_the_url() {
    let head = "HTTP/1.1 200 OK\r\n\
                content-type: application/json\r\n\
                content-length: 100\r\n\
                connection: close\r\n\r\n"
        .to_owned();
    let server = raw_server(head, b"{\"ret\":0}".to_vec(), false).await;
    let client = raw_client(&server);
    let error = client
        .get_updates("cursor-1", Duration::from_secs(5))
        .await
        .expect_err("a truncated body is not an empty page");
    match error {
        ChannelError::Transport(message) => {
            assert!(!message.contains("127.0.0.1"), "{message}");
            assert!(!message.contains("http"), "{message}");
        }
        other => panic!("expected a transport error, got {other:?}"),
    }
}
