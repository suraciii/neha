//! A tiny S3-compatible fake used by Workspace archive unit tests.

use std::sync::{Arc, Mutex};

use axum::Router;

/// A tiny S3-compatible fake for Workspace archive tests.
///
/// It ignores signatures and stores objects by key (the path after the bucket),
/// answering `PUT`, `HEAD`, `GET`, and `DELETE` the way opendal expects.
#[derive(Clone, Default)]
pub struct FakeStore {
    /// The stored objects, keyed by object key after the bucket.
    pub objects: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    /// Whether every `DELETE` answers `500`.
    pub fail_delete: Arc<std::sync::atomic::AtomicBool>,
    /// How many `DELETE` requests reached the fake.
    pub delete_attempts: Arc<std::sync::atomic::AtomicUsize>,
    /// Per-object LastModified override: `Some(iso)` replaces the default old
    /// timestamp, `None` omits the element (missing metadata).
    pub last_modified: Arc<Mutex<std::collections::HashMap<String, Option<String>>>>,
    /// Whether every request stalls before any response.
    pub stall: Arc<std::sync::atomic::AtomicBool>,
    /// How many requests reached the stall.
    pub stall_hits: Arc<std::sync::atomic::AtomicUsize>,
    /// Releases requests stalled after [`FakeStore::set_stall`] is turned off.
    pub stall_release: Arc<tokio::sync::Notify>,
}

impl FakeStore {
    /// Makes every following `DELETE` answer `500` when `fail` is true.
    pub fn set_delete_failure(&self, fail: bool) {
        self.fail_delete
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns how many `DELETE` requests reached the fake.
    pub fn delete_attempts(&self) -> usize {
        self.delete_attempts
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Overrides one listed object's `LastModified`; `None` omits the element.
    pub fn set_last_modified(&self, key: &str, value: Option<&str>) {
        self.last_modified
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.map(str::to_owned));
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

    /// Returns how many requests reached the stall.
    pub fn stall_hits(&self) -> usize {
        self.stall_hits.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Releases every request currently waiting in the stall.
    pub fn release_stalled(&self) {
        self.stall_release.notify_waiters();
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
    if store.stall.load(std::sync::atomic::Ordering::SeqCst) {
        store
            .stall_hits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        loop {
            let released = store.stall_release.notified();
            if !store.stall.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            released.await;
        }
    }
    let body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let key = path
        .strip_prefix("/neha/")
        .unwrap_or_else(|| path.trim_start_matches('/'))
        .to_owned();
    let response = |status: StatusCode, headers: &[(&str, String)], body: Vec<u8>| {
        let mut builder = Response::builder().status(status);
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        builder.body(Body::from(body)).unwrap()
    };
    let object = store.objects.lock().unwrap().get(&key).cloned();
    if method == Method::GET && query.contains("list-type=2") {
        let prefix = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("prefix="))
            .map(percent_decode)
            .unwrap_or_default();
        let mut entries: Vec<(String, usize)> = store
            .objects
            .lock()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .map(|(key, bytes)| (key.clone(), bytes.len()))
            .collect();
        entries.sort();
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
             <Name>neha</Name><Prefix>{prefix}</Prefix><KeyCount>{}</KeyCount>\
             <MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>",
            entries.len()
        );
        return response(
            StatusCode::OK,
            &[(header::CONTENT_TYPE.as_str(), "application/xml".to_owned())],
            body.into_bytes(),
        );
    }
    if method == Method::PUT {
        store.objects.lock().unwrap().insert(key, body.to_vec());
        return response(
            StatusCode::OK,
            &[(header::ETAG.as_str(), "\"fake\"".to_owned())],
            Vec::new(),
        );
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
    ];
    if method == Method::HEAD {
        return response(StatusCode::OK, &headers, Vec::new());
    }
    if method == Method::GET {
        return response(StatusCode::OK, &headers, object);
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
        store.objects.lock().unwrap().remove(&key);
        return response(StatusCode::NO_CONTENT, &[], Vec::new());
    }
    response(StatusCode::METHOD_NOT_ALLOWED, &[], Vec::new())
}

/// Starts the fake S3 server on an ephemeral loopback port.
pub async fn fake_s3() -> (String, FakeStore) {
    let store = FakeStore::default();
    let app = Router::new()
        .fallback(axum::routing::any(fake_s3_handler))
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), store)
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
