//! A tiny S3-compatible fake used by Workspace archive unit tests.

use std::sync::{Arc, Mutex};

use axum::Router;

/// Multipart uploads in progress, keyed by upload id and then part number.
pub type MultipartUploads =
    Arc<Mutex<std::collections::HashMap<String, std::collections::BTreeMap<usize, Vec<u8>>>>>;

/// A tiny S3-compatible fake for Workspace archive tests.
///
/// It ignores signatures and stores objects by key (the path after the bucket),
/// answering `PUT`, `HEAD`, `GET`, and `DELETE` the way opendal expects.
#[derive(Clone, Default)]
pub struct FakeStore {
    /// The stored objects, keyed by object key after the bucket.
    pub objects: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    /// When set, the next direct object `PUT` stores these bytes instead of
    /// the request body, standing in for a concurrent conflicting writer.
    pub put_stored_bytes: Arc<Mutex<Option<Vec<u8>>>>,
    /// How many `ListObjectsV2` requests reached the fake.
    pub list_requests: Arc<std::sync::atomic::AtomicUsize>,
    /// How many object entries the fake returned across list responses.
    pub list_entries: Arc<std::sync::atomic::AtomicUsize>,
    /// Whether every `DELETE` answers `500`.
    pub fail_delete: Arc<std::sync::atomic::AtomicBool>,
    /// Whether every `CopyObject` answers `500`.
    pub fail_copy: Arc<std::sync::atomic::AtomicBool>,
    /// Whether every `CopyObject` answers like a store that does not support
    /// server-side copy (`NoSuchBucket`, which OpenDAL classifies as
    /// `ConfigInvalid`, the same fallback arm as `Unsupported`).
    pub unsupported_copy: Arc<std::sync::atomic::AtomicBool>,
    /// Whether any request carrying `If-None-Match` is rejected with `400
    /// NotImplemented` (like Aliyun OSS's S3-compatible endpoint).
    pub reject_if_none_match: Arc<std::sync::atomic::AtomicBool>,
    /// Whether every object `PUT` (including `CopyObject`) answers `403 AccessDenied`.
    pub deny_put: Arc<std::sync::atomic::AtomicBool>,
    /// Whether every `HEAD` answers `403 Forbidden`.
    pub deny_head: Arc<std::sync::atomic::AtomicBool>,
    /// How many object `PUT` requests (non-copy, non-multipart) reached the fake.
    pub put_attempts: Arc<std::sync::atomic::AtomicUsize>,
    /// How many `CopyObject` requests reached the fake.
    pub copy_attempts: Arc<std::sync::atomic::AtomicUsize>,
    /// How many `HEAD` requests reached the fake.
    pub head_attempts: Arc<std::sync::atomic::AtomicUsize>,
    /// How many `DELETE` requests reached the fake.
    pub delete_attempts: Arc<std::sync::atomic::AtomicUsize>,
    /// Object keys deleted via `DELETE`, in arrival order.
    pub deleted_keys: Arc<Mutex<Vec<String>>>,
    /// Per-object LastModified override: `Some(iso)` replaces the default old
    /// timestamp, `None` omits the element (missing metadata).
    pub last_modified: Arc<Mutex<std::collections::HashMap<String, Option<String>>>>,
    /// Whether every request stalls before any response.
    pub stall: Arc<std::sync::atomic::AtomicBool>,
    /// Whether every multipart part upload stalls before any response.
    pub stall_parts: Arc<std::sync::atomic::AtomicBool>,
    /// How many requests reached the stall.
    pub stall_hits: Arc<std::sync::atomic::AtomicUsize>,
    /// How many multipart part uploads the fake accepted.
    pub part_uploads: Arc<std::sync::atomic::AtomicUsize>,
    /// How many multipart uploads were aborted via `DELETE ?uploadId=...`.
    pub aborted_uploads: Arc<std::sync::atomic::AtomicUsize>,
    /// Multipart uploads in progress, keyed by upload id and part number.
    pub uploads: MultipartUploads,
    /// The next multipart upload id.
    pub next_upload: Arc<std::sync::atomic::AtomicUsize>,
    /// The largest number of parts one `ListParts` page returns; zero uses
    /// the request's own `max-parts`.
    pub list_parts_page_size: Arc<std::sync::atomic::AtomicUsize>,
    /// How many `ListParts` requests reached the fake.
    pub list_parts_requests: Arc<std::sync::atomic::AtomicUsize>,
    /// Whether `CompleteMultipartUpload` answers `200 OK` with an XML error.
    pub complete_200_error: Arc<std::sync::atomic::AtomicBool>,
    /// Releases requests stalled after [`FakeStore::set_stall`] is turned off.
    pub stall_release: Arc<tokio::sync::Notify>,
    /// Notified whenever `stall_hits` increments or `uploads` loses an entry.
    pub state_changed: Arc<tokio::sync::Notify>,
}

impl FakeStore {
    /// Makes every following `DELETE` answer `500` when `fail` is true.
    pub fn set_delete_failure(&self, fail: bool) {
        self.fail_delete
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes every following `CopyObject` answer `500` when `fail` is true.
    pub fn set_copy_failure(&self, fail: bool) {
        self.fail_copy
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes every following `CopyObject` report unsupported when `unsupported` is true.
    pub fn set_unsupported_copy(&self, unsupported: bool) {
        self.unsupported_copy
            .store(unsupported, std::sync::atomic::Ordering::SeqCst);
    }

    /// Rejects every request carrying `If-None-Match` with `400 NotImplemented`.
    pub fn set_reject_if_none_match(&self, reject: bool) {
        self.reject_if_none_match
            .store(reject, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes every following `PUT` (including `CopyObject`) answer `403 AccessDenied`.
    pub fn set_deny_put(&self, deny: bool) {
        self.deny_put
            .store(deny, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes every following `HEAD` answer `403 Forbidden`.
    pub fn set_deny_head(&self, deny: bool) {
        self.deny_head
            .store(deny, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns how many object `PUT` requests (non-copy, non-multipart) reached the fake.
    pub fn put_attempts(&self) -> usize {
        self.put_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many `CopyObject` requests reached the fake.
    pub fn copy_attempts(&self) -> usize {
        self.copy_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many `HEAD` requests reached the fake.
    pub fn head_attempts(&self) -> usize {
        self.head_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many `DELETE` requests reached the fake.
    pub fn delete_attempts(&self) -> usize {
        self.delete_attempts
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the object keys deleted via `DELETE`, in arrival order.
    pub fn deleted_keys(&self) -> Vec<String> {
        self.deleted_keys.lock().unwrap().clone()
    }

    /// Overrides one listed object's `LastModified`; `None` omits the element.
    pub fn set_last_modified(&self, key: &str, value: Option<&str>) {
        self.last_modified
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.map(str::to_owned));
    }

    /// Stores `bytes` instead of the next direct object `PUT` body.
    pub fn set_put_stored_bytes(&self, bytes: &[u8]) {
        *self.put_stored_bytes.lock().unwrap() = Some(bytes.to_vec());
    }

    /// Returns how many `ListObjectsV2` requests reached the fake.
    pub fn list_requests(&self) -> usize {
        self.list_requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many object entries the fake returned across list responses.
    pub fn list_entries(&self) -> usize {
        self.list_entries.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the stored length of one object, if it exists.
    pub fn len(&self, key: &str) -> Option<u64> {
        self.objects
            .lock()
            .unwrap()
            .get(key)
            .map(|bytes| bytes.len() as u64)
    }

    /// Stalls every following request when `stall` is true.
    pub fn set_stall(&self, stall: bool) {
        self.stall.store(stall, std::sync::atomic::Ordering::SeqCst);
    }

    /// Stalls every following multipart part upload when `stall` is true.
    pub fn set_part_stall(&self, stall: bool) {
        self.stall_parts
            .store(stall, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns how many requests reached the stall.
    pub fn stall_hits(&self) -> usize {
        self.stall_hits.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many multipart part uploads the fake accepted.
    pub fn part_uploads(&self) -> usize {
        self.part_uploads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many multipart uploads were aborted.
    pub fn aborted_uploads(&self) -> usize {
        self.aborted_uploads
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns how many multipart uploads are still in progress.
    pub fn pending_uploads(&self) -> usize {
        self.uploads.lock().unwrap().len()
    }

    /// Limits how many parts one `ListParts` page returns.
    pub fn set_list_parts_page_size(&self, size: usize) {
        self.list_parts_page_size
            .store(size, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns how many `ListParts` requests reached the fake.
    pub fn list_parts_requests(&self) -> usize {
        self.list_parts_requests
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Makes every following complete answer `200 OK` with an XML error body.
    pub fn set_complete_200_error(&self, fail: bool) {
        self.complete_200_error
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Releases every request currently waiting in the stall.
    pub fn release_stalled(&self) {
        self.stall_release.notify_waiters();
    }

    /// Waits until [`Self::stall_hits`] exceeds `before`.
    pub async fn wait_stall_hits_gt(&self, before: usize) {
        loop {
            let changed = self.state_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.stall_hits() > before {
                return;
            }
            changed.await;
        }
    }

    /// Waits until no multipart uploads remain in progress.
    pub async fn wait_pending_uploads_empty(&self) {
        loop {
            let changed = self.state_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.pending_uploads() == 0 {
                return;
            }
            changed.await;
        }
    }
}

async fn fake_s3_handler(
    axum::extract::State(store): axum::extract::State<FakeStore>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::{Method, StatusCode, header};
    use axum::response::Response;

    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let if_none_match = request
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == "*");
    let copy_source = request
        .headers()
        .get("x-amz-copy-source")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let request_range = request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let is_part_upload = method == Method::PUT && query.contains("partNumber=");
    if store.stall.load(std::sync::atomic::Ordering::SeqCst)
        || (is_part_upload && store.stall_parts.load(std::sync::atomic::Ordering::SeqCst))
    {
        store
            .stall_hits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        store.state_changed.notify_waiters();
        loop {
            let released = store.stall_release.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if !store.stall.load(std::sync::atomic::Ordering::SeqCst)
                && !(is_part_upload && store.stall_parts.load(std::sync::atomic::Ordering::SeqCst))
            {
                break;
            }
            released.await;
        }
    }
    let body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let trimmed = path.trim_start_matches('/');
    let (bucket, raw_key) = match trimmed.split_once('/') {
        Some((bucket, key)) => (bucket, key),
        None => (trimmed, ""),
    };
    let bucket = if bucket.is_empty() { "neha" } else { bucket };
    let key = raw_key.to_owned();
    let response = |status: StatusCode, headers: &[(&str, String)], body: Vec<u8>| {
        let mut builder = Response::builder().status(status);
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        builder.body(Body::from(body)).unwrap()
    };
    let reject_if_none_match = store
        .reject_if_none_match
        .load(std::sync::atomic::Ordering::SeqCst);
    let reject_conditional_response = || {
        response(
            StatusCode::BAD_REQUEST,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
            <Error><Code>NotImplemented</Code>\
            <Message>A header you provided implies functionality that is not implemented.</Message>\
            </Error>"
                .to_vec(),
        )
    };
    let object = store.objects.lock().unwrap().get(&key).cloned();
    let query_parameter = |name: &str| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key == name).then(|| percent_decode(value))
        })
    };
    if method == Method::POST && query_parameter("delete").is_some() {
        store
            .delete_attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if store.fail_delete.load(std::sync::atomic::Ordering::SeqCst) {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &[],
                b"s3 delete failed".to_vec(),
            );
        }
        let xml = String::from_utf8_lossy(&body);
        let mut deleted = String::new();
        let mut objects = store.objects.lock().unwrap();
        let mut rest = xml.as_ref();
        while let Some(start) = rest.find("<Key>") {
            rest = &rest[start + "<Key>".len()..];
            let Some(end) = rest.find("</Key>") else {
                break;
            };
            let object_key = &rest[..end];
            objects.remove(object_key);
            deleted.push_str(&format!("<Deleted><Key>{object_key}</Key></Deleted>"));
            rest = &rest[end + "</Key>".len()..];
        }
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <DeleteResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{deleted}</DeleteResult>"
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::POST && query.contains("uploads") {
        let upload_id = format!(
            "upload-{}",
            store
                .next_upload
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        store
            .uploads
            .lock()
            .unwrap()
            .insert(upload_id.clone(), std::collections::BTreeMap::new());
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <InitiateMultipartUploadResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Bucket>{bucket}</Bucket><Key>{key}</Key><UploadId>{upload_id}</UploadId>\
             </InitiateMultipartUploadResult>"
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::POST
        && let Some(upload_id) = query_parameter("uploadId")
    {
        if if_none_match && reject_if_none_match {
            return reject_conditional_response();
        }
        if store
            .complete_200_error
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return response(
                StatusCode::OK,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("InternalError"),
            );
        }
        let mut uploads = store.uploads.lock().unwrap();
        let Some(parts) = uploads.get(&upload_id) else {
            return response(
                StatusCode::NOT_FOUND,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("NoSuchUpload"),
            );
        };
        let Some(requested) =
            parse_complete_parts(&String::from_utf8_lossy(&body)).filter(|parts| !parts.is_empty())
        else {
            return response(
                StatusCode::BAD_REQUEST,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("MalformedXML"),
            );
        };
        let mut assembled = Vec::new();
        for (number, etag) in &requested {
            let Some(bytes) = parts.get(number) else {
                return response(
                    StatusCode::BAD_REQUEST,
                    &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                    s3_error_body("InvalidPart"),
                );
            };
            if part_etag(*number, bytes) != *etag {
                return response(
                    StatusCode::BAD_REQUEST,
                    &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                    s3_error_body("InvalidPart"),
                );
            }
            assembled.extend_from_slice(bytes);
        }
        {
            let mut objects = store.objects.lock().unwrap();
            if if_none_match && objects.contains_key(&key) {
                // Like S3, a conditional complete that loses to an existing
                // object returns 412 without cleaning up the incomplete
                // multipart upload.
                return response(StatusCode::PRECONDITION_FAILED, &[], Vec::new());
            }
            uploads.remove(&upload_id);
            objects.insert(key, assembled);
        }
        drop(uploads);
        store.state_changed.notify_waiters();
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <CompleteMultipartUploadResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Location>http://fake/{bucket}</Location><Bucket>{bucket}</Bucket>\
             <Key>object</Key><ETag>\"fake\"</ETag>\
             </CompleteMultipartUploadResult>"
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::DELETE
        && let Some(upload_id) = query_parameter("uploadId")
    {
        let mut uploads = store.uploads.lock().unwrap();
        if uploads.remove(&upload_id).is_none() {
            return response(
                StatusCode::NOT_FOUND,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("NoSuchUpload"),
            );
        }
        // Increment while holding `uploads` so any caller observing
        // `pending_uploads() == 0` already sees the updated abort count.
        store
            .aborted_uploads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(uploads);
        store.state_changed.notify_waiters();
        return response(StatusCode::NO_CONTENT, &[], Vec::new());
    }
    if method == Method::GET
        && let Some(upload_id) = query_parameter("uploadId")
    {
        store
            .list_parts_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let uploads = store.uploads.lock().unwrap();
        let Some(parts) = uploads.get(&upload_id) else {
            return response(
                StatusCode::NOT_FOUND,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("NoSuchUpload"),
            );
        };
        let requested = query_parameter("max-parts")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(1000);
        let configured = store
            .list_parts_page_size
            .load(std::sync::atomic::Ordering::SeqCst);
        let page_size = if configured == 0 {
            requested
        } else {
            configured.min(requested).max(1)
        };
        let marker = query_parameter("part-number-marker")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let matching: Vec<_> = parts
            .iter()
            .filter(|(number, _)| **number > marker)
            .collect();
        let truncated = matching.len() > page_size;
        let page = &matching[..matching.len().min(page_size)];
        let mut part_xml = String::new();
        for (number, bytes) in page {
            part_xml.push_str(&format!(
                "<Part><PartNumber>{number}</PartNumber>\
                 <LastModified>2015-10-21T07:28:00.000Z</LastModified>\
                 <ETag>{}</ETag><Size>{}</Size></Part>",
                part_etag(**number, bytes),
                bytes.len()
            ));
        }
        let next = if truncated {
            page.last()
                .map(|(number, _)| format!("<NextPartNumberMarker>{number}</NextPartNumberMarker>"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListPartsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Bucket>{bucket}</Bucket><Key>{key}</Key><UploadId>{upload_id}</UploadId>\
             <PartNumberMarker>{marker}</PartNumberMarker><MaxParts>{page_size}</MaxParts>\
             <IsTruncated>{truncated}</IsTruncated>{next}{part_xml}</ListPartsResult>"
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::GET && query.contains("list-type=2") {
        store
            .list_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let prefix = query_parameter("prefix").unwrap_or_default();
        let max_keys = query_parameter("max-keys")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(1000);
        let continuation = query_parameter("continuation-token").unwrap_or_default();
        let start_after = query_parameter("start-after").unwrap_or_default();
        let marker = if continuation.is_empty() {
            start_after
        } else {
            continuation
        };
        let mut entries: Vec<(String, usize)> = store
            .objects
            .lock()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix) && key.as_str() > marker.as_str())
            .map(|(key, bytes)| (key.clone(), bytes.len()))
            .collect();
        entries.sort();
        let truncated = entries.len() > max_keys;
        entries.truncate(max_keys);
        store
            .list_entries
            .fetch_add(entries.len(), std::sync::atomic::Ordering::SeqCst);
        let next = if truncated {
            entries
                .last()
                .map(|(key, _)| format!("<NextContinuationToken>{key}</NextContinuationToken>"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let overrides = store.last_modified.lock().unwrap().clone();
        let mut contents = String::new();
        for (key, size) in &entries {
            let last_modified = match overrides.get(key) {
                Some(Some(value)) => format!("<LastModified>{value}</LastModified>"),
                Some(None) => String::new(),
                None => "<LastModified>2015-10-21T07:28:00.000Z</LastModified>".to_owned(),
            };
            contents.push_str(&format!(
                "<Contents><Key>{key}</Key>{last_modified}\
                 <ETag>\"fake\"</ETag><Size>{size}</Size></Contents>"
            ));
        }
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Name>{bucket}</Name><Prefix>{prefix}</Prefix><KeyCount>{}</KeyCount>\
             <MaxKeys>{max_keys}</MaxKeys><IsTruncated>{truncated}</IsTruncated>{next}{contents}</ListBucketResult>",
            entries.len()
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::PUT {
        if let (Some(upload_id), Some(part)) =
            (query_parameter("uploadId"), query_parameter("partNumber"))
        {
            let part = part.parse::<usize>().unwrap_or_default();
            let etag = part_etag(part, &body);
            if let Some(upload) = store.uploads.lock().unwrap().get_mut(&upload_id) {
                upload.insert(part, body.to_vec());
                store
                    .part_uploads
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return response(StatusCode::OK, &[(header::ETAG.as_str(), etag)], Vec::new());
            }
            return response(
                StatusCode::NOT_FOUND,
                &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                s3_error_body("NoSuchUpload"),
            );
        }
        {
            if store.deny_put.load(std::sync::atomic::Ordering::SeqCst) {
                return response(
                    StatusCode::FORBIDDEN,
                    &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                    b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                    <Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>"
                        .to_vec(),
                );
            }
            if if_none_match && reject_if_none_match {
                return reject_conditional_response();
            }
            let mut objects = store.objects.lock().unwrap();
            if let Some(source) = copy_source {
                store
                    .copy_attempts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if if_none_match && objects.contains_key(&key) {
                    return response(StatusCode::PRECONDITION_FAILED, &[], Vec::new());
                }
                if store.fail_copy.load(std::sync::atomic::Ordering::SeqCst) {
                    return response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &[],
                        b"s3 copy failed".to_vec(),
                    );
                }
                if store
                    .unsupported_copy
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return response(
                        StatusCode::NOT_FOUND,
                        &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                        b"<Error><Code>NoSuchBucket</Code><Message>copy unsupported</Message></Error>"
                            .to_vec(),
                    );
                }
                let source_trimmed = source.trim_start_matches('/');
                let source_key = source_trimmed
                    .strip_prefix(&format!("{bucket}/"))
                    .unwrap_or(source_trimmed);
                let source = percent_decode(source_key);
                let Some(copied) = objects.get(&source).cloned() else {
                    return response(StatusCode::NOT_FOUND, &[], Vec::new());
                };
                objects.insert(key, copied);
                let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                     <CopyObjectResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
                     <LastModified>2015-10-21T07:28:00.000Z</LastModified>\
                     <ETag>\"fake\"</ETag></CopyObjectResult>";
                return response(
                    StatusCode::OK,
                    &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
                    body.as_bytes().to_vec(),
                );
            }
            store
                .put_attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if if_none_match && objects.contains_key(&key) {
                return response(StatusCode::PRECONDITION_FAILED, &[], Vec::new());
            }
            let stored = store
                .put_stored_bytes
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| body.to_vec());
            objects.insert(key, stored);
        }
        return response(
            StatusCode::OK,
            &[(header::ETAG.as_str(), "\"fake\"".to_owned())],
            Vec::new(),
        );
    }
    if method == Method::DELETE {
        store
            .delete_attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if store.fail_delete.load(std::sync::atomic::Ordering::SeqCst) {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &[],
                b"s3 delete failed".to_vec(),
            );
        }
        let mut objects = store.objects.lock().unwrap();
        objects.remove(&key);
        store.deleted_keys.lock().unwrap().push(key);
        drop(objects);
        return response(StatusCode::NO_CONTENT, &[], Vec::new());
    }
    if method == Method::HEAD {
        store
            .head_attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if store.deny_head.load(std::sync::atomic::Ordering::SeqCst) {
            return response(StatusCode::FORBIDDEN, &[], Vec::new());
        }
    }
    let Some(object) = object else {
        return response(StatusCode::NOT_FOUND, &[], Vec::new());
    };
    let headers = [
        (header::CONTENT_LENGTH.as_str(), object.len().to_string()),
        (header::ETAG.as_str(), "\"fake\"".to_owned()),
        (
            header::LAST_MODIFIED.as_str(),
            "Wed, 21 Oct 2015 07:28:00 GMT".to_owned(),
        ),
        (
            header::CONTENT_TYPE.as_str(),
            "application/octet-stream".to_owned(),
        ),
        (header::ACCEPT_RANGES.as_str(), "bytes".to_owned()),
    ];
    if method == Method::HEAD {
        return response(StatusCode::OK, &headers, Vec::new());
    }
    if method == Method::GET {
        if let Some(spec) = request_range.as_deref() {
            let Some((start, end)) = parse_range(spec, object.len()) else {
                return response(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    &[
                        (
                            header::CONTENT_RANGE.as_str(),
                            format!("bytes */{}", object.len()),
                        ),
                        (header::ACCEPT_RANGES.as_str(), "bytes".to_owned()),
                    ],
                    Vec::new(),
                );
            };
            let part = object[start..=end].to_vec();
            let range_headers = [
                (header::CONTENT_LENGTH.as_str(), part.len().to_string()),
                (
                    header::CONTENT_RANGE.as_str(),
                    format!("bytes {start}-{end}/{}", object.len()),
                ),
                (header::ETAG.as_str(), "\"fake\"".to_owned()),
                (
                    header::CONTENT_TYPE.as_str(),
                    "application/octet-stream".to_owned(),
                ),
                (header::ACCEPT_RANGES.as_str(), "bytes".to_owned()),
            ];
            return response(StatusCode::PARTIAL_CONTENT, &range_headers, part);
        }
        return response(StatusCode::OK, &headers, object);
    }
    response(StatusCode::METHOD_NOT_ALLOWED, &[], Vec::new())
}

/// A running fake S3 server whose background task is aborted on drop.
pub struct FakeS3 {
    endpoint: String,
    store: FakeStore,
    task: tokio::task::JoinHandle<()>,
}

impl FakeS3 {
    /// Starts the fake S3 server on an ephemeral loopback port.
    pub async fn start() -> Self {
        let store = FakeStore::default();
        let app = Router::new()
            .fallback(axum::routing::any(fake_s3_handler))
            .with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            endpoint: format!("http://{address}"),
            store,
            task,
        }
    }

    /// Returns the server's loopback base URL.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Returns the shared fake object store handle.
    pub fn store(&self) -> &FakeStore {
        &self.store
    }

    /// Registers process-scoped test S3 credentials for this server's endpoint.
    pub fn register_credentials(&self, access_key: &str, secret_key: &str) {
        crate::blobs::set_test_s3_credentials_for_endpoint(&self.endpoint, access_key, secret_key);
    }

    /// Builds a path-style `S3Storage` pointing at this server.
    pub fn s3_storage(
        &self,
        bucket: impl Into<String>,
        prefix: impl Into<String>,
    ) -> neha::config::S3Storage {
        neha::config::S3Storage {
            bucket: bucket.into(),
            region: "us-east-1".to_owned(),
            prefix: prefix.into(),
            endpoint: self.endpoint.clone(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        }
    }

    /// Builds a `Storage::S3` pointing at this server.
    pub fn storage(
        &self,
        bucket: impl Into<String>,
        prefix: impl Into<String>,
    ) -> neha::config::Storage {
        neha::config::Storage::S3(self.s3_storage(bucket, prefix))
    }
}

impl Drop for FakeS3 {
    fn drop(&mut self) {
        self.task.abort();
        crate::blobs::clear_test_s3_overrides_for_endpoint(&self.endpoint);
    }
}

fn s3_error_body(code: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <Error><Code>{code}</Code><Message>{code}</Message></Error>"
    )
    .into_bytes()
}

fn part_etag(part: usize, bytes: &[u8]) -> String {
    format!("\"fake-{part}-{}\"", bytes.len())
}

/// Parses one `Range` header against an object of this length. Only a single
/// byte range is served, including the open-ended `bytes=N-` form resumed
/// downloads use.
fn parse_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let spec = header.strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    if start.is_empty() {
        let suffix = end.parse::<usize>().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((len.saturating_sub(suffix), len - 1));
    }
    let start = start.parse::<usize>().ok()?;
    if start >= len {
        return None;
    }
    let end = if end.is_empty() {
        len - 1
    } else {
        end.parse::<usize>().ok()?.min(len - 1)
    };
    (end >= start).then_some((start, end))
}

/// Parses the `PartNumber` and `ETag` pairs of a `CompleteMultipartUpload`
/// body.
fn parse_complete_parts(xml: &str) -> Option<Vec<(usize, String)>> {
    #[derive(serde::Deserialize, Default)]
    #[serde(rename_all = "PascalCase", default)]
    struct CompleteMultipartUpload {
        part: Vec<CompletePart>,
    }

    #[derive(serde::Deserialize, Default)]
    #[serde(rename_all = "PascalCase", default)]
    struct CompletePart {
        part_number: usize,
        #[serde(rename = "ETag")]
        etag: String,
    }

    let request: CompleteMultipartUpload = quick_xml::de::from_str(xml).ok()?;
    Some(
        request
            .part
            .into_iter()
            .map(|part| (part.part_number, part.etag))
            .collect(),
    )
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::FakeS3;
    use crate::blobs::Blobs;

    #[tokio::test]
    async fn strips_arbitrary_bucket_reflects_name_and_deletes_absent_keys_idempotently() {
        let s3 = FakeS3::start().await;
        s3.register_credentials("test", "test");
        let dir = tempfile::tempdir().unwrap();
        let blobs =
            Blobs::open(&dir.path().join("blobs"), &s3.storage("custom-bucket", "p")).unwrap();

        let digest = blobs.put_slice(b"hello").await.unwrap();
        let stored_key = format!("p/{}/{digest}", &digest[..2]);
        assert_eq!(s3.store().len(&stored_key), Some(5));

        let client = reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .unwrap();
        let list_xml = client
            .get(format!(
                "{}/custom-bucket?list-type=2&prefix=p/",
                s3.endpoint()
            ))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            list_xml.contains("<Name>custom-bucket</Name>"),
            "{list_xml}"
        );
        assert!(list_xml.contains(&stored_key), "{list_xml}");

        let absent_delete = client
            .delete(format!("{}/custom-bucket/p/missing-key", s3.endpoint()))
            .send()
            .await
            .unwrap();
        assert_eq!(absent_delete.status(), reqwest::StatusCode::NO_CONTENT);
        assert_eq!(s3.store().deleted_keys(), vec!["p/missing-key".to_owned()]);
        assert_eq!(s3.store().delete_attempts(), 1);

        let endpoint = s3.endpoint().to_owned();
        crate::blobs::set_test_s3_timeout_for_endpoint(
            &endpoint,
            std::time::Duration::from_secs(1),
        );
        assert!(crate::blobs::has_test_s3_overrides_for_endpoint(&endpoint));
        drop(s3);
        assert!(
            !crate::blobs::has_test_s3_overrides_for_endpoint(&endpoint),
            "dropping FakeS3 clears credential and timeout overrides for its endpoint"
        );
        tokio::task::yield_now().await;
        assert!(
            client
                .get(format!("{endpoint}/custom-bucket?list-type=2"))
                .send()
                .await
                .is_err(),
            "dropping FakeS3 stops its server task"
        );
    }
}
