//! Authenticated Bot template file upload and download endpoints.
//!
//! A `.neha-bot` file is at most 2 MiB, which is larger than one WebSocket
//! command frame can carry. Commands therefore name template files by their
//! SHA-256 digest and the bytes travel over HTTP: a Member uploads the raw
//! file bytes under their digest, and a command (preview, import, export)
//! reads that digest from the store. Template files live under their own
//! `bot-templates/` prefix, so no File route can read one by an arbitrary
//! digest and the upload is not a general blob store.
//!
//! Uploading writes shared state, so a frozen Space or a Member who left is
//! refused before the body is read. Downloading only reads, so it requires a
//! current Member and nothing more.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, FailedToBufferBody};
use axum::extract::{Path as PathParams, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, REFERRER_POLICY,
};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use neha::error::ErrorCode;
use neha::file::is_sha256;
use neha::template::{BOT_TEMPLATE_MEDIA_TYPE, MAX_BOT_TEMPLATE_BYTES};
use neha_blob::blobs::BlobsError;
use serde_json::{Value, json};

use crate::commands;

use super::{ApiError, Authed, SpaceServer};

/// The error an upload answers when its body exceeds the template size cap.
fn template_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::InvalidArgument,
        "a Bot template file must be at most 2 MiB",
    )
}

/// Stores one uploaded `.neha-bot` file and returns its digest and length.
///
/// The handler does not parse or validate the template JSON: `preview` and
/// `import` read the stored bytes by digest and do the authoritative check.
pub(super) async fn upload_bot_template(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let context = server.command_context();
    commands::admit_write_gate(&context, account.id, true, true).await?;
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            return Err(template_too_large());
        }
        Err(_) => {
            return Err(ApiError::invalid_argument(
                "the Bot template file body could not be read",
            ));
        }
    };
    if bytes.len() > MAX_BOT_TEMPLATE_BYTES {
        return Err(template_too_large());
    }
    let digest = neha::blob::digest(&bytes);
    server
        .blobs
        .put_bot_template(&digest, &bytes)
        .await
        .map_err(|error| match error {
            BlobsError::BotTemplateTooLarge => template_too_large(),
            other => ApiError::from(other),
        })?;

    Ok(Json(json!({
        "file": digest,
        "size": bytes.len(),
    })))
}

/// Serves the stored bytes of one `.neha-bot` template file to a Member.
///
/// A malformed digest is answered exactly like an absent one: no digest shape
/// reaches the store and no caller can probe another prefix through this
/// route. The response is always an attachment with the template media type,
/// marked `nosniff`, `no-store`, and `no-referrer`.
pub(super) async fn download_bot_template(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(digest): PathParams<String>,
) -> Result<Response, ApiError> {
    let context = server.command_context();
    commands::admit_write_gate(&context, account.id, false, true).await?;
    if !is_sha256(&digest) {
        return Err(ApiError::not_found("no such template file"));
    }
    let Some(bytes) = server.blobs.get_bot_template(&digest).await? else {
        return Err(ApiError::not_found("no such template file"));
    };
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{digest}.neha-bot\""))
        .map_err(|_| ApiError::internal("the template download could not be encoded"))?;
    let length = HeaderValue::from(bytes.len() as u64);
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(BOT_TEMPLATE_MEDIA_TYPE),
    );
    headers.insert(CONTENT_DISPOSITION, disposition);
    headers.insert(CONTENT_LENGTH, length);
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::header::AUTHORIZATION;
    use reqwest::StatusCode as ClientStatus;

    /// Starts one fresh Local Space on a loopback listener.
    async fn running() -> (tempfile::TempDir, crate::Running) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = crate::server::start(home, 0).await.unwrap();
        (directory, running)
    }

    /// Signs one account in through the test Session authority.
    async fn sign_in(running: &crate::Running, name: &str) -> String {
        let signed_in = crate::server::test_support::sign_in(running, name).await;
        signed_in["token"]
            .as_str()
            .expect("a test Session token")
            .to_owned()
    }

    fn client() -> reqwest::Client {
        reqwest::Client::new()
    }

    #[tokio::test]
    async fn template_files_require_a_session() {
        let (_directory, running) = running().await;
        let digest = neha::blob::digest(b"template bytes");
        let url = running.url();

        for response in [
            client()
                .post(format!("{url}/api/bot-template/files"))
                .body("template bytes")
                .send()
                .await
                .unwrap(),
            client()
                .get(format!("{url}/api/bot-template/files/{digest}"))
                .send()
                .await
                .unwrap(),
            client()
                .get(format!("{url}/api/bot-template/files/{digest}"))
                .header(AUTHORIZATION, "Bearer not-a-session")
                .send()
                .await
                .unwrap(),
        ] {
            assert_eq!(response.status(), ClientStatus::UNAUTHORIZED);
        }
        running.shutdown().await;
    }

    #[tokio::test]
    async fn a_member_uploads_and_downloads_a_template_file() {
        let (_directory, running) = running().await;
        let owner = sign_in(&running, "Owner").await;
        let member = sign_in(&running, "Member").await;
        let payload = b"{\"format\":\"neha-bot-template\",\"version\":1,\"name\":\"Cart\"}";
        let digest = neha::blob::digest(payload);
        let url = running.url();

        let uploaded = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&member)
            .body(payload.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(uploaded.status(), ClientStatus::OK);
        let body: Value = uploaded.json().await.unwrap();
        assert_eq!(body["file"], digest);
        assert_eq!(body["size"], payload.len() as u64);
        assert_eq!(
            running
                .server
                .blobs
                .get_bot_template(&digest)
                .await
                .unwrap(),
            Some(payload.to_vec()),
            "the template bytes are stored under their digest"
        );

        // Uploading the same bytes again names the same immutable object.
        let again = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(payload.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), ClientStatus::OK);
        let body: Value = again.json().await.unwrap();
        assert_eq!(body["file"], digest);

        let downloaded = client()
            .get(format!("{url}/api/bot-template/files/{digest}"))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        assert_eq!(downloaded.status(), ClientStatus::OK);
        assert_eq!(downloaded.headers()[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
        assert_eq!(
            downloaded.headers()[CONTENT_DISPOSITION],
            format!("attachment; filename=\"{digest}.neha-bot\"")
        );
        assert_eq!(downloaded.headers()["x-content-type-options"], "nosniff");
        assert_eq!(downloaded.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(downloaded.headers()[REFERRER_POLICY], "no-referrer");
        assert_eq!(
            downloaded.headers()[CONTENT_LENGTH],
            payload.len().to_string()
        );
        assert_eq!(downloaded.bytes().await.unwrap().as_ref(), payload);

        // A browser uploads and downloads with its session cookie on the
        // browser origin, as the Web client does.
        let page = running.browser_url();
        let cookie = crate::server::test_support::session_cookie(&running, &member);
        let browser_payload = b"{\"format\":\"neha-bot-template\",\"version\":1}";
        let browser_digest = neha::blob::digest(browser_payload);
        let browser_upload = client()
            .post(format!("{page}/api/bot-template/files"))
            .header("cookie", cookie.clone())
            .header("origin", page.clone())
            .body(browser_payload.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(browser_upload.status(), ClientStatus::OK);
        let body: Value = browser_upload.json().await.unwrap();
        assert_eq!(body["file"], browser_digest);
        let browser_download = client()
            .get(format!("{page}/api/bot-template/files/{browser_digest}"))
            .header("cookie", cookie.clone())
            .header("origin", page.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(browser_download.status(), ClientStatus::OK);
        assert_eq!(
            browser_download.bytes().await.unwrap().as_ref(),
            browser_payload
        );
        // A foreign Origin never runs a cookie-authenticated upload.
        let foreign = client()
            .post(format!("{page}/api/bot-template/files"))
            .header("cookie", cookie)
            .header("origin", "http://evil.example")
            .body(browser_payload.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), ClientStatus::FORBIDDEN);

        running.shutdown().await;
    }

    #[tokio::test]
    async fn template_downloads_answer_absent_and_malformed_digests_alike() {
        let (_directory, running) = running().await;
        let owner = sign_in(&running, "Owner").await;
        let url = running.url();

        let absent = "00".repeat(32);
        for digest in [
            absent.clone(),
            String::new(),
            "ab".to_owned(),
            "AB".repeat(32),
            format!("{absent}x"),
            "../x".to_owned(),
        ] {
            let path = if digest.is_empty() {
                format!("{url}/api/bot-template/files/")
            } else {
                format!("{url}/api/bot-template/files/{digest}")
            };
            let response = client().get(path).bearer_auth(&owner).send().await.unwrap();
            assert_eq!(
                response.status(),
                ClientStatus::NOT_FOUND,
                "digest {digest:?}"
            );
        }
        running.shutdown().await;
    }

    #[tokio::test]
    async fn template_uploads_enforce_the_size_cap_and_the_write_gate() {
        let (_directory, running) = running().await;
        let owner = sign_in(&running, "Owner").await;
        let url = running.url();

        // Exactly the limit is accepted, even though it is above the server's
        // default body limit.
        let at_limit = vec![b'a'; MAX_BOT_TEMPLATE_BYTES];
        let digest = neha::blob::digest(&at_limit);
        let uploaded = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(at_limit)
            .send()
            .await
            .unwrap();
        assert_eq!(uploaded.status(), ClientStatus::OK);
        let body: Value = uploaded.json().await.unwrap();
        assert_eq!(body["file"], digest);
        assert_eq!(body["size"], MAX_BOT_TEMPLATE_BYTES as u64);

        let over = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(vec![0_u8; MAX_BOT_TEMPLATE_BYTES + 1])
            .send()
            .await
            .unwrap();
        assert_eq!(over.status(), ClientStatus::PAYLOAD_TOO_LARGE);
        let body: Value = over.json().await.unwrap();
        assert_eq!(body["code"], "invalid_argument");
        assert!(
            body["message"].as_str().unwrap().contains("2 MiB"),
            "{body}"
        );

        // A pending legacy import freezes writes; an uploaded template still
        // downloads because reads stay available.
        running.test_fields().secrets.mark_legacy_import_pending();
        let frozen = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body("another template")
            .send()
            .await
            .unwrap();
        assert_eq!(frozen.status(), ClientStatus::SERVICE_UNAVAILABLE);
        let still = client()
            .get(format!("{url}/api/bot-template/files/{digest}"))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        assert_eq!(still.status(), ClientStatus::OK);
        assert_eq!(still.headers()[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
        assert_eq!(still.bytes().await.unwrap().len(), MAX_BOT_TEMPLATE_BYTES);

        running.shutdown().await;
    }
}
