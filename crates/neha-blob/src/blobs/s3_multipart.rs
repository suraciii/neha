//! Signed S3 multipart control requests for Workspace archives.
//!
//! opendal owns the ordinary object operations but exposes no multipart
//! presigning, so this module signs the five control calls with the same
//! reqsign stack, endpoint resolution, object root, path encoding, region, and
//! credentials the operator uses. Only the request shapes S3 defines here are
//! built; authentication itself stays inside reqsign.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE, HOST};
use http::{Method, Request, StatusCode};
use neha::config::S3Storage;
use opendal::raw::{
    build_absolute_path, new_request_sign_error, normalize_root, percent_encode_path,
    reqsign_context,
};
use opendal::reqsign_core::{OsEnv, Signer};
use opendal::services::reqsign_aws_v4::{
    Credential, DefaultCredentialProvider, EMPTY_STRING_SHA256, RequestSigner,
    StaticCredentialProvider,
};
use opendal::{ErrorKind, HttpTransporter};
use opendal_http_transport_reqwest::ReqwestTransport;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};

use super::keys::hex_digest;
use super::s3::S3_CONNECT_TIMEOUT;
use super::{BlobsError, PresignedTransfer, UploadedPart};

/// The largest part number S3 accepts.
const MAX_PART_NUMBER: u32 = 10_000;
/// How many parts one `ListParts` page requests.
const LIST_PARTS_PAGE_SIZE: u32 = 1_000;
const X_AMZ_CONTENT_SHA256: &str = "x-amz-content-sha256";
const X_AMZ_SERVER_SIDE_ENCRYPTION: &str = "x-amz-server-side-encryption";
const X_AMZ_KMS_KEY_ID: &str = "x-amz-server-side-encryption-aws-kms-key-id";

/// One static credential pair, with the optional session token STS hands out.
pub(super) struct StaticCredentials {
    pub(super) access_key: String,
    pub(super) secret_key: String,
    pub(super) session_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct InitiateMultipartUploadResult {
    upload_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct ListPartsResult {
    is_truncated: bool,
    next_part_number_marker: Option<String>,
    part: Vec<ListedPart>,
}

impl ListPartsResult {
    /// Returns the marker that continues a truncated listing.
    ///
    /// Some S3-compatible backends return an empty `NextPartNumberMarker` even
    /// on the final page, so the value is only parsed while another page
    /// remains. A marker must name a non-empty part number that moves forward
    /// and leaves at least one legal part number for the next page.
    fn next_marker(&self, previous: Option<u32>) -> Result<Option<u32>, BlobsError> {
        if !self.is_truncated {
            return Ok(None);
        }
        let next = self
            .next_part_number_marker
            .as_deref()
            .filter(|marker| !marker.is_empty())
            .and_then(|marker| marker.parse::<u32>().ok())
            .ok_or_else(|| malformed("ListParts"))?;
        if next <= previous.unwrap_or(0) || next >= MAX_PART_NUMBER {
            return Err(malformed("ListParts"));
        }
        Ok(Some(next))
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct ListedPart {
    part_number: u32,
    #[serde(rename = "ETag")]
    etag: String,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct S3Error {
    code: String,
}

/// Signs and sends the S3 multipart calls opendal does not expose.
pub(super) struct S3MultipartClient {
    endpoint: String,
    root: String,
    http: reqwest::Client,
    signer: Signer<Credential>,
    sse_kms_key_id: Option<String>,
}

impl S3MultipartClient {
    /// Builds the signer from the same configuration the operator receives.
    pub(super) fn new(
        storage: &S3Storage,
        static_credentials: Option<StaticCredentials>,
        timeout: Duration,
    ) -> Result<Self, BlobsError> {
        let http = reqwest::Client::builder()
            .connect_timeout(S3_CONNECT_TIMEOUT)
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| {
                BlobsError::Backend(
                    opendal::Error::new(ErrorKind::ConfigInvalid, "building the S3 HTTP client")
                        .set_source(error.without_url()),
                )
            })?;
        let transport = HttpTransporter::new(ReqwestTransport::new(http.clone()));
        let mut ctx = reqsign_context()
            .with_file_read(reqsign_file_read_tokio::TokioFileRead)
            .with_http_send(transport)
            .with_env(OsEnv);
        #[cfg(not(target_arch = "wasm32"))]
        {
            ctx = ctx.with_command_execute(reqsign_command_execute_tokio::TokioCommandExecute);
        }

        let mut builder = DefaultCredentialProvider::builder();
        if let Some(profile) = storage
            .profile
            .as_deref()
            .filter(|profile| !profile.is_empty())
        {
            builder = builder.with_profile(profile);
        }
        let mut provider = builder.build();
        if let Some(credentials) = static_credentials {
            let StaticCredentials {
                access_key,
                secret_key,
                session_token,
            } = credentials;
            let static_provider = match session_token.as_deref() {
                Some(token) => StaticCredentialProvider::new(&access_key, &secret_key)
                    .with_session_token(token),
                None => StaticCredentialProvider::new(&access_key, &secret_key),
            };
            provider = provider.push_front(static_provider);
        }
        let signer = Signer::new(ctx, provider, RequestSigner::new("s3", &storage.region));

        Ok(Self {
            endpoint: build_endpoint(storage),
            root: normalize_root(&storage.prefix),
            http,
            signer,
            sse_kms_key_id: storage.sse_kms_key_id.clone(),
        })
    }

    /// Starts one multipart upload and returns its upload id.
    pub(super) async fn create_multipart_upload(&self, key: &str) -> Result<String, BlobsError> {
        let url = format!("{}?uploads", self.object_url(key));
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(key_id) = self.sse_kms_key_id.as_deref() {
            headers.push((X_AMZ_SERVER_SIDE_ENCRYPTION, "aws:kms"));
            headers.push((X_AMZ_KMS_KEY_ID, key_id));
        }
        let request = self.sign_headers(Method::POST, &url, &[], &headers).await?;
        let body = self
            .send("CreateMultipartUpload", request, Bytes::new())
            .await?;
        let result: InitiateMultipartUploadResult =
            parse_xml(&body).ok_or_else(|| malformed("CreateMultipartUpload"))?;
        Ok(result.upload_id)
    }

    /// Signs one part `PUT` for a transfer Job.
    pub(super) async fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        expire: Duration,
    ) -> Result<PresignedTransfer, BlobsError> {
        if !(1..=MAX_PART_NUMBER).contains(&part_number) {
            return Err(BlobsError::Backend(
                opendal::Error::new(
                    ErrorKind::ConfigInvalid,
                    "the multipart part number is out of range",
                )
                .with_operation("s3::multipart"),
            ));
        }
        let url = format!(
            "{}?partNumber={part_number}&uploadId={}",
            self.object_url(key),
            encode_query_value(upload_id)
        );
        let request = Request::builder()
            .method(Method::PUT)
            .uri(&url)
            .body(())
            .map_err(request_failure)?;
        let (mut parts, _) = request.into_parts();
        self.signer
            .sign(&mut parts, Some(expire))
            .await
            .map_err(sign_failure)?;
        parts.headers.remove(HOST);
        let headers = parts
            .headers
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect::<BTreeMap<_, _>>();

        Ok(PresignedTransfer {
            uri: parts.uri.to_string(),
            headers,
        })
    }

    /// Lists every uploaded part, following `ListParts` pagination.
    pub(super) async fn list_parts(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<Vec<UploadedPart>, BlobsError> {
        let mut parts = Vec::new();
        let mut marker = None;
        loop {
            let mut url = format!(
                "{}?uploadId={}&max-parts={LIST_PARTS_PAGE_SIZE}",
                self.object_url(key),
                encode_query_value(upload_id)
            );
            if let Some(marker) = marker {
                url.push_str(&format!("&part-number-marker={marker}"));
            }
            let request = self.sign_headers(Method::GET, &url, &[], &[]).await?;
            let body = self.send("ListParts", request, Bytes::new()).await?;
            let page: ListPartsResult = parse_xml(&body).ok_or_else(|| malformed("ListParts"))?;
            let next = page.next_marker(marker)?;
            parts.extend(page.part.into_iter().map(|part| UploadedPart {
                part_number: part.part_number,
                etag: part.etag,
                size: part.size,
            }));
            let Some(next) = next else {
                return Ok(parts);
            };
            marker = Some(next);
        }
    }

    /// Completes one multipart upload with the listed parts.
    pub(super) async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[UploadedPart],
    ) -> Result<(), BlobsError> {
        let xml = complete_multipart_xml(parts);
        let url = format!(
            "{}?uploadId={}",
            self.object_url(key),
            encode_query_value(upload_id)
        );
        let request = self
            .sign_headers(Method::POST, &url, xml.as_bytes(), &[])
            .await?;
        self.send("CompleteMultipartUpload", request, Bytes::from(xml))
            .await?;
        Ok(())
    }

    /// Aborts one multipart upload; an already absent upload is the requested state.
    pub(super) async fn abort_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<(), BlobsError> {
        let url = format!(
            "{}?uploadId={}",
            self.object_url(key),
            encode_query_value(upload_id)
        );
        let request = self.sign_headers(Method::DELETE, &url, &[], &[]).await?;
        self.send("AbortMultipartUpload", request, Bytes::new())
            .await?;
        Ok(())
    }

    fn object_url(&self, key: &str) -> String {
        let path = build_absolute_path(&self.root, key);
        format!("{}/{}", self.endpoint, percent_encode_path(&path))
    }

    async fn sign_headers(
        &self,
        method: Method,
        url: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
    ) -> Result<http::request::Parts, BlobsError> {
        let mut builder = Request::builder().method(method).uri(url);
        for (name, value) in extra_headers {
            builder = builder.header(*name, *value);
        }
        if !body.is_empty() {
            builder = builder
                .header(CONTENT_TYPE, "application/xml")
                .header(CONTENT_LENGTH, body.len().to_string());
        }
        let payload_hash = if body.is_empty() {
            EMPTY_STRING_SHA256.to_owned()
        } else {
            hex_digest(Sha256::digest(body))
        };
        builder = builder.header(X_AMZ_CONTENT_SHA256, payload_hash);
        let request = builder.body(()).map_err(request_failure)?;
        let (mut parts, _) = request.into_parts();
        self.signer
            .sign(&mut parts, None)
            .await
            .map_err(sign_failure)?;
        parts.headers.remove(HOST);
        Ok(parts)
    }

    async fn send(
        &self,
        operation: &'static str,
        parts: http::request::Parts,
        body: Bytes,
    ) -> Result<Bytes, BlobsError> {
        let abort = parts.method == Method::DELETE;
        let response = self
            .http
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(transport_failure)?;
        let status = response.status();
        let body = response.bytes().await.map_err(transport_failure)?;
        // CompleteMultipartUpload can return an XML error with HTTP 200.
        let code = parse_xml::<S3Error>(&body).map(|error| error.code);
        if (status.is_success() && code.is_none())
            || (abort && code.as_deref() == Some("NoSuchUpload"))
        {
            Ok(body)
        } else {
            Err(http_failure(operation, status, code.as_deref()))
        }
    }
}

/// Resolves the service endpoint as opendal's S3 builder does: the scheme, the
/// bucket in path or virtual-host position, and the regional AWS template.
fn build_endpoint(storage: &S3Storage) -> String {
    let bucket = storage.bucket.as_str();
    let mut endpoint = normalize_endpoint_scheme(&storage.endpoint);
    endpoint = endpoint.replace(&format!("//{bucket}."), "//");
    if let Ok(url) = reqwest::Url::parse(&endpoint) {
        endpoint = url.to_string().trim_end_matches('/').to_owned();
    }
    let endpoint = if endpoint == "https://s3.amazonaws.com" {
        format!("https://s3.{}.amazonaws.com", storage.region)
    } else {
        endpoint
    };
    if storage.virtual_host {
        endpoint.replace("//", &format!("//{bucket}."))
    } else {
        format!("{endpoint}/{bucket}")
    }
}

fn normalize_endpoint_scheme(endpoint: &str) -> String {
    if let Some(prefix) = endpoint.get(..7)
        && prefix.eq_ignore_ascii_case("http://")
    {
        format!("http://{}", &endpoint[7..])
    } else if let Some(prefix) = endpoint.get(..8)
        && prefix.eq_ignore_ascii_case("https://")
    {
        format!("https://{}", &endpoint[8..])
    } else {
        format!("https://{endpoint}")
    }
}

/// Percent-encodes one query value, including `/`, `+`, and `=`, so an upload
/// id survives signing and delivery unchanged.
fn encode_query_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

fn parse_xml<T: DeserializeOwned>(body: &[u8]) -> Option<T> {
    let text = std::str::from_utf8(body).ok()?;
    quick_xml::de::from_str(text).ok()
}

fn request_failure(error: http::Error) -> BlobsError {
    BlobsError::Backend(
        opendal::Error::new(
            ErrorKind::ConfigInvalid,
            "building the S3 multipart request",
        )
        .with_operation("s3::multipart")
        .set_source(error),
    )
}

fn sign_failure(error: opendal::reqsign_core::Error) -> BlobsError {
    BlobsError::Backend(new_request_sign_error(error.into()))
}

fn transport_failure(error: reqwest::Error) -> BlobsError {
    let temporary = !error.is_builder();
    let kind = if error.is_builder() {
        ErrorKind::ConfigInvalid
    } else {
        ErrorKind::Unexpected
    };
    BlobsError::Backend(
        opendal::Error::new(kind, "the S3 multipart request failed")
            .with_operation("s3::multipart")
            .with_temporary(temporary)
            .set_source(error.without_url()),
    )
}

fn http_failure(operation: &'static str, status: StatusCode, code: Option<&str>) -> BlobsError {
    let temporary = status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || matches!(
            code,
            Some("InternalError" | "ServiceUnavailable" | "SlowDown" | "RequestTimeout")
        );
    let kind = if code == Some("NoSuchUpload") || status == StatusCode::NOT_FOUND {
        ErrorKind::NotFound
    } else if status == StatusCode::FORBIDDEN {
        ErrorKind::PermissionDenied
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        ErrorKind::RateLimited
    } else {
        ErrorKind::Unexpected
    };
    BlobsError::Backend(
        opendal::Error::new(
            kind,
            format!("S3 multipart {operation} failed (HTTP {})", status.as_u16()),
        )
        .with_operation("s3::multipart")
        .with_temporary(temporary),
    )
}

fn malformed(operation: &'static str) -> BlobsError {
    BlobsError::Backend(
        opendal::Error::new(
            ErrorKind::Unexpected,
            format!("S3 multipart {operation} returned an unreadable response"),
        )
        .with_operation("s3::multipart"),
    )
}

fn complete_multipart_xml(parts: &[UploadedPart]) -> String {
    let mut xml = String::from("<CompleteMultipartUpload>");
    for part in parts {
        let etag = quick_xml::escape::escape(part.etag.as_str());
        let _ = write!(
            xml,
            "<Part><PartNumber>{}</PartNumber><ETag>{etag}</ETag></Part>",
            part.part_number
        );
    }
    xml.push_str("</CompleteMultipartUpload>");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage(endpoint: &str, prefix: &str) -> S3Storage {
        S3Storage {
            bucket: "bucket".to_owned(),
            region: "us-west-2".to_owned(),
            prefix: prefix.to_owned(),
            endpoint: endpoint.to_owned(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        }
    }

    fn signed_client() -> S3MultipartClient {
        S3MultipartClient::new(
            &storage("http://127.0.0.1:9", "team a"),
            Some(StaticCredentials {
                access_key: "AKIDEXAMPLE".to_owned(),
                secret_key: "secret".to_owned(),
                session_token: Some("session-token".to_owned()),
            }),
            Duration::from_secs(30),
        )
        .unwrap()
    }

    #[test]
    fn endpoints_match_the_operator_layout() {
        assert_eq!(build_endpoint(&storage("", "")), "https:///bucket");
        assert_eq!(
            build_endpoint(&storage("https://s3.amazonaws.com", "")),
            "https://s3.us-west-2.amazonaws.com/bucket"
        );
        let mut virtual_host = storage("https://s3.amazonaws.com", "");
        virtual_host.virtual_host = true;
        assert_eq!(
            build_endpoint(&virtual_host),
            "https://bucket.s3.us-west-2.amazonaws.com"
        );
        assert_eq!(
            build_endpoint(&storage("HTTP://bucket.example.com/", "")),
            "http://example.com/bucket"
        );
    }

    #[test]
    fn query_values_encode_upload_ids_fully() {
        assert_eq!(encode_query_value("u+1/2=3"), "u%2B1%2F2%3D3");
        assert_eq!(encode_query_value("-_.~"), "-_.~");
    }

    #[tokio::test]
    async fn presigned_parts_keep_the_root_region_upload_id_and_session_token() {
        let signed = signed_client()
            .presign_upload_part(
                "workspaces/01900000-0000-7000-8000-000000000001/gen-1-0123456789ab.tar.zst",
                "u+1/2=",
                3,
                Duration::from_secs(900),
            )
            .await
            .unwrap();

        assert!(
            signed
                .uri
                .starts_with("http://127.0.0.1:9/bucket/team%20a/workspaces/"),
            "{}",
            signed.uri
        );
        assert!(signed.uri.contains("partNumber=3"), "{}", signed.uri);
        assert!(
            signed.uri.contains("uploadId=u%2B1%2F2%3D"),
            "{}",
            signed.uri
        );
        assert!(
            signed.uri.contains("us-west-2%2Fs3%2Faws4_request"),
            "{}",
            signed.uri
        );
        assert!(
            signed.uri.contains("X-Amz-Security-Token=session-token"),
            "{}",
            signed.uri
        );
    }

    #[tokio::test]
    async fn header_auth_carries_the_session_token_and_region() {
        let parts = signed_client()
            .sign_headers(Method::GET, "http://127.0.0.1:9/bucket/key", &[], &[])
            .await
            .unwrap();

        assert_eq!(
            parts.headers.get("x-amz-security-token").unwrap(),
            "session-token"
        );
        assert!(
            parts
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("us-west-2/s3/aws4_request")
        );
    }

    fn list_parts_xml(truncated: bool, next: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListPartsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Bucket>bucket</Bucket><Key>key</Key><UploadId>upload</UploadId>\
             <PartNumberMarker>0</PartNumberMarker><MaxParts>1000</MaxParts>\
             <IsTruncated>{truncated}</IsTruncated>{next}\
             <Part><PartNumber>1</PartNumber>\
             <LastModified>2015-10-28T22:01:13.000Z</LastModified>\
             <ETag>etag</ETag><Size>5</Size></Part></ListPartsResult>"
        )
    }

    #[test]
    fn a_complete_listing_tolerates_an_empty_next_marker() {
        for empty in [
            "<NextPartNumberMarker/>",
            "<NextPartNumberMarker></NextPartNumberMarker>",
        ] {
            let page: ListPartsResult = parse_xml(list_parts_xml(false, empty).as_bytes()).unwrap();
            assert_eq!(page.part.len(), 1);
            assert_eq!(page.next_marker(None).unwrap(), None);
        }
    }

    #[test]
    fn a_truncated_listing_requires_a_forward_marker_below_the_limit() {
        let page = |marker: Option<&str>| ListPartsResult {
            is_truncated: true,
            next_part_number_marker: marker.map(str::to_owned),
            part: Vec::new(),
        };
        assert_eq!(page(Some("5")).next_marker(None).unwrap(), Some(5));
        assert_eq!(page(Some("9999")).next_marker(None).unwrap(), Some(9999));
        assert_eq!(page(Some("6")).next_marker(Some(5)).unwrap(), Some(6));
        for invalid in [
            None,
            Some(""),
            Some("0"),
            Some("not-a-number"),
            Some("4294967296"),
            Some("10000"),
        ] {
            assert!(
                page(invalid).next_marker(None).is_err(),
                "{invalid:?} must not continue the listing"
            );
        }
        assert!(page(Some("5")).next_marker(Some(5)).is_err());
        assert!(page(Some("4")).next_marker(Some(5)).is_err());
    }
}
