//! A tiny S3-compatible fake used by Workspace archive unit tests.

use std::sync::{Arc, Mutex};

use axum::Router;

/// A tiny S3-compatible fake for Workspace archive tests.
///
/// It ignores signatures and stores objects by key (the path after the bucket),
/// answering `PUT`, `HEAD`, `GET`, and `DELETE` the way opendal expects.
#[derive(Clone, Default)]
pub(crate) struct FakeStore {
    pub(crate) objects: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
}

impl FakeStore {
    pub(crate) fn len(&self, key: &str) -> Option<u64> {
        self.objects
            .lock()
            .unwrap()
            .get(key)
            .map(|bytes| bytes.len() as u64)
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
        let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Name>neha</Name><Prefix>test/</Prefix><KeyCount>0</KeyCount>\
             <MaxKeys>1</MaxKeys><IsTruncated>false</IsTruncated></ListBucketResult>"
            .to_owned();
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
        store.objects.lock().unwrap().remove(&key);
        return response(StatusCode::NO_CONTENT, &[], Vec::new());
    }
    response(StatusCode::METHOD_NOT_ALLOWED, &[], Vec::new())
}

pub(crate) async fn fake_s3() -> (String, FakeStore) {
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
