//! Unit tests for Telegram URL policy, multipart encoding, protocol client,
//! strict private-chat filtering, and media-group batching.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::multipart::MultipartForm;
use super::policy::{UrlPolicyError, check_base_url, check_file_path};
use super::{
    InlineButton, InlineKeyboard, MAX_DOWNLOAD_BYTES, MAX_MEDIA_GROUP_FILES, MAX_UPLOAD_BYTES,
    MediaGroupBuffer, TelegramClient, TelegramConfig, parse_file_url,
};
use crate::types::{ChannelError, MediaKind, OutboundMedia};

const TEST_TOKEN: &str = "123456:ABC-SECRET-TOKEN-DO-NOT-LEAK";

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

#[test]
fn policy_permits_only_api_telegram_org_https() {
    assert!(check_base_url("https://api.telegram.org", false).is_ok());
    assert!(check_base_url("https://api.telegram.org/", false).is_ok());

    for (raw, expected) in [
        ("http://api.telegram.org", UrlPolicyError::Scheme),
        ("https://evil.example.com", UrlPolicyError::Host),
        ("https://api.telegram.org.evil.com", UrlPolicyError::Host),
        ("https://sub.api.telegram.org", UrlPolicyError::Host),
        ("https://api.telegram.org:8443", UrlPolicyError::Host),
        (
            "https://user:pass@api.telegram.org",
            UrlPolicyError::UserInfo,
        ),
        ("https://api.telegram.org/bot123", UrlPolicyError::Path),
        ("https://api.telegram.org/?a=1", UrlPolicyError::Query),
        ("https://api.telegram.org/#frag", UrlPolicyError::Fragment),
        ("http://127.0.0.1:8080", UrlPolicyError::Scheme),
    ] {
        assert_eq!(check_base_url(raw, false).unwrap_err(), expected, "{raw}");
    }
    assert!(check_base_url("http://127.0.0.1:8080", true).is_ok());
    assert!(check_base_url("http://localhost:8080", true).is_ok());
    assert_eq!(
        check_base_url("http://192.168.1.5:8080", true).unwrap_err(),
        UrlPolicyError::Scheme
    );
}

#[test]
fn large_images_over_10_mib_fallback_to_send_document() {
    assert_eq!(
        super::client::media_upload_endpoint(MediaKind::Image, "image/png", 1024),
        ("sendPhoto", "photo")
    );
    assert_eq!(
        super::client::media_upload_endpoint(MediaKind::Image, "image/png", 10 * 1024 * 1024 + 1),
        ("sendDocument", "document")
    );
}

#[test]
fn token_with_control_chars_is_rejected() {
    let err = TelegramClient::with_http(
        TelegramConfig {
            api_base: None,
            bot_token: "12345:abc\x07def".to_owned(),
        },
        http_client(),
    )
    .unwrap_err();
    assert!(matches!(err, ChannelError::Config(_)));
}

#[test]
fn policy_rejects_traversal_in_telegram_file_paths() {
    assert_eq!(
        check_file_path("photos/file_42.jpg"),
        Ok("photos/file_42.jpg")
    );
    for bad in [
        "",
        "/etc/passwd",
        "../secret",
        "photos/../secret",
        "photos\\file.jpg",
        "photos/file.jpg?x=1",
        "photos/file.jpg#frag",
        "photos//file.jpg",
    ] {
        assert_eq!(
            check_file_path(bad).unwrap_err(),
            UrlPolicyError::InvalidFilePath,
            "{bad}"
        );
    }
}

#[test]
fn multipart_encodes_fields_and_escapes_filenames() {
    let mut form = MultipartForm::with_boundary("TESTBOUNDARY".to_owned());
    form.text("chat_id", "9988");
    form.file("photo", "my \"pic\"\r\n.png", "image/png", b"\x89PNG\r\n");
    let (content_type, body) = form.finish();
    assert_eq!(content_type, "multipart/form-data; boundary=TESTBOUNDARY");
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains(
        "--TESTBOUNDARY\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n9988\r\n"
    ));
    assert!(text.contains("filename=\"my 'pic'.png\""));
    assert!(text.contains("Content-Type: image/png\r\n\r\n"));
    assert!(text.ends_with("--TESTBOUNDARY--\r\n"));
}

#[test]
fn bot_token_never_leaks_in_debug_output() {
    let config = TelegramConfig {
        api_base: Some("https://api.telegram.org".to_owned()),
        bot_token: TEST_TOKEN.to_owned(),
    };
    assert!(!format!("{config:?}").contains(TEST_TOKEN));
    let client = TelegramClient::with_http(config, http_client()).expect("client");
    assert!(!format!("{client:?}").contains(TEST_TOKEN));
}

#[tokio::test]
async fn client_calls_bot_api_methods_and_filters_private_updates() {
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_post = Arc::clone(&seen);

    let app = Router::new()
        .route(
            "/bot{token}/{method}",
            post(
                move |Path((token, method)): Path<(String, String)>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let seen = Arc::clone(&seen_post);
                    async move {
                        assert_eq!(token, TEST_TOKEN);
                        let ct = headers
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        let body_text = String::from_utf8_lossy(&body).into_owned();
                        seen.lock().unwrap().push((method.clone(), ct.clone()));
                        let reply: Value = match method.as_str() {
                            "getMe" => json!({
                                "ok": true,
                                "result": { "id": 42, "username": "neha_test_bot", "first_name": "Neha" }
                            }),
                            "deleteWebhook" | "setMyCommands" | "answerCallbackQuery" | "sendChatAction" => {
                                json!({ "ok": true, "result": true })
                            }
                            "sendMessage" => {
                                let v: Value = serde_json::from_slice(&body).unwrap();
                                assert_eq!(v["chat_id"], "777");
                                json!({ "ok": true, "result": { "message_id": 101 } })
                            }
                            "editMessageText" => {
                                if body_text.contains("UNCHANGED") {
                                    return (
                                        StatusCode::BAD_REQUEST,
                                        axum::Json(json!({
                                            "ok": false,
                                            "error_code": 400,
                                            "description": "Bad Request: message is not modified"
                                        })),
                                    )
                                        .into_response();
                                }
                                json!({ "ok": true, "result": { "message_id": 101 } })
                            }
                            "sendPhoto" | "sendDocument" | "sendAudio" | "sendVideo" => {
                                assert!(ct.starts_with("multipart/form-data; boundary="));
                                json!({ "ok": true, "result": { "message_id": 202 } })
                            }
                            "getFile" => json!({
                                "ok": true,
                                "result": { "file_id": "f1", "file_path": "voice/v1.ogg", "file_size": 5 }
                            }),
                            "getUpdates" => json!({
                                "ok": true,
                                "result": [
                                    // Group message -> must be dropped (message: None)
                                    {
                                        "update_id": 10,
                                        "message": {
                                            "message_id": 1,
                                            "date": 1700000000,
                                            "chat": { "id": -1001, "type": "supergroup" },
                                            "from": { "id": 777, "is_bot": false },
                                            "text": "group noise"
                                        }
                                    },
                                    // Private message with reply_to_message + voice
                                    {
                                        "update_id": 11,
                                        "message": {
                                            "message_id": 2,
                                            "date": 1700000001,
                                            "chat": { "id": 777, "type": "private" },
                                            "from": { "id": 777, "is_bot": false, "language_code": "zh-hans" },
                                            "reply_to_message": {
                                                "message_id": 1,
                                                "date": 1700000000,
                                                "chat": { "id": 777, "type": "private" },
                                                "text": "original prompt"
                                            },
                                            "voice": { "file_id": "f1", "duration": 12, "file_size": 5 }
                                        }
                                    },
                                    // Private callback_query
                                    {
                                        "update_id": 12,
                                        "callback_query": {
                                            "id": "cbq-1",
                                            "from": { "id": 777, "is_bot": false, "language_code": "en" },
                                            "message": {
                                                "message_id": 101,
                                                "date": 1700000002,
                                                "chat": { "id": 777, "type": "private" }
                                            },
                                            "data": "a:00000000-0000-0000-0000-000000000001:1"
                                        }
                                    }
                                ]
                            }),
                            other => panic!("unexpected method {other}"),
                        };
                        (StatusCode::OK, axum::Json(reply)).into_response()
                    }
                },
            ),
        )
        .route(
            "/file/bot{token}/voice/v1.ogg",
            get(|Path(token): Path<String>| async move {
                assert_eq!(token, TEST_TOKEN);
                (StatusCode::OK, Bytes::from_static(b"OggS!"))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = TelegramClient::with_loopback(
        TelegramConfig {
            api_base: Some(format!("http://{addr}")),
            bot_token: TEST_TOKEN.to_owned(),
        },
        http_client(),
    )
    .expect("client");

    let info = client.get_me().await.unwrap();
    assert_eq!(info.username, "neha_test_bot");
    client.delete_webhook(false).await.unwrap();
    client
        .set_my_commands(&[("status", "Status"), ("stop", "Stop"), ("help", "Help")])
        .await
        .unwrap();

    let keyboard = InlineKeyboard {
        rows: vec![vec![
            InlineButton::callback("Allow", "a:1:1"),
            InlineButton::url("Open", "https://neha.example"),
        ]],
    };
    let msg_id = client
        .send_message("777", "Approve?", Some(&keyboard))
        .await
        .unwrap();
    assert_eq!(msg_id, 101);
    client
        .edit_message_text("777", 101, "Approved", Some(&InlineKeyboard::empty()))
        .await
        .unwrap();
    // "message is not modified" is treated as idempotent Ok(())
    client
        .edit_message_text("777", 101, "UNCHANGED", None)
        .await
        .unwrap();
    client
        .answer_callback_query("cbq-1", Some("Allowed"))
        .await
        .unwrap();
    client.send_chat_action("777", "typing").await.unwrap();

    // Media upload & download
    let uploaded = client
        .send_media(
            "777",
            &OutboundMedia {
                kind: MediaKind::Image,
                name: "chart.png".to_owned(),
                media_type: "image/png".to_owned(),
                bytes: vec![1, 2, 3],
            },
            Some("Chart"),
        )
        .await
        .unwrap();
    assert_eq!(uploaded, 202);

    let updates = client
        .get_updates(None, 0, &["message", "callback_query"])
        .await
        .unwrap();
    assert_eq!(updates.len(), 3);
    assert!(updates[0].message.is_none(), "supergroup must be ignored");
    let voice_msg = updates[1].message.as_ref().expect("private voice message");
    assert_eq!(voice_msg.quoted_text.as_deref(), Some("original prompt"));
    assert_eq!(voice_msg.language_code.as_deref(), Some("zh-hans"));
    assert_eq!(voice_msg.files.len(), 1);
    assert_eq!(voice_msg.files[0].duration_secs, Some(12));
    let file_id = parse_file_url(&voice_msg.files[0].url).expect("tg-file url");
    let downloaded = client
        .download_file(
            file_id,
            MediaKind::Voice,
            Some("voice.ogg".to_owned()),
            Some(5),
        )
        .await
        .unwrap();
    assert_eq!(downloaded.bytes, b"OggS!");
    assert_eq!(downloaded.media_type, "audio/ogg");

    let cb_msg = updates[2].message.as_ref().expect("private callback");
    assert_eq!(cb_msg.external_message_id, "cb:cbq-1");
    let cb = cb_msg.callback.as_ref().expect("callback payload");
    assert_eq!(cb.callback_query_id, "cbq-1");
    assert_eq!(cb.external_message_id, "101");

    // Size limits fail before sending
    let too_large = client
        .send_media(
            "777",
            &OutboundMedia {
                kind: MediaKind::File,
                name: "huge.bin".to_owned(),
                media_type: "application/octet-stream".to_owned(),
                bytes: vec![0; MAX_UPLOAD_BYTES + 1],
            },
            None,
        )
        .await;
    assert!(matches!(too_large, Err(ChannelError::TooLarge)));
    let dl_too_large = client
        .download_file(
            "f1",
            MediaKind::File,
            None,
            Some(MAX_DOWNLOAD_BYTES as u64 + 1),
        )
        .await;
    assert!(matches!(dl_too_large, Err(ChannelError::TooLarge)));

    server.abort();
}

#[tokio::test]
async fn transport_errors_never_leak_bot_token() {
    // Bind and immediately drop a listener so connect fails with ECONNREFUSED.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = TelegramClient::with_loopback(
        TelegramConfig {
            api_base: Some(format!("http://{addr}")),
            bot_token: TEST_TOKEN.to_owned(),
        },
        http_client(),
    )
    .unwrap();
    let err = client.get_me().await.unwrap_err();
    assert!(!err.to_string().contains(TEST_TOKEN), "{err}");
}

#[test]
fn media_group_buffer_merges_caption_and_caps_at_ten_files() {
    let mut buffer = MediaGroupBuffer::default();
    for i in 0..MAX_MEDIA_GROUP_FILES {
        let msg = crate::types::InboundMessage {
            external_message_id: format!("m-{i}"),
            sender_id: "777".to_owned(),
            context_token: Some("777".to_owned()),
            text: (i == 0).then(|| "album caption".to_owned()),
            files: vec![crate::types::InboundMedia {
                kind: MediaKind::Image,
                name: None,
                url: format!("tg-file:f-{i}"),
                aes_key: None,
                encrypted_size: None,
                plain_size: None,
                duration_secs: None,
            }],
            quoted_text: None,
            received_at_ms: 1000 + i as u64,
            callback: None,
            language_code: Some("en".to_owned()),
        };
        let flushed = buffer.push(777, "grp-1".to_owned(), msg, 1000);
        if i + 1 < MAX_MEDIA_GROUP_FILES {
            assert!(flushed.is_none());
        } else {
            let merged = flushed.expect("tenth file flushes immediately");
            assert_eq!(merged.text.as_deref(), Some("album caption"));
            assert_eq!(merged.files.len(), MAX_MEDIA_GROUP_FILES);
        }
    }
    assert!(buffer.is_empty());

    // Smaller group flushes once 500ms elapses.
    for i in 0..2 {
        let msg = crate::types::InboundMessage {
            external_message_id: format!("s-{i}"),
            sender_id: "777".to_owned(),
            context_token: Some("777".to_owned()),
            text: None,
            files: vec![crate::types::InboundMedia {
                kind: MediaKind::Image,
                name: None,
                url: format!("tg-file:s-{i}"),
                aes_key: None,
                encrypted_size: None,
                plain_size: None,
                duration_secs: None,
            }],
            quoted_text: None,
            received_at_ms: 2000 + i as u64,
            callback: None,
            language_code: None,
        };
        assert!(buffer.push(777, "grp-2".to_owned(), msg, 2000).is_none());
    }
    assert!(buffer.flush_due(2499, 500).is_empty());
    let flushed = buffer.flush_due(2500, 500);
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].files.len(), 2);
}
