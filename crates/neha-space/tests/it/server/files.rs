//! File upload, download, persistence, and storage failures.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_identical_uploads_record_one_file() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let uploads: Vec<_> = (0..8)
        .map(|_| {
            upload(
                &running,
                &token,
                chat,
                "notes.txt",
                "text/plain",
                b"read me".to_vec(),
            )
        })
        .collect();
    let responses = futures_util::future::join_all(uploads).await;
    let mut ids = Vec::new();
    for response in responses {
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let file: Value = response.json().await.unwrap();
        ids.push(serde_json::from_value::<Id>(file["id"].clone()).unwrap());
    }

    assert!(
        ids.windows(2).all(|pair| pair[0] == pair[1]),
        "every upload answers with the same File: {ids:?}"
    );
    let files = file_list(&mut socket, chat).await;
    assert_eq!(files.len(), 1, "{files:?}");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_download_negotiates_cache_without_reading_missing_bytes() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "cache.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let url = format!("{}/api/files/{file}", running.url());
    let client = crate::server::http_client().clone();

    let response = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()[reqwest::header::CONTENT_LENGTH], "3");
    assert_eq!(
        response.headers()[reqwest::header::CONTENT_TYPE],
        "text/plain"
    );
    let etag = response.headers()[reqwest::header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(etag, format!("\"{ABC}\""));
    assert_eq!(
        response.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-cache, no-transform"
    );
    assert_eq!(response.bytes().await.unwrap(), b"abc".as_slice());

    for candidate in [
        etag.to_owned(),
        format!("W/{etag}"),
        format!("\"other\", {etag}"),
        "*".to_owned(),
    ] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header(reqwest::header::IF_NONE_MATCH, candidate)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[reqwest::header::ETAG], etag.as_str());
        assert_eq!(
            response.headers()[reqwest::header::CACHE_CONTROL],
            "private, no-cache, no-transform"
        );
        assert!(response.bytes().await.unwrap().is_empty());
    }
    let separate_fields = client
        .get(&url)
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, "\"other\"")
        .header(reqwest::header::IF_NONE_MATCH, format!("W/{etag}"))
        .send()
        .await
        .unwrap();
    assert_eq!(separate_fields.status(), reqwest::StatusCode::NOT_MODIFIED);

    for candidate in [
        ABC.to_owned(),
        format!("w/{etag}"),
        format!("{etag}extra"),
        format!("\"other, {etag}\""),
    ] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header(reqwest::header::IF_NONE_MATCH, candidate)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            response.headers()[reqwest::header::CACHE_CONTROL],
            "private, no-cache, no-transform"
        );
        assert_eq!(response.bytes().await.unwrap(), b"abc".as_slice());
    }

    let other_api = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(other_api.status(), reqwest::StatusCode::OK);
    assert_eq!(
        other_api.headers()[reqwest::header::CACHE_CONTROL],
        "no-store"
    );

    // A matching validator answers from the immutable record without opening
    // the object. Without one, the same request reaches the missing object.
    std::fs::remove_file(
        running
            .server_home()
            .join("blobs")
            .join(&ABC[..2])
            .join(ABC),
    )
    .unwrap();
    let cached = client
        .get(&url)
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, etag)
        .send()
        .await
        .unwrap();
    assert_eq!(cached.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached.bytes().await.unwrap().is_empty());
    let missing = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn office_preview_without_a_converter_answers_unavailable_before_validation() {
    if neha_computer::document_preview_available() {
        return;
    }
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "broken.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        b"not a zip".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let client = crate::server::http_client().clone();
    for path in [
        format!("{}/api/files/{file}/preview", running.url()),
        format!("{}/api/files/{file}/preview?meta=1", running.url()),
    ] {
        let response = client.get(path).bearer_auth(&token).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            "no converter answers before the invalid archive would be diagnosed"
        );
    }
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn office_preview_only_serves_office_files() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"read me".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let client = crate::server::http_client().clone();
    let response = client
        .get(format!("{}/api/files/{file}/preview", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        response.text().await.unwrap().contains("previewed"),
        "the refusal names the previewable documents"
    );

    let missing = client
        .get(format!("{}/api/files/{}/preview", running.url(), Id::new()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);

    let (_member, member_token) = add_joined_member(&running, "Grace").await;
    let outsider = client
        .get(format!("{}/api/files/{file}/preview", running.url()))
        .bearer_auth(&member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(outsider.status(), reqwest::StatusCode::NOT_FOUND);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn inline_download_only_accepts_safe_images_audio_and_pdfs() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let refused = upload(
        &running,
        &token,
        chat,
        "smuggled.png",
        "image/png; , text/html",
        b"<script>alert(1)</script>".to_vec(),
    )
    .await;
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(file_list(&mut socket, chat).await.is_empty());

    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "pixel.png",
        "Image/PNG; charset=binary",
        b"png".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let url = format!("{}/api/files/{file}", running.url());
    let client = crate::server::http_client().clone();

    let attachment = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(
        attachment.headers()[reqwest::header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''pixel.png"
    );
    assert_eq!(
        attachment.headers()[reqwest::header::CONTENT_TYPE],
        "Image/PNG; charset=binary",
        "an attachment keeps the validated recorded media type"
    );
    let inline_policy = "default-src 'none'; sandbox";
    let pdf_policy =
        "default-src 'none'; object-src 'self'; frame-ancestors 'self'; script-src 'none'";
    assert_ne!(
        attachment
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some(inline_policy),
        "an attachment does not carry the inline sandbox policy"
    );
    for value in ["1", "true"] {
        let inline = client
            .get(&url)
            .bearer_auth(&token)
            .query(&[("inline", value)])
            .send()
            .await
            .unwrap();
        assert_eq!(inline.status(), reqwest::StatusCode::OK);
        assert_eq!(
            inline.headers()[reqwest::header::CONTENT_DISPOSITION],
            "inline; filename*=UTF-8''pixel.png"
        );
        assert_eq!(inline.headers()[reqwest::header::CONTENT_TYPE], "image/png");
        assert_eq!(inline.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            inline
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some(inline_policy)
        );
    }

    for (name, media_type, canonical) in [
        ("clip.mp3", "audio/mpeg", "audio/mpeg"),
        ("alias.mp3", "audio/mp3", "audio/mp3"),
        ("alias.m4a", "audio/m4a", "audio/m4a"),
        ("voice.m4a", "audio/x-m4a; charset=binary", "audio/x-m4a"),
        ("report.pdf", "application/pdf", "application/pdf"),
    ] {
        let uploaded: Value = upload(
            &running,
            &token,
            chat,
            name,
            media_type,
            b"safe inline bytes".to_vec(),
        )
        .await
        .json()
        .await
        .unwrap();
        let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
        let inline = client
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .query(&[("inline", "1")])
            .send()
            .await
            .unwrap();
        assert_eq!(inline.status(), reqwest::StatusCode::OK, "{name}");
        assert_eq!(
            inline.headers()[reqwest::header::CONTENT_DISPOSITION],
            format!("inline; filename*=UTF-8''{name}")
        );
        assert_eq!(
            inline.headers()[reqwest::header::CONTENT_TYPE],
            canonical,
            "{name}"
        );
        assert_eq!(inline.headers()["x-content-type-options"], "nosniff");
        let expected_policy = if canonical == "application/pdf" {
            pdf_policy
        } else {
            inline_policy
        };
        assert_eq!(
            inline
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some(expected_policy),
            "{name}"
        );
        if canonical == "application/pdf" {
            assert_eq!(inline.headers()["x-frame-options"], "SAMEORIGIN", "{name}");
        }

        let etag = inline.headers()["etag"].to_str().unwrap().to_owned();
        let revalidated = client
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .query(&[("inline", "1")])
            .header("if-none-match", etag)
            .send()
            .await
            .unwrap();
        assert_eq!(
            revalidated.status(),
            reqwest::StatusCode::NOT_MODIFIED,
            "{name}"
        );
        assert_eq!(
            revalidated.headers()[reqwest::header::CONTENT_TYPE],
            canonical,
            "{name}"
        );
        assert_eq!(
            revalidated.headers()["x-content-type-options"],
            "nosniff",
            "{name}"
        );
        assert_eq!(
            revalidated
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some(expected_policy),
            "{name}"
        );
        if canonical == "application/pdf" {
            assert_eq!(revalidated.headers()["x-frame-options"], "SAMEORIGIN");
        }

        for (range, status) in [
            ("bytes=0-0", reqwest::StatusCode::PARTIAL_CONTENT),
            ("bytes=999-", reqwest::StatusCode::RANGE_NOT_SATISFIABLE),
        ] {
            let ranged = client
                .get(format!("{}/api/files/{file}", running.url()))
                .bearer_auth(&token)
                .query(&[("inline", "1")])
                .header("range", range)
                .send()
                .await
                .unwrap();
            assert_eq!(ranged.status(), status, "{name} {range}");
            assert_eq!(
                ranged.headers()[reqwest::header::CONTENT_TYPE],
                canonical,
                "{name} {range}"
            );
            assert_eq!(ranged.headers()["x-content-type-options"], "nosniff");
            assert_eq!(
                ranged
                    .headers()
                    .get("content-security-policy")
                    .and_then(|value| value.to_str().ok()),
                Some(expected_policy),
                "{name} {range}"
            );
            if canonical == "application/pdf" {
                assert_eq!(ranged.headers()["x-frame-options"], "SAMEORIGIN");
            }
        }
    }

    for (name, media_type) in [
        ("drawing.svg", "image/svg+xml"),
        ("page.html", "text/html"),
        ("notes.txt", "text/plain"),
    ] {
        let uploaded: Value = upload(
            &running,
            &token,
            chat,
            name,
            media_type,
            b"active content".to_vec(),
        )
        .await
        .json()
        .await
        .unwrap();
        let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
        let refused = client
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .query(&[("inline", "1")])
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST, "{name}");
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["code"], "invalid_argument");

        // The same File still downloads as an attachment.
        let attachment = client
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(attachment.status(), reqwest::StatusCode::OK, "{name}");
        assert_eq!(
            attachment.headers()[reqwest::header::CONTENT_DISPOSITION],
            format!("attachment; filename*=UTF-8''{name}")
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_download_serves_one_byte_range_and_validates_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "digits.txt",
        "text/plain",
        b"0123456789".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let url = format!("{}/api/files/{file}", running.url());
    let client = crate::server::http_client().clone();

    let full = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(full.status(), reqwest::StatusCode::OK);
    assert_eq!(full.headers()["accept-ranges"], "bytes");
    assert_eq!(full.headers()[reqwest::header::CONTENT_LENGTH], "10");
    assert!(full.headers().get("content-range").is_none());
    let etag = full.headers()[reqwest::header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(full.bytes().await.unwrap(), b"0123456789".as_slice());

    for (range, start, end, body) in [
        ("bytes=2-5", 2_u64, 5_u64, "2345"),
        ("bytes=7-", 7, 9, "789"),
        ("bytes=-3", 7, 9, "789"),
        ("bytes=8-100", 8, 9, "89"),
        ("bytes=0-0", 0, 0, "0"),
        ("bytes=-100", 0, 9, "0123456789"),
    ] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header("range", range)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::PARTIAL_CONTENT,
            "{range}"
        );
        assert_eq!(
            response.headers()["content-range"],
            format!("bytes {start}-{end}/10"),
            "{range}"
        );
        assert_eq!(
            response.headers()[reqwest::header::CONTENT_LENGTH],
            body.len().to_string(),
            "{range}"
        );
        assert_eq!(response.headers()["accept-ranges"], "bytes");
        assert_eq!(response.headers()[reqwest::header::ETAG], etag.as_str());
        assert_eq!(
            response.headers()[reqwest::header::CACHE_CONTROL],
            "private, no-cache, no-transform"
        );
        assert_eq!(response.bytes().await.unwrap(), body.as_bytes(), "{range}");
    }

    for range in ["bytes=10-", "bytes=10-20", "bytes=-0"] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header("range", range)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE,
            "{range}"
        );
        assert_eq!(response.headers()["content-range"], "bytes */10");
        assert_eq!(response.headers()["accept-ranges"], "bytes");
        assert_eq!(response.headers()[reqwest::header::ETAG], etag.as_str());
        assert!(response.bytes().await.unwrap().is_empty());
    }

    // Unknown units, malformed syntax, and multi-range requests are ignored:
    // RFC 9110 lets the server answer the whole representation.
    for range in [
        "bytes=5-4",
        "bytes=0-1,3-4",
        "items=0-1",
        "bytes=abc-def",
        "bytes=1-2-3",
        "bytes=10-x",
        "bytes=10-2-3",
    ] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header("range", range)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{range}");
        assert!(response.headers().get("content-range").is_none(), "{range}");
        assert_eq!(response.headers()[reqwest::header::CONTENT_LENGTH], "10");
        assert_eq!(
            response.bytes().await.unwrap(),
            b"0123456789".as_slice(),
            "{range}"
        );
    }

    // A matching validator still wins over a range, even an unsatisfiable one.
    for range in ["bytes=2-5", "bytes=10-"] {
        let response = client
            .get(&url)
            .bearer_auth(&token)
            .header("range", range)
            .header(reqwest::header::IF_NONE_MATCH, &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::NOT_MODIFIED,
            "{range}"
        );
        assert!(response.headers().get("content-range").is_none());
        assert_eq!(response.headers()[reqwest::header::ETAG], etag.as_str());
        assert!(response.bytes().await.unwrap().is_empty());
    }

    // Authentication and missing-File behavior stay the same with a Range.
    let missing = client
        .get(format!("{}/api/files/{}", running.url(), Id::new()))
        .bearer_auth(&token)
        .header("range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
    let anonymous = client
        .get(&url)
        .header("range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), reqwest::StatusCode::UNAUTHORIZED);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_upload_neither_blocks_group_messages_nor_outlives_membership() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (member, member_token) = add_joined_member(&running, "Grace").await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Uploads".to_owned(),
            users: vec![member],
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();

    let start_upload = |body: &'static str, token: String| {
        let url = format!("{}/api/chats/{group}/files", running.url());
        tokio::spawn(async move {
            crate::server::http_client()
                .clone()
                .post(url)
                .query(&[("name", "notes.txt"), ("media_type", "text/plain")])
                .bearer_auth(token)
                .body(body)
                .send()
                .await
                .unwrap()
        })
    };
    let (reached, release) =
        neha_space::test_support::server::pause_next_file_put_for_test(&running);
    let upload = start_upload("first", member_token.clone());
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the upload reaches the blob write");

    let sent = tokio::time::timeout(
        Duration::from_secs(5),
        command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "while the upload writes".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        ),
    )
    .await
    .expect("a Group Message does not wait for the File write");
    assert_eq!(sent["status"], "sent");
    release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(5), upload)
        .await
        .expect("the upload finishes")
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let first: Value = response.json().await.unwrap();
    let file: Id = serde_json::from_value(first["id"].clone()).unwrap();

    let (reached, release) =
        neha_space::test_support::server::pause_next_file_put_for_test(&running);
    let upload = start_upload("second", member_token.clone());
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the second upload reaches the blob write");
    let removed = tokio::time::timeout(
        Duration::from_secs(5),
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupMemberRemove {
                group,
                member: neha::record::GroupMemberRef::User { id: member },
            },
        ),
    )
    .await
    .expect("member removal does not wait for the File write");
    assert_eq!(removed["group"], json!(group));
    release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(5), upload)
        .await
        .expect("the refused upload finishes")
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(file_list(&mut socket, group).await, vec![first.clone()]);

    // Revocation wins over a validator the member already has.
    let downloaded = crate::server::http_client()
        .clone()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(&member_token)
        .header(
            reqwest::header::IF_NONE_MATCH,
            format!("\"{}\"", first["sha256"].as_str().unwrap()),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(downloaded.status(), reqwest::StatusCode::NOT_FOUND);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_uploads_with_its_session_cookie() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    // Sign in the way the browser does, on the host its page is served
    // from: the token arrives as a cookie and the request carries the
    // page's own Origin.
    let signed_in = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let cookie = neha_space::test_support::server::session_cookie(
        &running,
        signed_in["token"].as_str().unwrap(),
    );
    let page = running.browser_url();

    let upload = |origin: String| {
        let cookie = cookie.clone();
        let url = running.browser_url();
        async move {
            crate::server::http_client()
                .clone()
                .post(format!("{url}/api/chats/{chat}/files"))
                .query(&[("name", "notes.txt"), ("media_type", "text/plain")])
                .header("cookie", cookie)
                .header("origin", origin)
                .body("read me")
                .send()
                .await
                .unwrap()
        }
    };

    let accepted = upload(page.clone()).await;
    assert_eq!(accepted.status(), reqwest::StatusCode::OK);
    let file: Value = accepted.json().await.unwrap();
    let id: Id = serde_json::from_value(file["id"].clone()).unwrap();

    let download = crate::server::http_client()
        .clone()
        .get(format!("{page}/api/files/{id}"))
        .header("cookie", cookie.clone())
        .header("origin", page.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::OK);
    assert_eq!(download.bytes().await.unwrap().as_ref(), b"read me");

    let foreign = upload("http://evil.example".to_owned()).await;
    assert_eq!(foreign.status(), reqwest::StatusCode::FORBIDDEN);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_is_sent_with_a_message_and_downloaded() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    // A subscriber receives the record so far, then every new File live.
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { events, .. } = next_frame(&mut socket, None).await else {
        panic!("expected a snapshot");
    };
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::FileAdded)
    );

    let response = upload(
        &running,
        &token,
        chat,
        "hello world.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let first: Value = response.json().await.unwrap();
    let file: Id = serde_json::from_value(first["id"].clone()).unwrap();
    assert_eq!(first["chat"], json!(chat));
    assert_eq!(first["name"], "hello world.txt");
    assert_eq!(first["media_type"], "text/plain");
    assert_eq!(first["size"], 3);
    assert_eq!(first["sha256"], ABC);
    assert_eq!(first["author"]["kind"], "user");
    assert!(first.get("acting").is_none());

    // The same bytes are stored once, however many Files carry them.
    let again: Value = upload(
        &running,
        &token,
        chat,
        "copy.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_ne!(again["id"], first["id"]);
    assert_eq!(again["sha256"], ABC);
    let objects: Vec<_> = std::fs::read_dir(running.server_home().join("blobs").join(&ABC[..2]))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(objects, [std::ffi::OsStr::new(ABC)]);

    // Each upload wrote one event, which the subscriber received live.
    let mut added = Vec::new();
    for summary in [&first, &again] {
        match next_frame(&mut socket, None).await {
            ServerFrame::Event { event } => {
                assert_eq!(json!(event.seq), summary["seq"]);
                added.push(event);
            }
            other => panic!("expected the File's event, got {other:?}"),
        }
    }
    assert!(
        added
            .iter()
            .all(|event| event.kind == EventKind::FileAdded && event.data["sha256"] == ABC)
    );
    assert_eq!(added[0].data["file"], json!(file));
    // The Chat lists the Files in the order they were sent.
    assert_eq!(file_list(&mut socket, chat).await, vec![first, again]);

    // A Message carries the File with no text.
    let (base, provider_task) = scripted_provider(vec![text("Hello from fake")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let sent = send_file(&mut socket, chat, file).await;
    assert_eq!(sent["status"], "succeeded");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(messages[0]["file"], json!(file));
    assert_eq!(messages[0]["text"], "");
    assert!(messages[1]["file"].is_null());

    let response = download(&running, &token, file).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/plain");
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename*=UTF-8''hello%20world.txt"
    );
    assert_eq!(response.bytes().await.unwrap(), b"abc".as_slice());

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_stays_with_the_account_of_its_chat() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let mine: Value = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(mine["id"].clone()).unwrap();

    // Without a session neither route answers.
    let anonymous = crate::server::http_client().clone();
    let route = format!("{}/api/chats/{chat}/files", running.url());
    let upload_anon = anonymous
        .post(&route)
        .query(&[("name", "a.txt"), ("media_type", "text/plain")])
        .body("abc")
        .send()
        .await
        .unwrap();
    assert_eq!(upload_anon.status(), reqwest::StatusCode::UNAUTHORIZED);
    let download_anon = anonymous
        .get(format!("{}/api/files/{file}", running.url()))
        .header(reqwest::header::IF_NONE_MATCH, format!("\"{ABC}\""))
        .send()
        .await
        .unwrap();
    assert_eq!(download_anon.status(), reqwest::StatusCode::UNAUTHORIZED);

    // An unknown Chat is not found.
    let unknown = upload(
        &running,
        &token,
        Id::new(),
        "a.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);

    // Another account may neither write to the Chat nor read its Files.
    let grace = add_joined_account(&running, "Grace").await;
    let foreign = upload(
        &running,
        &grace,
        chat,
        "a.txt",
        "text/plain",
        b"abc".to_vec(),
    )
    .await;
    assert_eq!(foreign.status(), reqwest::StatusCode::NOT_FOUND);
    let foreign = crate::server::http_client()
        .clone()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(&grace)
        .header(reqwest::header::IF_NONE_MATCH, format!("\"{ABC}\""))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), reqwest::StatusCode::NOT_FOUND);
    let mut grace_socket = open_socket(&running, &grace).await;
    assert!(matches!(
        try_command(
            &mut grace_socket,
            Id::new(),
            CommandCall::FileList {
                chat,
                before_seq: None,
                limit: None,
            }
        )
        .await,
        Err((ErrorCode::NotFound, _))
    ));

    // A Message may only carry a File of its own Chat.
    let helper = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Helper".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let helper_chat: Id = serde_json::from_value(helper["chat"]["id"].clone()).unwrap();
    assert!(matches!(
        try_command(
            &mut grace_socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: helper_chat,
                text: String::new(),
                file: Some(file),
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
        Err((ErrorCode::InvalidArgument, _))
    ));

    // Nothing of Grace's attempts reached either Chat.
    assert!(file_list(&mut grace_socket, helper_chat).await.is_empty());
    assert_eq!(file_list(&mut socket, chat).await.len(), 1);
    socket.close(None).await.unwrap();
    grace_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retried_upload_records_one_file() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let first: Value = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"read me".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let retried: Value = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"read me".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();

    // A retry answers with the File it recorded the first time.
    assert_eq!(retried, first);
    assert_eq!(file_list(&mut socket, chat).await, vec![first]);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_the_blob_store_cannot_hold_records_no_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let blobs = running.server_home().join("blobs");
    let writable = std::fs::metadata(&blobs).unwrap().permissions();
    std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o555)).unwrap();
    let refused = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"read me".to_vec(),
    )
    .await;
    std::fs::set_permissions(&blobs, writable).unwrap();

    // The bytes could not be written, so no File is recorded.
    assert_eq!(refused.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
    assert!(file_list(&mut socket, chat).await.is_empty());

    // Once the store can write again the same upload succeeds.
    let stored = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        b"read me".to_vec(),
    )
    .await;
    assert_eq!(stored.status(), reqwest::StatusCode::OK);
    assert_eq!(file_list(&mut socket, chat).await.len(), 1);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_at_the_size_limit_is_kept_and_one_byte_more_is_refused() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    // Exactly the limit is a File, even though it is far larger than the
    // server's default body limit.
    let at_limit: Value = upload(
        &running,
        &token,
        chat,
        "notes.txt",
        "text/plain",
        vec![b'x'; MAX_FILE_BYTES as usize],
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(at_limit["size"], MAX_FILE_BYTES);

    let over = upload(
        &running,
        &token,
        chat,
        "huge.bin",
        "application/octet-stream",
        vec![0; MAX_FILE_BYTES as usize + 1],
    )
    .await;
    assert_eq!(over.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let body: Value = over.json().await.unwrap();
    assert_eq!(body["code"], "invalid_argument");

    for (name, media_type) in [
        ("", "text/plain"),
        (".", "text/plain"),
        ("a/b.txt", "text/plain"),
        ("notes.txt", ""),
        ("notes.txt", "text/plain\n"),
    ] {
        let refused = upload(&running, &token, chat, name, media_type, b"abc".to_vec()).await;
        assert_eq!(
            refused.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{name:?} with {media_type:?}"
        );
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["code"], "invalid_argument");
    }
    let missing_type = crate::server::http_client()
        .clone()
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", "notes.txt")])
        .bearer_auth(&token)
        .body("abc")
        .send()
        .await
        .unwrap();
    assert_eq!(missing_type.status(), reqwest::StatusCode::BAD_REQUEST);

    // Only the File at the limit was recorded or stored.
    assert_eq!(file_list(&mut socket, chat).await, vec![at_limit]);
    let stored = std::fs::read_dir(running.server_home().join("blobs"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_name() != "tmp")
        .count();
    assert_eq!(stored, 1, "the refused upload left no bytes behind");
    let scratch = running.server_home().join("blobs").join("tmp");
    assert!(
        std::fs::read_dir(scratch).map_or(true, |mut entries| entries.next().is_none()),
        "the refused upload left no scratch file"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_run_token_only_reaches_its_own_chat() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let (_, other_chat, _) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let issued = |_run, chat, expires| {
        let run = running.queue_run_for_test(bot, chat, acting);
        running.issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot,
            chat,
            run,
            acting,
            expires,
            space_id: String::new(),
            hard_expires: None,
        })
    };
    let bot_token = issued(
        Id::new(),
        chat,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    let client = crate::server::http_client().clone();
    let uploaded: Value = client
        .post(format!("{}/api/bot/files", running.url()))
        .query(&[("name", "bot.txt"), ("media_type", "text/plain")])
        .bearer_auth(&bot_token)
        .body("from the bot".to_owned())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    assert_eq!(uploaded["name"], "bot.txt");

    // The token posts as the Bot, only into its own Chat.
    let posted: Value = client
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&bot_token)
        .json(&serde_json::json!({"chat": chat, "file": file}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let message: Id = serde_json::from_value(posted["message"].clone()).unwrap();
    {
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap();
        let message = messages.iter().find(|view| view.id == message).unwrap();
        assert_eq!(message.author, Author::Bot(bot));
    }
    let forbidden = client
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&bot_token)
        .json(&serde_json::json!({"chat": other_chat, "file": file}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), reqwest::StatusCode::FORBIDDEN);
    // The token sends File Messages only; a text-only Message is refused
    // and records nothing.
    let before = running
        .test_fields()
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap()
        .len();
    let text_only = client
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&bot_token)
        .json(&serde_json::json!({"chat": chat, "text": "just words"}))
        .send()
        .await
        .unwrap();
    assert_eq!(text_only.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        running
            .test_fields()
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap()
            .len(),
        before,
        "a refused Bot Message records nothing"
    );

    // The bytes come back, and a bad or expired token is refused.
    let response = client
        .get(format!("{}/api/bot/files/{file}", running.url()))
        .bearer_auth(&bot_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()[reqwest::header::CONTENT_LENGTH], "12");
    let etag = response.headers()[reqwest::header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    assert_eq!(
        response.headers()[reqwest::header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''bot.txt"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"from the bot");
    let cached = client
        .get(format!("{}/api/bot/files/{file}", running.url()))
        .bearer_auth(&bot_token)
        .header(reqwest::header::IF_NONE_MATCH, format!("W/{etag}"))
        .send()
        .await
        .unwrap();
    assert_eq!(cached.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached.bytes().await.unwrap().is_empty());
    let expired = issued(
        Id::new(),
        chat,
        std::time::Instant::now() - std::time::Duration::from_secs(1),
    );
    for bad in ["not-a-token".to_owned(), expired] {
        let response = client
            .post(format!("{}/api/bot/messages", running.url()))
            .bearer_auth(bad)
            .json(&serde_json::json!({"chat": chat, "text": "hello"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn user_and_bot_uploads_share_the_space_file_quota() {
    let (_dir, running, invite) = running_with_config(&format!(
        "[limits]\nmax_space_file_bytes = {MAX_FILE_BYTES}\n"
    ))
    .await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let seed = Id::new();
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "file-quota:seed",
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(acting),
                json!({
                    "file": seed,
                    "chat": chat,
                    "name": "seed.txt",
                    "media_type": "text/plain",
                    "size": MAX_FILE_BYTES as i64 - 4,
                    "sha256": "a".repeat(64),
                }),
            )],
        ))
        .await
        .unwrap();

    let client = crate::server::http_client().clone();
    let user_refused = client
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", "too-much.txt"), ("media_type", "text/plain")])
        .bearer_auth(&token)
        .body("12345")
        .send()
        .await
        .unwrap();
    assert_eq!(
        user_refused.status(),
        reqwest::StatusCode::TOO_MANY_REQUESTS
    );
    let error: Value = user_refused.json().await.unwrap();
    assert_eq!(error["code"], "quota");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("File storage limit")
    );
    assert!(!error["message"].as_str().unwrap().contains("100 MB"));

    let run = running.queue_run_for_test(bot, chat, acting);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let bot_refused = client
        .post(format!("{}/api/bot/files", running.url()))
        .query(&[("name", "bot-too-much.txt"), ("media_type", "text/plain")])
        .bearer_auth(&bot_token)
        .body("12345")
        .send()
        .await
        .unwrap();
    assert_eq!(bot_refused.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let error: Value = bot_refused.json().await.unwrap();
    assert_eq!(error["code"], "quota");

    let exact: Value = client
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", "exact.txt"), ("media_type", "text/plain")])
        .bearer_auth(&token)
        .body("1234")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exact["size"], 4);
    assert_eq!(file_list(&mut socket, chat).await.len(), 2);

    let full = client
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", "full.txt"), ("media_type", "text/plain")])
        .bearer_auth(&token)
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(file_list(&mut socket, chat).await.len(), 2);
    let scratch = running.server_home().join("blobs").join("tmp");
    assert!(
        std::fs::read_dir(scratch).map_or(true, |mut entries| entries.next().is_none()),
        "a quota-refused upload left no scratch file"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_page_save_posts_a_card_and_serves_current_html() {
    let (_dir, running, invite) = running().await;
    let (mut socket, session) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let run = running.queue_run_for_test(bot, chat, acting);
    let bot_token = {
        running.issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot,
            chat,
            run,
            acting,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
            space_id: String::new(),
            hard_expires: None,
        })
    };
    let client = crate::server::http_client().clone();
    let command_id = Id::new();
    let saved: Value = client
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", command_id.to_string()),
            ("title", "Q3 report".to_owned()),
        ])
        .bearer_auth(&bot_token)
        .body("<html><body><h1>Q3</h1></body></html>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    let card: Id = serde_json::from_value(saved["message"].clone()).unwrap();
    assert_eq!(saved["version"], 1);

    let shown = command(&mut socket, Id::new(), CommandCall::PageShow { page }).await;
    assert_eq!(shown["title"], "Q3 report");
    assert_eq!(shown["current_version"], 1);
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let message = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["id"] == json!(card))
        .unwrap();
    assert_eq!(message["card"]["kind"], "page");
    assert_eq!(message["card"]["input"]["page"], json!(page));
    assert_eq!(message["card"]["input"]["version"], 1);

    let library = command(&mut socket, Id::new(), CommandCall::PageLibrary { bot }).await;
    assert_eq!(library["pages"].as_array().unwrap().len(), 1);
    assert!(library["files"].as_array().unwrap().is_empty());

    let content = client
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(content.status(), reqwest::StatusCode::OK);
    let policy = content
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(policy.contains("default-src 'none'"));
    assert_eq!(
        content.text().await.unwrap(),
        "<html><body><h1>Q3</h1></body></html>"
    );
    let unauthenticated = client
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), reqwest::StatusCode::UNAUTHORIZED);
    let print = client
        .get(format!("{}/api/pages/{page}/print", running.url()))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(print.status(), reqwest::StatusCode::OK);
    let print_policy = print
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        print_policy.contains("sandbox allow-scripts allow-modals"),
        "{print_policy}"
    );
    assert_eq!(print.headers()["x-frame-options"], "SAMEORIGIN");
    assert_eq!(print.headers()["x-content-type-options"], "nosniff");
    let print_body = print.text().await.unwrap();
    assert!(print_body.starts_with("<html><body><h1>Q3</h1>"));
    assert!(print_body.contains("neha.page-print.ready"));
    assert!(print_body.contains("neha.page-print.done"));
    assert!(print_body.contains("window.print()"));
    let trigger = print_body.find("window.print()").unwrap();
    assert!(trigger < print_body.find("</body>").unwrap());
    assert!(print_body.ends_with("</body></html>"));
    let print_unauthenticated = client
        .get(format!("{}/api/pages/{page}/print", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        print_unauthenticated.status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let download = client
        .get(format!("{}/api/pages/{page}/download", running.url()))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::OK);
    assert!(
        download.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;"),
        "{:?}",
        download.headers()
    );
    assert_eq!(download.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        download.text().await.unwrap(),
        "<html><body><h1>Q3</h1></body></html>"
    );

    command(&mut socket, Id::new(), CommandCall::PageDelete { page }).await;
    let gone = client
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), reqwest::StatusCode::NOT_FOUND);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_cannot_save_a_page_after_the_bearer_check() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let run = running.record_active_run_for_test(bot, chat, acting).await;
    let token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let page_command = Id::new();
    let pause = neha_space::commands::test_support::pause_bot_page_save_for_test(page_command);
    let url = running.url();
    let request = tokio::spawn(async move {
        crate::server::http_client()
            .clone()
            .post(format!("{url}/api/bot/pages"))
            .query(&[
                ("command", page_command.to_string()),
                ("title", "Too late".to_owned()),
            ])
            .bearer_auth(token)
            .body("<h1>Too late</h1>")
            .send()
            .await
            .unwrap()
    });

    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the Page save passed bearer auth and waited before its Hot re-check");
    command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    pause.release();
    let refused = request.await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::FORBIDDEN);

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events.iter().any(|event| {
            event.command == Some(page_command)
                && matches!(event.kind, EventKind::PageCreated | EventKind::PageSaved)
        }),
        "a RunFinished during the library/admit wait records no Page"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_file_message_names_the_run_that_sent_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let run = running.queue_run_for_test(bot, chat, acting);
    let bot_token = {
        running.issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot,
            chat,
            run,
            acting,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
            space_id: String::new(),
            hard_expires: None,
        })
    };
    let client = crate::server::http_client().clone();
    let uploaded: Value = client
        .post(format!("{}/api/bot/files", running.url()))
        .query(&[("name", "out.txt"), ("media_type", "text/plain")])
        .bearer_auth(&bot_token)
        .body("from the bot".to_owned())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();

    // The Bot's run token posts the File Message, which names its run.
    let posted: Value = client
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&bot_token)
        .json(&serde_json::json!({"chat": chat, "file": file}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let message: Id = serde_json::from_value(posted["message"].clone()).unwrap();
    {
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap();
        let view = messages
            .iter()
            .find(|view| view.id == message)
            .expect("the File Message is recorded");
        assert_eq!(view.author, Author::Bot(bot));
        assert_eq!(view.file, Some(file));
        assert_eq!(
            view.run,
            Some(run),
            "a Bot's File Message names the run that sent it"
        );
    }

    // The Chat read the Web client follows carries the same binding.
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let wire = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(message))
        .expect("the File Message is readable");
    assert_eq!(wire["author"]["kind"], "bot");
    assert_eq!(wire["file"], json!(file));
    assert_eq!(wire["run"], json!(run));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_from_before_runs_were_named_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&first, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let owner = {
        let state = first.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    socket.close(None).await.unwrap();
    first.shutdown().await;

    // A record written before a Message named its Run holds no run.
    let message = Id::new();
    let store = Store::open(&root).await.unwrap();
    store
        .append(AppendRequest::new(
            Id::new(),
            "legacy-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "old words"}),
            )],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&root).await;

    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let read = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(message))
        .expect("the old Message is readable");
    assert_eq!(read["text"], "old words");
    assert_eq!(read["run"], Value::Null);

    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let first = crate::start(test_home(dir.path()), 0).await.unwrap();
    let invite = String::new();
    let (mut socket, token) = admin(&first, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let uploaded: Value = upload(
        &first,
        &token,
        chat,
        "report.csv",
        "text/csv",
        b"a,b\n1,2\n".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    socket.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(file_list(&mut socket, chat).await, vec![uploaded]);
    let response = download(&second, &token, file).await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/csv");
    assert_eq!(response.bytes().await.unwrap(), b"a,b\n1,2\n".as_slice());
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[test]
fn a_space_keeps_files_in_s3() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let (dir, running, invite) = running_with_config(&s3_config(&storage)).await;
        assert_eq!(
            running.storage().to_string(),
            format!(
                "s3://{}/{} at {}",
                storage.bucket, storage.prefix, storage.endpoint
            )
        );
        let (mut socket, token) = admin(&running, &invite).await;
        let (_bot, chat, _computer) = create_bot(&mut socket).await;

        let uploaded: Value = upload(
            &running,
            &token,
            chat,
            "notes.txt",
            "text/plain",
            b"read me".to_vec(),
        )
        .await
        .json()
        .await
        .unwrap();
        let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
        let sha = uploaded["sha256"].as_str().unwrap();
        let response = download(&running, &token, file).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"read me");

        // The bytes went under the configured prefix, and the home kept none.
        assert_eq!(
            test_s3::objects(&storage).await,
            [(format!("{}/{}", &sha[..2], sha), 7)]
        );
        assert!(
            std::fs::read_dir(running.server_home().join("blobs"))
                .unwrap()
                .next()
                .is_none(),
            "the local blob directory stays empty"
        );

        // A restart reads the same bytes back from S3.
        socket.close(None).await.unwrap();
        running.shutdown().await;
        let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
        let token = sign_in(&restarted, "Ada").await;
        let mut socket = open_socket(&restarted, &token).await;
        let response = download(&restarted, &token, file).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"read me");
        socket.close(None).await.unwrap();
        restarted.shutdown().await;
    });
}

#[test]
fn a_space_refuses_a_store_it_cannot_use() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let bucket = format!("neha-missing-{}", Id::new());
        let config = format!(
            "[storage]\nbackend = \"s3\"\nbucket = \"{bucket}\"\nregion = \"{}\"\n\
                 prefix = \"{}\"\nendpoint = \"{}\"\n",
            storage.region, storage.prefix, storage.endpoint
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), config).unwrap();

        let Err(error) = SpaceServer::open(Home::open(dir.path()).unwrap()).await else {
            panic!("a store the Space cannot use must refuse the start");
        };

        assert!(matches!(error, ServerError::FileStore { .. }), "{error}");
        let message = error.to_string();
        assert!(message.contains("File store"), "{message}");
        assert!(message.contains(&bucket), "{message}");
    });
}

#[test]
fn a_file_whose_bytes_are_gone_answers_internal() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let (_dir, running, invite) = running_with_config(&s3_config(&storage)).await;
        let (mut socket, token) = admin(&running, &invite).await;
        let (_bot, chat, _computer) = create_bot(&mut socket).await;
        let uploaded: Value = upload(
            &running,
            &token,
            chat,
            "notes.txt",
            "text/plain",
            b"read me".to_vec(),
        )
        .await
        .json()
        .await
        .unwrap();
        let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
        test_s3::delete(&storage, uploaded["sha256"].as_str().unwrap()).await;

        // The record still names the File but its bytes are gone: the store
        // answered, it just has nothing to return. That is not an outage.
        let refused = download(&running, &token, file).await;

        assert_eq!(refused.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["code"], "internal");
        assert_eq!(
            file_list(&mut socket, chat).await,
            vec![uploaded],
            "the File is still recorded"
        );
        socket.close(None).await.unwrap();
        running.shutdown().await;
    });
}

#[test]
fn an_upload_to_a_store_that_is_down_answers_unavailable() {
    test_s3::block_on(async {
        let Some(_storage) = test_s3::storage() else {
            return;
        };
        // A Space whose store cannot be reached still starts and serves: the
        // bytes are the only thing the store holds, so uploads fail alone. A
        // signed request needs the credentials the S3 gate requires; the
        // environment-free check of the same classification lives in `blobs`.
        let config = "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\n\
                          region = \"us-east-1\"\nendpoint = \"http://127.0.0.1:1\"\n";
        let (_dir, running, invite) = running_with_config(config).await;
        let (mut socket, token) = admin(&running, &invite).await;
        let (_bot, chat, _computer) = create_bot(&mut socket).await;

        let refused = upload(
            &running,
            &token,
            chat,
            "notes.txt",
            "text/plain",
            b"read me".to_vec(),
        )
        .await;

        assert_eq!(refused.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["code"], "unavailable");
        assert!(
            file_list(&mut socket, chat).await.is_empty(),
            "an unreachable store records no File"
        );
        socket.close(None).await.unwrap();
        running.shutdown().await;
    });
}

#[test]
fn s3_uploads_and_downloads_always_stream_through_the_space() {
    test_s3::block_on(async {
        let s3 = neha_blob::test_fake_s3::FakeS3::start().await;
        let endpoint = s3.endpoint().to_owned();
        let store = s3.store().clone();
        s3.register_credentials("test-key", "test-secret");
        let prefix = format!("spaces/test-{}", Id::new());
        let config = format!(
            "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
             prefix = \"{prefix}\"\nendpoint = \"{endpoint}\"\n"
        );
        let (_dir, running, invite) = running_with_config(&config).await;
        let (mut socket, token) = admin(&running, &invite).await;
        let mut hello_socket = raw_socket(&running, &token).await;
        hello_socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        match next_frame(&mut hello_socket, None).await {
            ServerFrame::Hello { capabilities, .. } => assert!(
                !capabilities
                    .iter()
                    .any(|capability| capability == "file_staging_v1"),
                "S3 no longer advertises direct staging: {capabilities:?}"
            ),
            other => panic!("expected Hello, got {other:?}"),
        }
        hello_socket.close(None).await.unwrap();
        let (_bot, chat, _computer) = create_bot(&mut socket).await;
        let payload = b"read me through the Space".to_vec();

        let uploaded: Value = upload(
            &running,
            &token,
            chat,
            "notes.txt",
            "text/plain",
            payload.clone(),
        )
        .await
        .json()
        .await
        .unwrap();
        let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
        let sha = uploaded["sha256"].as_str().unwrap().to_owned();
        {
            let objects = store.objects.lock().unwrap();
            assert!(
                objects.contains_key(&format!("{prefix}/{}/{}", &sha[..2], sha)),
                "the streamed upload publishes its content object: {:?}",
                objects.keys().collect::<Vec<_>>()
            );
            assert!(
                objects.keys().all(|key| !key.contains("staging/")),
                "the streamed upload leaves no staging object"
            );
        }

        let no_redirect = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .unwrap();
        let heads_before_full = store.head_attempts();
        let direct = no_redirect
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(direct.status(), reqwest::StatusCode::OK);
        assert!(direct.headers().get("location").is_none());
        assert_eq!(
            direct.headers()[reqwest::header::CONTENT_TYPE],
            "text/plain"
        );
        assert_eq!(direct.headers()["accept-ranges"], "bytes");
        assert_eq!(
            direct.headers()[reqwest::header::CONTENT_DISPOSITION],
            "attachment; filename*=UTF-8''notes.txt"
        );
        assert_eq!(direct.bytes().await.unwrap().as_ref(), payload.as_slice());
        assert_eq!(
            store.head_attempts() - heads_before_full,
            1,
            "a full File download sends one HEAD before streaming"
        );

        let heads_before_range = store.head_attempts();
        let ranged = no_redirect
            .get(format!("{}/api/files/{file}", running.url()))
            .bearer_auth(&token)
            .header("range", "bytes=0-3")
            .send()
            .await
            .unwrap();
        assert_eq!(ranged.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert!(ranged.headers().get("location").is_none());
        assert_eq!(
            ranged.headers()["content-range"],
            format!("bytes 0-3/{}", payload.len())
        );
        assert_eq!(ranged.bytes().await.unwrap().as_ref(), b"read");
        assert_eq!(
            store.head_attempts() - heads_before_range,
            1,
            "a ranged File download sends one HEAD before streaming"
        );

        let uploaded_png: Value = upload(
            &running,
            &token,
            chat,
            "pixel.png",
            "Image/PNG; charset=binary",
            b"png".to_vec(),
        )
        .await
        .json()
        .await
        .unwrap();
        let png: Id = serde_json::from_value(uploaded_png["id"].clone()).unwrap();
        let inline = no_redirect
            .get(format!("{}/api/files/{png}", running.url()))
            .bearer_auth(&token)
            .query(&[("inline", "1")])
            .send()
            .await
            .unwrap();
        assert_eq!(inline.status(), reqwest::StatusCode::OK);
        assert!(inline.headers().get("location").is_none());
        assert_eq!(inline.headers()[reqwest::header::CONTENT_TYPE], "image/png");
        assert_eq!(inline.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            inline.headers()["content-security-policy"],
            "default-src 'none'; sandbox"
        );
        assert_eq!(inline.bytes().await.unwrap().as_ref(), b"png");

        socket.close(None).await.unwrap();
        running.shutdown().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn staging_upload_routes_are_removed() {
    let (_dir, running, invite) = running().await;
    let (_socket, token) = admin(&running, &invite).await;
    let client = crate::server::http_client().clone();
    for (path, expected) in [
        (
            "/api/files/staging".to_owned(),
            reqwest::StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            format!("/api/files/staging/{}/promote", Id::new()),
            reqwest::StatusCode::NOT_FOUND,
        ),
    ] {
        let refused = client
            .post(format!("{}{path}", running.url()))
            .bearer_auth(&token)
            .json(&json!({
                "chat": Id::new(),
                "name": "notes.txt",
                "media_type": "text/plain",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), expected, "{path}");
    }
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_run_token_can_read_files_but_never_writes_to_the_chat() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let token = {
        let subagent = Id::new();
        let run = running.queue_run_for_test_with_subagent(bot, chat, acting, Some(subagent));
        running.issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: Some(subagent),
            bot,
            chat,
            run,
            acting,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
            space_id: String::new(),
            hard_expires: None,
        })
    };
    let client = crate::server::http_client().clone();

    // The File read stays available: the token reaches the route and the
    // unknown File is a plain 404, not a refusal.
    let download = client
        .get(format!("{}/api/bot/files/{}", running.url(), Id::new()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::NOT_FOUND);

    let message = client
        .post(format!("{}/api/bot/messages", running.url()))
        .bearer_auth(&token)
        .json(&serde_json::json!({"chat": chat, "text": "not allowed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(message.status(), reqwest::StatusCode::FORBIDDEN);

    let upload = client
        .post(format!("{}/api/bot/files", running.url()))
        .query(&[("name", "leak.txt"), ("media_type", "text/plain")])
        .bearer_auth(&token)
        .body("not allowed")
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), reqwest::StatusCode::FORBIDDEN);

    let page = client
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Leak".to_owned()),
        ])
        .bearer_auth(&token)
        .body("<p>not allowed</p>")
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::FORBIDDEN);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_export_returns_markdown_for_owner_and_hides_other_users_chats() {
    let (_directory, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let client = crate::server::http_client().clone();

    let uploaded: Value = client
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", "exam.docx"), ("media_type", "text/plain")])
        .bearer_auth(&token)
        .body("exam bytes")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let file_id: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();

    let _ = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat,
            text: "Please review this paper.".to_owned(),
            file: Some(file_id),
            files: vec![file_id],
            reply_to: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            cwd: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;

    // Unauthenticated export is refused.
    let unauth = client
        .get(format!("{}/api/chats/{chat}/export", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Owner gets deterministic Markdown including message text and file metadata.
    let exported = client
        .get(format!("{}/api/chats/{chat}/export", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(exported.status(), reqwest::StatusCode::OK);
    assert_eq!(
        exported
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/markdown; charset=utf-8")
    );
    let disposition = exported
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        disposition.contains("filename*=UTF-8''"),
        "expected RFC 8187 filename*: {disposition}"
    );
    let md = exported.text().await.unwrap();
    assert!(md.contains("Please review this paper."), "{md}");
    assert!(md.contains("`exam.docx` (10 bytes)"), "{md}");

    // Another member cannot export the owner's private Chat.
    let (member_id, member_token) = add_joined_member(&running, "Bob").await;
    let foreign = client
        .get(format!("{}/api/chats/{chat}/export", running.url()))
        .bearer_auth(&member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), reqwest::StatusCode::NOT_FOUND);

    // Readable Group export works for a member and returns 404 for a non-member.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "高三英语组".to_owned(),
            description: None,
            users: vec![member_id],
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let group_id: Id = serde_json::from_value(created["group"].clone()).unwrap();
    let _ = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group_id,
            text: "Group lesson plan ready.".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            cwd: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let group_export = client
        .get(format!("{}/api/chats/{group_id}/export", running.url()))
        .bearer_auth(&member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(group_export.status(), reqwest::StatusCode::OK);
    let group_disp = group_export
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        group_disp.contains("filename*=UTF-8''%E9%AB%98"),
        "expected UTF-8 Group filename in Content-Disposition: {group_disp}"
    );
    let group_md = group_export.text().await.unwrap();
    assert!(group_md.contains("# 高三英语组"), "{group_md}");
    assert!(group_md.contains("Group lesson plan ready."), "{group_md}");

    let (_outsider_id, outsider_token) = add_joined_member(&running, "Carol").await;
    let outsider_group = client
        .get(format!("{}/api/chats/{group_id}/export", running.url()))
        .bearer_auth(&outsider_token)
        .send()
        .await
        .unwrap();
    assert_eq!(outsider_group.status(), reqwest::StatusCode::NOT_FOUND);

    // Bot run token can export its own Conversation via GET /api/bot/export,
    // while unauthenticated calls are rejected with 401.
    let unauth_bot = client
        .get(format!("{}/api/bot/export", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_bot.status(), reqwest::StatusCode::UNAUTHORIZED);

    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&_bot].owner
    };
    let bot_run = running.queue_run_for_test(_bot, chat, acting);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: _bot,
        chat,
        run: bot_run,
        acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let bot_exported = client
        .get(format!("{}/api/bot/export", running.url()))
        .bearer_auth(&bot_token)
        .send()
        .await
        .unwrap();
    assert_eq!(bot_exported.status(), reqwest::StatusCode::OK);
    let bot_md = bot_exported.text().await.unwrap();
    assert!(bot_md.contains("Please review this paper."), "{bot_md}");
    assert!(bot_md.contains("`exam.docx` (10 bytes)"), "{bot_md}");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn image_thumbnails_serve_cached_tiers_validate_queries_and_keep_originals_intact() {
    use image::GenericImageView as _;
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    // Build a deterministic 1600x1200 noisy PNG large enough that both tiers
    // shrink dramatically.
    let mut img = image::RgbImage::new(1600, 1200);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let v = ((x.wrapping_mul(37) ^ y.wrapping_mul(73)) & 0xff) as u8;
        *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, v]);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let original_png = png.into_inner();

    let uploaded: Value = upload(
        &running,
        &token,
        chat,
        "photo.png",
        "image/png",
        original_png.clone(),
    )
    .await
    .json()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    let sha = neha::blob::digest(&original_png);
    let client = crate::server::http_client().clone();

    // `md` thumbnail shrinks the 1600x1200 PNG into a <=960px JPEG with short
    // private freshness and strict inline security headers.
    let md_url = format!("{}/api/files/{file}?inline=1&thumb=md", running.url());
    let md_response = client
        .get(&md_url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(md_response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        md_response.headers()[reqwest::header::CONTENT_TYPE],
        "image/jpeg"
    );
    assert_eq!(
        md_response.headers()[reqwest::header::CACHE_CONTROL],
        "private, max-age=300, must-revalidate, no-transform"
    );
    assert_eq!(md_response.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        md_response.headers()["content-security-policy"],
        "default-src 'none'; sandbox"
    );
    let md_etag = md_response.headers()[reqwest::header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(md_etag, format!("\"{sha}-md\""));
    let md_bytes = md_response.bytes().await.unwrap();
    assert!(
        md_bytes.len() < original_png.len() / 2,
        "md thumb ({}) should be far smaller than original PNG ({})",
        md_bytes.len(),
        original_png.len()
    );
    let md_decoded = image::load_from_memory(&md_bytes).unwrap();
    assert_eq!(md_decoded.dimensions(), (960, 720));

    let cached_md_path = running
        .server_home()
        .join("blobs")
        .join("derived")
        .join("thumbs")
        .join(format!("{sha}-md.thumb"));
    assert!(
        cached_md_path.exists(),
        "md thumbnail must be persisted under derived/thumbs/"
    );

    // `sm` thumbnail fits within 256px and is even smaller than `md`.
    let sm_url = format!("{}/api/files/{file}?inline=1&thumb=sm", running.url());
    let sm_response = client
        .get(&sm_url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(sm_response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        sm_response.headers()[reqwest::header::ETAG],
        format!("\"{sha}-sm\"").as_str()
    );
    let sm_bytes = sm_response.bytes().await.unwrap();
    assert!(sm_bytes.len() < md_bytes.len());
    let sm_decoded = image::load_from_memory(&sm_bytes).unwrap();
    assert_eq!(sm_decoded.dimensions(), (256, 192));

    // Original inline response stays byte-for-byte lossless with original cache policy.
    let orig_response = client
        .get(format!("{}/api/files/{file}?inline=1", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(orig_response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        orig_response.headers()[reqwest::header::CONTENT_TYPE],
        "image/png"
    );
    assert_eq!(
        orig_response.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-cache, no-transform"
    );
    assert_eq!(orig_response.bytes().await.unwrap(), original_png);

    // Remove the original blob: both `If-None-Match` 304 and a fresh GET must
    // still succeed from ETag validation / persisted `derived/thumbs/` cache.
    std::fs::remove_file(
        running
            .server_home()
            .join("blobs")
            .join(&sha[..2])
            .join(&sha),
    )
    .unwrap();
    let not_modified = client
        .get(&md_url)
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, md_etag.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(not_modified.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert_eq!(
        not_modified.headers()[reqwest::header::ETAG],
        md_etag.as_str()
    );
    assert_eq!(
        not_modified.headers()[reqwest::header::CACHE_CONTROL],
        "private, max-age=300, must-revalidate, no-transform"
    );
    assert_eq!(not_modified.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        not_modified.headers()["content-security-policy"],
        "default-src 'none'; sandbox"
    );
    assert!(
        not_modified
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .is_none(),
        "304 omits Content-Type so browsers keep the cached representation's media type"
    );
    assert!(not_modified.bytes().await.unwrap().is_empty());

    let cached_hit = client
        .get(&md_url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(cached_hit.status(), reqwest::StatusCode::OK);
    assert_eq!(
        cached_hit.headers()[reqwest::header::CONTENT_TYPE],
        "image/jpeg"
    );
    assert_eq!(cached_hit.bytes().await.unwrap(), md_bytes);

    // Query validation and authorization boundaries.
    for bad_url in [
        format!("{}/api/files/{file}?inline=1&thumb=xl", running.url()),
        format!("{}/api/files/{file}?thumb=md", running.url()),
    ] {
        let bad = client
            .get(&bad_url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(
            bad.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{bad_url} must be refused"
        );
    }

    let pdf_upload: Value = upload(
        &running,
        &token,
        chat,
        "report.pdf",
        "application/pdf",
        b"%PDF-1.4\n".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let pdf_id: Id = serde_json::from_value(pdf_upload["id"].clone()).unwrap();
    let pdf_thumb = client
        .get(format!(
            "{}/api/files/{pdf_id}?inline=1&thumb=md",
            running.url()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(pdf_thumb.status(), reqwest::StatusCode::BAD_REQUEST);

    let (_outsider, outsider_token) = add_joined_member(&running, "ThumbOutsider").await;
    for url in [
        md_url.as_str(),
        &format!("{}/api/files/{file}?inline=1&thumb=xl", running.url()),
    ] {
        let outsider = client
            .get(url)
            .bearer_auth(&outsider_token)
            .send()
            .await
            .unwrap();
        assert_eq!(outsider.status(), reqwest::StatusCode::NOT_FOUND, "{url}");
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
