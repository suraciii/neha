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

/// Validates and stores one uploaded `.neha-bot` file, returning its digest
/// and canonical length.
///
/// Only a valid template with no hard-blocked credential enters the template
/// store: a rejected upload leaves no bytes behind, so a raw secret can never
/// be fetched back from the template HTTP route. Soft warnings are allowed and
/// stay in the file for the reviewer to confirm. `preview` and `import` still
/// re-read and re-check the stored bytes by digest.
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
    let template = neha::template::parse_bot_template(&bytes).map_err(|error| {
        ApiError::invalid_argument(format!("the template is not valid: {error}"))
    })?;
    let scan = neha::template::scan_template_secrets(&template);
    if scan.hard_blocked() {
        let mut paths: Vec<&str> = Vec::new();
        for hit in &scan.hits {
            if hit.severity == neha::template::TemplateSecretSeverity::HardBlock
                && !paths.contains(&hit.path.as_str())
            {
                paths.push(hit.path.as_str());
            }
        }
        let places = if paths.is_empty() {
            "a field".to_owned()
        } else {
            paths.join(", ")
        };
        return Err(ApiError::invalid_argument(format!(
            "the template carries credentials at {places}"
        )));
    }
    let canonical = template.to_canonical_bytes().map_err(|error| {
        ApiError::invalid_argument(format!("the template is not valid: {error}"))
    })?;
    let digest = neha::blob::digest(&canonical);
    let size = canonical.len() as u64;
    server
        .blobs
        .put_bot_template(&digest, &canonical)
        .await
        .map_err(|error| match error {
            BlobsError::BotTemplateTooLarge => template_too_large(),
            other => ApiError::from(other),
        })?;

    Ok(Json(json!({
        "file": digest,
        "size": size,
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

    /// Builds one canonical `.neha-bot` template for the HTTP routes.
    fn template_bytes(name: &str, guidelines: Vec<String>) -> Vec<u8> {
        neha::template::BotTemplate {
            format: neha::template::BOT_TEMPLATE_FORMAT.to_owned(),
            version: neha::template::BOT_TEMPLATE_VERSION,
            name: name.to_owned(),
            description: "A template for HTTP verification.".to_owned(),
            picture: None,
            instructions: None,
            guidelines,
            starter_prompts: Vec::new(),
            skills: Vec::new(),
            recommended_plugins: Vec::new(),
            setup_notes: Vec::new(),
        }
        .to_canonical_bytes()
        .unwrap()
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
        let payload = template_bytes("Cart", Vec::new());
        let digest = neha::blob::digest(&payload);
        let url = running.url();

        let uploaded = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&member)
            .body(payload.clone())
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
            Some(payload.clone()),
            "the template bytes are stored under their digest"
        );

        // Uploading the same bytes again names the same immutable object.
        let again = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(payload.clone())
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
        assert_eq!(
            downloaded.bytes().await.unwrap().as_ref(),
            payload.as_slice()
        );

        // A browser uploads and downloads with its session cookie on the
        // browser origin, as the Web client does.
        let page = running.browser_url();
        let cookie = crate::server::test_support::session_cookie(&running, &member);
        let browser_payload = template_bytes("Browser Cart", Vec::new());
        let browser_digest = neha::blob::digest(&browser_payload);
        let browser_upload = client()
            .post(format!("{page}/api/bot-template/files"))
            .header("cookie", cookie.clone())
            .header("origin", page.clone())
            .body(browser_payload.clone())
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
            browser_payload.as_slice()
        );
        // A foreign Origin never runs a cookie-authenticated upload.
        let foreign = client()
            .post(format!("{page}/api/bot-template/files"))
            .header("cookie", cookie)
            .header("origin", "http://evil.example")
            .body(browser_payload)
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

        let payload = template_bytes("Gate Cart", Vec::new());
        let digest = neha::blob::digest(&payload);
        let uploaded = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(payload.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(uploaded.status(), ClientStatus::OK);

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
            .body(template_bytes("Frozen Cart", Vec::new()))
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
        assert_eq!(still.bytes().await.unwrap().as_ref(), payload.as_slice());

        running.shutdown().await;
    }

    #[tokio::test]
    async fn an_invalid_or_hard_blocked_upload_writes_no_template_blob() {
        let (_directory, running) = running().await;
        let owner = sign_in(&running, "Owner").await;
        let url = running.url();

        let invalid = b"{not a template";
        let invalid_digest = neha::blob::digest(invalid);
        let refused = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(invalid.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), ClientStatus::BAD_REQUEST);
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["code"], "invalid_argument");
        assert!(
            running
                .server
                .blobs
                .get_bot_template(&invalid_digest)
                .await
                .unwrap()
                .is_none(),
            "an invalid upload leaves no blob"
        );

        let secret = "sk-live-ABCDEFGH12345678";
        let blocked = template_bytes(
            "Blocked Cart",
            vec![format!("Use {secret} when calling the billing API.")],
        );
        let blocked_digest = neha::blob::digest(&blocked);
        let refused = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(blocked)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), ClientStatus::BAD_REQUEST);
        let body: Value = refused.json().await.unwrap();
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.contains("guidelines[0]"), "{body}");
        assert!(
            !message.contains(secret),
            "the refusal never echoes the credential: {body}"
        );
        assert!(
            running
                .server
                .blobs
                .get_bot_template(&blocked_digest)
                .await
                .unwrap()
                .is_none(),
            "a hard-blocked upload leaves no blob"
        );
        let missing = client()
            .get(format!("{url}/api/bot-template/files/{blocked_digest}"))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), ClientStatus::NOT_FOUND);

        // A soft warning is allowed to upload and stays part of the stored
        // template for the reviewer to confirm.
        let soft = template_bytes(
            "Soft Cart",
            vec!["Email ada@example.com for receipts.".to_owned()],
        );
        let soft_digest = neha::blob::digest(&soft);
        let allowed = client()
            .post(format!("{url}/api/bot-template/files"))
            .bearer_auth(&owner)
            .body(soft.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(allowed.status(), ClientStatus::OK);
        let body: Value = allowed.json().await.unwrap();
        assert_eq!(body["file"], soft_digest);
        assert_eq!(
            running
                .server
                .blobs
                .get_bot_template(&soft_digest)
                .await
                .unwrap(),
            Some(soft)
        );

        running.shutdown().await;
    }
}
