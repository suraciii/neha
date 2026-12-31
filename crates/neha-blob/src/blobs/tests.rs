use std::path::{Path, PathBuf};

use futures_util::StreamExt as _;
use neha::config::{S3Storage, Storage};

use super::{BlobRange, BlobStream, Blobs, BlobsError, DerivedKind, Id, test_s3};
use bytes::Bytes;

/// One process-wide loopback HTTP client for fake-S3 tests.
///
/// Using an empty root cert store avoids reloading `/etc/ssl/certs` per test
/// while still failing closed on any HTTPS request.
#[cfg(feature = "test-support")]
fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("loopback HTTP client")
    });
    &CLIENT
}

#[test]
fn s3_space_purge_removes_only_the_scoped_prefix_and_is_idempotent() {
    async fn seed_space(base: &S3Storage, root: &Path, space_id: Id) -> Vec<(String, u64)> {
        let blobs = Blobs::open(root, &Storage::S3(base.for_space(space_id))).unwrap();
        blobs.put_slice(b"abc").await.unwrap();
        blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
        let key = format!("workspaces/{ABC}/gen-1-000000000001.tar.gz");
        blobs
            .operator
            .write(&key, b"workspace".to_vec())
            .await
            .unwrap();
        vec![
            (format!("spaces/{space_id}/{}/{}", &ABC[..2], ABC), 3),
            (format!("spaces/{space_id}/plugins/{ABC}.tar.gz"), 7),
            (
                format!("spaces/{space_id}/workspaces/{ABC}/gen-1-000000000001.tar.gz"),
                9,
            ),
        ]
    }

    test_s3::block_on(async {
        let Some(base) = test_s3::storage() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = local_blobs_dir(&directory);
        let first = Id::new();
        let second = Id::new();
        seed_space(&base, &root, first).await;
        let remaining = seed_space(&base, &root, second).await;

        super::purge_s3_space(&base, first).await.unwrap();
        assert_eq!(test_s3::objects(&base).await, remaining);
        super::purge_s3_space(&base, first).await.unwrap();
        assert_eq!(test_s3::objects(&base).await, remaining);

        let canary = S3Storage {
            prefix: test_s3::unique_prefix(),
            ..base.clone()
        };
        test_s3::write_object(&canary, ABC, b"keep").await;
        let empty_base = S3Storage {
            prefix: String::new(),
            ..base
        };
        let first = Id::new();
        let second = Id::new();
        seed_space(&empty_base, &root, first).await;
        seed_space(&empty_base, &root, second).await;
        let remaining = vec![
            (format!("{}/{}", &ABC[..2], ABC), 3),
            (format!("plugins/{ABC}.tar.gz"), 7),
            (format!("workspaces/{ABC}/gen-1-000000000001.tar.gz"), 9),
        ];

        super::purge_s3_space(&empty_base, first).await.unwrap();
        assert!(
            test_s3::objects(&empty_base.for_space(first))
                .await
                .is_empty()
        );
        assert_eq!(
            test_s3::objects(&empty_base.for_space(second)).await,
            remaining
        );
        assert_eq!(
            test_s3::objects(&canary).await,
            [(format!("{}/{}", &ABC[..2], ABC), 4)],
            "an empty base prefix must not remove the rest of the bucket"
        );
        super::purge_s3_space(&empty_base, first).await.unwrap();
        assert_eq!(
            test_s3::objects(&empty_base.for_space(second)).await,
            remaining
        );
        super::purge_s3_space(&empty_base, second).await.unwrap();
        assert!(
            test_s3::objects(&empty_base.for_space(second))
                .await
                .is_empty()
        );
        test_s3::delete(&canary, ABC).await;
    });
}

// The SHA-256 of `abc`, from FIPS 180-2.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn local_blobs_dir(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("blobs")
}

fn local_blobs(dir: &tempfile::TempDir) -> (PathBuf, Blobs) {
    let root = local_blobs_dir(dir);
    let blobs = Blobs::open(&root, &Storage::Local).unwrap();

    (root, blobs)
}

fn set_mtime(path: &Path, seconds: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
        .unwrap();
}

type ChunkResult = Result<Bytes, std::io::Error>;

fn stream_of(parts: Vec<ChunkResult>) -> impl futures_util::Stream<Item = ChunkResult> + Send {
    futures_util::stream::iter(parts)
}

fn ok_chunks(payload: &[u8], size: usize) -> Vec<ChunkResult> {
    payload
        .chunks(size.max(1))
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect()
}

#[tokio::test]
async fn bytes_are_stored_once_under_their_digest() {
    let dir = tempfile::tempdir().unwrap();
    let root = local_blobs_dir(&dir);
    std::fs::create_dir_all(root.join("tmp")).unwrap();
    std::fs::write(root.join("tmp").join("interrupted"), b"half").unwrap();
    let blobs = Blobs::open(&root, &Storage::Local).unwrap();
    blobs.check().await.unwrap();
    assert!(
        !root.join("tmp").exists(),
        "an interrupted write leaves nothing behind"
    );

    let first = blobs.put_slice(b"abc").await.unwrap();
    let second = blobs.put_slice(b"abc").await.unwrap();

    assert_eq!(first, ABC);
    assert_eq!(second, ABC);
    assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
    let objects: Vec<_> = std::fs::read_dir(root.join(&ABC[..2]))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(objects, [std::ffi::OsStr::new(ABC)]);
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut entries| entries.next().is_none()),
        "a stored blob leaves no scratch file"
    );
    assert!(blobs.get(&"00".repeat(32)).await.is_err());
}

#[tokio::test]
async fn an_existing_object_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    // An object that exists under a digest is kept as it is: the store
    // writes content-addressed data and never replaces it.
    let stored = root.join(&ABC[..2]).join(ABC);
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(&stored, b"tampered").unwrap();

    let put = blobs.put_slice(b"abc").await.unwrap();

    assert_eq!(put, ABC);
    assert_eq!(std::fs::read(&stored).unwrap(), b"tampered");
    assert_eq!(blobs.get(ABC).await.unwrap(), b"tampered");
}

#[tokio::test]
async fn a_missing_object_is_not_an_outage() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);

    let error = blobs.get(&"00".repeat(32)).await.unwrap_err();

    assert!(!error.is_unavailable(), "{error}");
}

#[tokio::test]
async fn a_stream_opens_with_the_stored_length_and_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    let digest = blobs.put(Bytes::from_static(b"abc")).await.unwrap();

    let BlobStream::Read { length, mut stream } = blobs.get_stream(&digest).await.unwrap() else {
        panic!("a non-empty object has a stream");
    };

    assert_eq!(length, 3);
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abc");
}

#[tokio::test]
async fn an_empty_stream_has_no_get_and_a_missing_digest_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    let digest = blobs.put(Bytes::new()).await.unwrap();

    assert!(matches!(
        blobs.get_stream(&digest).await.unwrap(),
        BlobStream::Empty
    ));
    let error = blobs
        .get_stream(&"00".repeat(32))
        .await
        .err()
        .expect("a missing object is an error");
    assert!(error.is_missing(), "{error}");
}

#[tokio::test]
async fn a_malformed_digest_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);

    for digest in [
        String::new(),
        "ab".to_owned(),
        "ab".repeat(31),
        "AB".repeat(32),
    ] {
        assert!(
            matches!(
                blobs.get(&digest).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "{digest:?} must be refused, not sliced"
        );
    }
}

#[tokio::test]
async fn plugin_archives_use_named_keys_and_never_replace_an_object() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);

    blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();
    blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();

    assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
    assert!(matches!(
        blobs.put_plugin_archive(ABC, b"archive two").await,
        Err(BlobsError::ObjectConflict)
    ));
    assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
    assert!(blobs.get_plugin_archive(ABC).await.unwrap() != b"archive two");
}

#[tokio::test]
async fn an_oversized_plugin_archive_is_refused_before_it_is_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let stored = root.join("plugins").join(format!("{ABC}.tar.gz"));
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stored)
        .unwrap();
    file.set_len(super::MAX_PLUGIN_ARCHIVE_BYTES + 1).unwrap();

    assert!(matches!(
        blobs.get_plugin_archive(ABC).await,
        Err(BlobsError::PluginArchiveTooLarge)
    ));
    assert!(matches!(
        blobs.put_plugin_archive(ABC, b"small").await,
        Err(BlobsError::PluginArchiveTooLarge)
    ));
}

#[test]
fn s3_plugin_archives_round_trip_and_reuse_their_named_object() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

        blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
        assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive");
        blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
        assert!(matches!(
            blobs.put_plugin_archive(ABC, b"different").await,
            Err(BlobsError::ObjectConflict)
        ));
        assert_eq!(
            test_s3::objects(&storage).await,
            [(format!("plugins/{ABC}.tar.gz"), 7)]
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_plugin_archive_write_verifies_the_stored_object() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("plugin-verify").await;
        store.set_put_stored_bytes(b"archive from a concurrent writer");

        assert!(matches!(
            blobs.put_plugin_archive(ABC, b"archive").await,
            Err(BlobsError::ObjectConflict)
        ));
        assert_eq!(
            blobs.get_plugin_archive(ABC).await.unwrap(),
            b"archive from a concurrent writer"
        );
        assert_eq!(store.put_attempts(), 1);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_remote_reader_stops_before_buffering_a_body_larger_than_head() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{Method, StatusCode, header};
    use axum::routing::any;

    test_s3::block_on(async {
        let release = Arc::new(tokio::sync::Notify::new());
        let chunks = Arc::new(AtomicUsize::new(0));
        let gate = release.clone();
        let seen = chunks.clone();
        let app = Router::new().fallback(any(move |method: Method| {
            let gate = gate.clone();
            let seen = seen.clone();
            async move {
                if method == Method::HEAD {
                    return axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, "4096")
                        .header(header::ETAG, "\"fixture\"")
                        .header(header::LAST_MODIFIED, "Wed, 21 Oct 2015 07:28:00 GMT")
                        .body(Body::empty())
                        .unwrap();
                }
                let stream =
                    futures_util::stream::unfold((gate, seen), |(gate, seen)| async move {
                        let sent = seen.fetch_add(1, Ordering::SeqCst) + 1;
                        // The client must stop after the fifth 1 KiB chunk. If it
                        // tries to collect the body, it waits here forever.
                        if sent == 6 {
                            gate.notified().await;
                        }
                        if sent > 8 {
                            return None;
                        }
                        Some((
                            Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; 1024])),
                            (gate, seen),
                        ))
                    });
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, "8192")
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let storage = S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "fixture".to_owned(),
            endpoint: format!("http://{address}"),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();

        let read = tokio::time::timeout(
            Duration::from_secs(2),
            blobs.read_remote_plugin_archive_with_limit(&format!("plugins/{ABC}.tar.gz"), 4096),
        )
        .await
        .expect("the client stops at the first chunk past the advertised length");

        assert!(matches!(read, Err(BlobsError::PluginArchiveTooLarge)));
        assert!(chunks.load(Ordering::SeqCst) <= 6);
        release.notify_one();
        task.abort();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_remote_reader_reports_incomplete_when_body_is_truncated() {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{Method, StatusCode, header};
    use axum::routing::any;

    test_s3::block_on(async {
        let app = Router::new().fallback(any(move |method: Method| async move {
            if method == Method::HEAD {
                return axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, "4096")
                    .header(header::LAST_MODIFIED, "Wed, 21 Oct 2015 07:28:00 GMT")
                    .body(Body::empty())
                    .unwrap();
            }
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_LENGTH, "1024")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(Bytes::from(vec![b'x'; 1024])))
                .unwrap()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let storage = S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "fixture".to_owned(),
            endpoint: format!("http://{address}"),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();

        let read = blobs
            .read_remote_plugin_archive_with_limit(&format!("plugins/{ABC}.tar.gz"), 4096)
            .await;

        assert!(
            matches!(read, Err(BlobsError::PluginArchiveIncomplete)),
            "truncated remote stream must report PluginArchiveIncomplete, got {read:?}"
        );
        task.abort();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn purge_s3_space_recursively_removes_only_that_space_on_fake_s3() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        let base = s3.s3_storage("neha", "tenant");
        super::set_test_s3_credentials_for_endpoint(&base.endpoint, "test", "test");
        let first = Id::new();
        let second = Id::new();
        let first_blobs =
            Blobs::open_with_credentials(&base.for_space(first), "test", "test").unwrap();
        let second_blobs =
            Blobs::open_with_credentials(&base.for_space(second), "test", "test").unwrap();
        first_blobs.put(Bytes::from_static(b"first")).await.unwrap();
        first_blobs
            .put_plugin_archive(ABC, b"archive")
            .await
            .unwrap();
        second_blobs
            .put(Bytes::from_static(b"second"))
            .await
            .unwrap();

        super::purge_s3_space(&base, first).await.unwrap();

        let keys: Vec<String> = store.objects.lock().unwrap().keys().cloned().collect();
        let first_prefix = format!("tenant/spaces/{first}/");
        let second_prefix = format!("tenant/spaces/{second}/");
        assert!(
            !keys.iter().any(|key| key.starts_with(&first_prefix)),
            "first Space objects must be purged: {keys:?}"
        );
        assert!(
            keys.iter().any(|key| key.starts_with(&second_prefix)),
            "sibling Space objects must stay intact: {keys:?}"
        );
    });
}

#[test]
fn a_store_that_is_down_answers_unavailable() {
    test_s3::block_on(async {
        // A store the tests can reach without the process environment: the
        // closed port fails the request itself, not the signing.
        let storage = S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: test_s3::unique_prefix(),
            endpoint: "http://127.0.0.1:1".to_owned(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs = Blobs::open_with_credentials(&storage, "neha-test", "neha-test").unwrap();

        let error = blobs.put_slice(b"abc").await.unwrap_err();

        assert!(error.is_unavailable(), "{error}");
        let error = blobs.get_plugin_archive(ABC).await.unwrap_err();
        assert!(error.is_unavailable(), "{error}");
    });
}

#[test]
fn a_store_without_credentials_is_not_usable() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        // Only the config file and the EC2 metadata are disabled; the other
        // sources of the default chain are not promised to be empty.
        let blobs = Blobs::open_without_credentials(&storage).unwrap();

        let error = blobs.check().await.unwrap_err();

        assert!(!error.is_unavailable(), "{error}");
        assert!(error.to_string().contains("signing credential"), "{error}");
    });
}

#[test]
fn s3_never_replaces_an_existing_object() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        // A different content already sits under this digest; the write must
        // see the existing object instead of replacing it.
        test_s3::write_object(&storage, ABC, b"seeded").await;
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

        let saved = blobs.put_slice(b"abc").await.unwrap();

        assert_eq!(saved, ABC);
        assert_eq!(blobs.get(ABC).await.unwrap(), b"seeded");
        assert_eq!(
            test_s3::objects(&storage).await,
            [(format!("{}/{}", &ABC[..2], ABC), 6)],
            "the seeded object is the only object"
        );
    });
}

#[test]
fn s3_holds_one_object_per_content() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

        let first = blobs.put_slice(b"abc").await.unwrap();
        let second = blobs.put_slice(b"abc").await.unwrap();

        assert_eq!(first, ABC);
        assert_eq!(second, ABC);
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        assert_eq!(
            test_s3::objects(&storage).await,
            [(format!("{}/{}", &ABC[..2], ABC), 3)],
            "the same bytes are one object under the Space's prefix"
        );
    });
}

#[test]
fn s3_streams_the_stored_bytes_with_their_length() {
    test_s3::block_on(async {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();
        // More than one chunk, so the stream must carry every byte.
        let bytes: Vec<u8> = (0..3 * 1024 * 1024)
            .map(|index| (index % 251) as u8)
            .collect();
        let digest = blobs.put(Bytes::from(bytes.clone())).await.unwrap();

        let BlobStream::Read { length, mut stream } = blobs.get_stream(&digest).await.unwrap()
        else {
            panic!("a non-empty object has a stream");
        };
        assert_eq!(length, bytes.len() as u64);
        let mut streamed = Vec::with_capacity(bytes.len());
        while let Some(chunk) = stream.next().await {
            streamed.extend_from_slice(&chunk.unwrap());
        }

        assert_eq!(streamed, bytes);
    });
}
#[test]
fn archive_nonce_uses_the_random_suffix_not_the_uuid_timestamp() {
    use std::collections::HashSet;
    use std::str::FromStr as _;

    // UUID v7: the leading `01890a5dac96` is the millisecond timestamp; the
    // nonce must come from the random suffix `b302099a8057`.
    let id = Id::from_str("01890a5d-ac96-774b-bcce-b302099a8057").unwrap();
    let nonce = super::archive_nonce_from_id(&id);
    assert_eq!(nonce, "b302099a8057");
    assert!(!nonce.starts_with("01890a5"));
    assert_eq!(nonce.len(), 12);
    assert!(nonce.bytes().all(|byte| byte.is_ascii_hexdigit()));

    let nonces: HashSet<String> = (0..64)
        .map(|_| super::archive_nonce_from_id(&Id::new()))
        .collect();
    assert_eq!(nonces.len(), 64, "fresh Ids give distinct nonces");
    assert!(
        nonces
            .iter()
            .all(|nonce| nonce.len() == 12 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())),
        "every nonce keeps the 12-hex format"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn workspace_archive_keys_presign_headers_head_and_delete() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let objects = s3.store().clone();
        let mut storage = s3.s3_storage("neha", "test");
        storage.sse_kms_key_id = Some("alias/neha".to_owned());
        let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();
        let key = super::workspace_archive_key(Id::new(), 3, "00000000000a");
        assert!(key.starts_with("workspaces/"));
        assert!(key.ends_with("/gen-3-00000000000a.tar.gz"));

        let write = blobs
            .presign_workspace_archive_write(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        assert!(
            write.uri.contains("gen-3-00000000000a.tar.gz"),
            "{}",
            write.uri
        );
        assert!(write.uri.contains("X-Amz-Expires=2700"), "{}", write.uri);
        assert!(write.uri.contains("X-Amz-Signature="), "{}", write.uri);
        assert_eq!(
            write
                .headers
                .get("x-amz-server-side-encryption")
                .map(String::as_str),
            Some("aws:kms")
        );
        assert_eq!(
            write
                .headers
                .get("x-amz-server-side-encryption-aws-kms-key-id")
                .map(String::as_str),
            Some("alias/neha")
        );
        let read = blobs
            .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        assert!(read.uri.contains("X-Amz-Signature="), "{}", read.uri);

        // PUT through the presigned URL with its signed headers, then HEAD
        // and DELETE through the Space's operator.
        let client = http_client();
        let mut put = client.put(&write.uri).body(b"compressed".to_vec());
        for (name, value) in &write.headers {
            put = put.header(name, value);
        }
        assert!(put.send().await.unwrap().status().is_success());
        let object_key = format!("test/{key}");
        assert_eq!(
            blobs.workspace_archive_head(&key).await.unwrap(),
            b"compressed".len() as u64
        );
        assert_eq!(objects.len(&object_key), Some(10));
        blobs.delete_workspace_archive(&key).await.unwrap();
        assert!(matches!(
            blobs.workspace_archive_head(&key).await,
            Err(BlobsError::ArchiveMissing)
        ));
        assert_eq!(objects.len(&object_key), None);
        // Deleting an already absent object is the requested state.
        blobs.delete_workspace_archive(&key).await.unwrap();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_suspended_s3_request_times_out_instead_of_hanging() {
    use std::time::Duration;

    use crate::test_fake_s3::{FakeS3, FakeStore};

    async fn wait_for_request(store: &FakeStore, before: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while store.stall_hits() <= before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the request reached the stalled store");
    }

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        super::set_test_s3_timeout_for_endpoint(s3.endpoint(), Duration::from_millis(100));
        let storage = s3.s3_storage("neha", "timeout");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        store.set_stall(true);
        let guard = Duration::from_secs(5);
        let mut hits = store.stall_hits();

        let error = tokio::time::timeout(guard, blobs.check())
            .await
            .expect("a hung S3 list must time out")
            .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        wait_for_request(&store, hits).await;
        hits = store.stall_hits();

        let error = tokio::time::timeout(
            guard,
            blobs.workspace_archive_head(&super::workspace_archive_key(
                Id::new(),
                1,
                "000000000001",
            )),
        )
        .await
        .expect("a hung S3 stat must time out")
        .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        assert!(!error.is_missing(), "{error}");
        wait_for_request(&store, hits).await;
        hits = store.stall_hits();

        let error = tokio::time::timeout(guard, blobs.get(ABC))
            .await
            .expect("a hung S3 read must time out")
            .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        wait_for_request(&store, hits).await;
        hits = store.stall_hits();

        let error = tokio::time::timeout(guard, blobs.put_slice(b"abc"))
            .await
            .expect("a hung S3 write must time out")
            .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        wait_for_request(&store, hits).await;

        store.set_stall(false);
        store.release_stalled();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_large_s3_object_uploads_as_multipart_chunks_and_keeps_its_bytes() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        let storage = s3.s3_storage("neha", "chunks");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        let payload: Vec<u8> = (0..(super::S3_WRITE_CHUNK * 4 + 1234))
            .map(|index| (index % 251) as u8)
            .collect();
        let digest = blobs.put_slice(&payload).await.unwrap();
        assert_eq!(digest, neha::blob::digest(&payload));
        let object_key = format!("chunks/{}/{}", &digest[..2], digest);
        let stored = store
            .objects
            .lock()
            .unwrap()
            .get(&object_key)
            .cloned()
            .expect("the large object was stored");
        assert_eq!(
            stored, payload,
            "multipart parts keep the object bytes in order"
        );
        assert!(
            store.part_uploads() >= 4,
            "the write used multipart parts: {}",
            store.part_uploads()
        );
        assert_eq!(store.pending_uploads(), 0);
        assert_eq!(store.aborted_uploads(), 0);

        // Re-uploading the same large object stops at `stat` without starting
        // another multipart upload.
        let parts_before = store.part_uploads();
        let duplicate = blobs.put_slice(&payload).await.unwrap();
        assert_eq!(duplicate, digest);
        assert_eq!(
            store.part_uploads(),
            parts_before,
            "a duplicate large upload must not re-upload parts"
        );
        assert_eq!(store.aborted_uploads(), 0);
        assert_eq!(store.pending_uploads(), 0);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_stalled_s3_part_times_out_instead_of_waiting_for_the_whole_object() {
    use std::time::Duration;

    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        super::set_test_s3_timeout_for_endpoint(s3.endpoint(), Duration::from_millis(300));
        let storage = s3.s3_storage("neha", "stall-parts");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        store.set_part_stall(true);
        let payload = vec![7_u8; super::S3_WRITE_CHUNK * 2];
        let error = tokio::time::timeout(Duration::from_secs(5), blobs.put_slice(&payload))
            .await
            .expect("a stalled part must time out")
            .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        assert_eq!(store.part_uploads(), 0, "the stalled part never completed");
        assert!(store.stall_hits() >= 1, "the part upload reached the stall");
        assert_eq!(
            store.aborted_uploads(),
            1,
            "a timed-out multipart upload must be aborted"
        );
        assert_eq!(
            store.pending_uploads(),
            0,
            "no incomplete multipart upload remains after a part timeout"
        );
        store.set_part_stall(false);
        store.release_stalled();
    });
}

#[test]
fn a_local_store_cannot_presign_a_workspace_archive() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    let key = super::workspace_archive_key(Id::new(), 1, "000000000001");
    let error = test_s3::block_on(async {
        match blobs
            .presign_workspace_archive_write(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
        {
            Ok(_) => panic!("a local store cannot presign"),
            Err(error) => error,
        }
    });
    assert!(matches!(error, BlobsError::PresignUnsupported));
    assert!(!error.is_unavailable());
}
#[test]
fn s3_workspace_archive_presign_put_get_head_and_delete_round_trip() {
    let Some(storage) = test_s3::storage() else {
        return;
    };
    test_s3::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&directory), &Storage::S3(storage)).unwrap();
        let key = super::workspace_archive_key(Id::new(), 1, "000000000001");
        let payload = b"s3-archive-payload".to_vec();
        let write = blobs
            .presign_workspace_archive_write(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        assert!(write.uri.contains("X-Amz-Signature="), "{}", write.uri);
        let client = reqwest::Client::new();
        let mut put = client.put(&write.uri).body(payload.clone());
        for (name, value) in &write.headers {
            put = put.header(name, value);
        }
        assert!(
            put.send().await.unwrap().status().is_success(),
            "the presigned PUT reaches the S3 store"
        );
        assert_eq!(
            blobs.workspace_archive_head(&key).await.unwrap(),
            payload.len() as u64
        );
        let read = blobs
            .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        let mut get = client.get(&read.uri);
        for (name, value) in &read.headers {
            get = get.header(name, value);
        }
        let response = get.send().await.unwrap();
        assert!(response.status().is_success());
        assert_eq!(response.bytes().await.unwrap().to_vec(), payload);
        blobs.delete_workspace_archive(&key).await.unwrap();
        assert!(matches!(
            blobs.workspace_archive_head(&key).await,
            Err(BlobsError::ArchiveMissing)
        ));
    });
}

#[tokio::test]
async fn a_streamed_upload_stores_its_digest_and_reuses_existing_content() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let payload = b"streamed upload bytes";

    let stored = blobs
        .put_stream(stream_of(ok_chunks(payload, 5)), 1024)
        .await
        .unwrap();

    assert_eq!(stored.sha256, neha::blob::digest(payload));
    assert_eq!(stored.size, payload.len() as u64);
    assert_eq!(blobs.get(&stored.sha256).await.unwrap(), payload);
    assert_eq!(
        blobs.size(&stored.sha256).await.unwrap(),
        payload.len() as u64
    );

    // The same content is one object; a second stream reuses it.
    let again = blobs
        .put_stream(stream_of(ok_chunks(payload, 64)), 1024)
        .await
        .unwrap();
    assert_eq!(again, stored);
    let objects: Vec<_> = std::fs::read_dir(root.join(&stored.sha256[..2]))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(objects, [std::ffi::OsStr::new(&stored.sha256)]);
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut entries| entries.next().is_none()),
        "a streamed upload leaves no scratch file"
    );
}

#[tokio::test]
async fn a_stream_over_the_limit_stops_and_cleans_its_scratch_file() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let yielded = Arc::new(AtomicUsize::new(0));
    let counter = yielded.clone();
    let stream = futures_util::stream::iter(0..10).map(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"abcd"))
    });

    let error = blobs.put_stream(stream, 16).await.unwrap_err();

    assert!(matches!(error, BlobsError::FileTooLarge), "{error}");
    assert!(error.is_too_large());
    assert_eq!(
        yielded.load(Ordering::SeqCst),
        5,
        "the stream stops at the first chunk past the bound"
    );
    let entries: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [std::ffi::OsStr::new("tmp")]);
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut entries| entries.next().is_none()),
        "an oversized upload leaves no scratch file"
    );
}

#[tokio::test]
async fn a_failed_stream_leaves_neither_blob_nor_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let stream = stream_of(vec![
        Ok(Bytes::from_static(b"abc")),
        Err(std::io::Error::other("the client went away")),
    ]);

    let error = blobs.put_stream(stream, 1024).await.unwrap_err();

    assert!(matches!(error, BlobsError::Upload(_)), "{error}");
    assert!(!error.is_unavailable());
    assert!(blobs.get(ABC).await.is_err());
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut entries| entries.next().is_none()),
        "a failed upload leaves no scratch file"
    );
}

#[tokio::test]
async fn cancelling_a_pending_local_stream_removes_its_scratch_file() {
    use std::sync::Arc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let blobs = Arc::new(blobs);
    let upload = {
        let blobs = Arc::clone(&blobs);
        tokio::spawn(async move {
            let first = futures_util::stream::once(async {
                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"half"))
            });
            let pending = futures_util::stream::pending::<ChunkResult>();
            blobs.put_stream(first.chain(pending), 1024).await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let started = std::fs::read_dir(root.join("tmp"))
                .map(|entries| {
                    entries
                        .flatten()
                        .filter_map(|entry| entry.metadata().ok())
                        .any(|metadata| metadata.len() > 0)
                })
                .unwrap_or_default();
            if started {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the local upload started writing its scratch file");

    upload.abort();
    assert!(upload.await.unwrap_err().is_cancelled());
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut entries| entries.next().is_none()),
        "dropping the pending upload removes its scratch file synchronously"
    );
}

#[tokio::test]
async fn ranges_stream_exact_bytes_and_reject_unsatisfiable_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    let digest = blobs.put_slice(b"0123456789").await.unwrap();

    let BlobRange {
        total,
        start,
        length,
        mut stream,
    } = blobs.get_range_stream(&digest, 2..5).await.unwrap();
    assert_eq!((total, start, length), (10, 2, 3));
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"234");

    let last = blobs.get_range_stream(&digest, 9..10).await.unwrap();
    assert_eq!((last.start, last.length), (9, 1));

    for (start, end) in [(0_u64, 0_u64), (5, 5), (10, 11), (8, 12), (6, 4)] {
        let bad = start..end;
        let error = blobs
            .get_range_stream(&digest, bad.clone())
            .await
            .err()
            .unwrap_or_else(|| panic!("{bad:?} must be refused"));
        assert!(
            matches!(error, BlobsError::RangeNotSatisfiable { total: 10 }),
            "{bad:?}: {error}"
        );
        assert!(!error.is_missing());
        assert!(!error.is_unavailable());
    }

    let empty = blobs.put_slice(b"").await.unwrap();
    assert!(matches!(
        blobs.get_range_stream(&empty, 0..0).await,
        Err(BlobsError::RangeNotSatisfiable { total: 0 })
    ));
    let missing = blobs
        .get_range_stream(&"00".repeat(32), 0..1)
        .await
        .err()
        .expect("a missing object is an error");
    assert!(missing.is_missing(), "{missing}");
    assert!(matches!(
        blobs.get_range_stream("not-a-digest", 0..1).await,
        Err(BlobsError::MalformedDigest(_))
    ));
}

#[tokio::test]
async fn derived_objects_round_trip_overwrite_and_stay_inside_their_kind() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);

    assert_eq!(
        blobs
            .get_derived(DerivedKind::Vision, "missing.jpg")
            .await
            .unwrap(),
        None
    );
    assert!(
        !blobs
            .derived_exists(DerivedKind::Vision, "missing.jpg")
            .await
            .unwrap()
    );

    blobs
        .put_derived(DerivedKind::Vision, "abc.jpg", Bytes::from_static(b"one"))
        .await
        .unwrap();
    assert!(
        blobs
            .derived_exists(DerivedKind::Vision, "abc.jpg")
            .await
            .unwrap()
    );
    assert_eq!(
        blobs
            .get_derived(DerivedKind::Vision, "abc.jpg")
            .await
            .unwrap(),
        Some(b"one".to_vec())
    );

    // A derived cache may be rebuilt: the newer bytes replace the old ones.
    blobs
        .put_derived(DerivedKind::Vision, "abc.jpg", Bytes::from_static(b"two"))
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::Vision, "abc.jpg")
            .await
            .unwrap(),
        Some(b"two".to_vec())
    );
    assert_eq!(
        std::fs::read(root.join("derived").join("vision").join("abc.jpg")).unwrap(),
        b"two"
    );

    blobs
        .put_derived(
            DerivedKind::PagePreview,
            "abc.png",
            Bytes::from_static(b"png"),
        )
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "abc.png")
            .await
            .unwrap(),
        Some(b"png".to_vec())
    );
    assert_eq!(
        blobs
            .get_derived(DerivedKind::Vision, "abc.png")
            .await
            .unwrap(),
        None
    );

    blobs
        .put_derived_if_absent(
            DerivedKind::ImageThumb,
            "abc-md.thumb",
            Bytes::from_static(b"thumb"),
        )
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::ImageThumb, "abc-md.thumb")
            .await
            .unwrap(),
        Some(b"thumb".to_vec())
    );
    assert_eq!(
        std::fs::read(root.join("derived").join("thumbs").join("abc-md.thumb")).unwrap(),
        b"thumb"
    );
    assert_eq!(
        blobs
            .get_derived(DerivedKind::Vision, "abc-md.thumb")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_derived_object_can_be_written_without_replacing_the_first_writer() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);

    blobs
        .put_derived_if_absent(
            DerivedKind::PagePreview,
            "requester-sha.png",
            Bytes::from_static(b"first"),
        )
        .await
        .unwrap();
    blobs
        .put_derived_if_absent(
            DerivedKind::PagePreview,
            "requester-sha.png",
            Bytes::from_static(b"second"),
        )
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "requester-sha.png")
            .await
            .unwrap(),
        Some(b"first".to_vec())
    );

    // Vision's rebuildable cache keeps its existing overwrite contract.
    blobs
        .put_derived(
            DerivedKind::PagePreview,
            "requester-sha.png",
            Bytes::from_static(b"rebuilt"),
        )
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "requester-sha.png")
            .await
            .unwrap(),
        Some(b"rebuilt".to_vec())
    );
}

#[tokio::test]
async fn derived_thumbnails_prune_by_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let cutoff_secs = 1_700_000_000_u64;
    let cutoff_micros = i64::try_from(cutoff_secs * 1_000_000).unwrap();
    for name in ["old-md.thumb", "old-sm.thumb"] {
        blobs
            .put_derived(DerivedKind::ImageThumb, name, Bytes::from_static(b"thumb"))
            .await
            .unwrap();
        set_mtime(
            &root.join("derived").join("thumbs").join(name),
            cutoff_secs - 1,
        );
    }
    blobs
        .put_derived(
            DerivedKind::ImageThumb,
            "fresh-md.thumb",
            Bytes::from_static(b"thumb"),
        )
        .await
        .unwrap();
    set_mtime(
        &root.join("derived").join("thumbs").join("fresh-md.thumb"),
        cutoff_secs + 1,
    );
    blobs
        .put_derived(
            DerivedKind::Vision,
            "old.jpg",
            Bytes::from_static(b"vision"),
        )
        .await
        .unwrap();
    set_mtime(
        &root.join("derived").join("vision").join("old.jpg"),
        cutoff_secs - 1,
    );

    let mut cursor: Option<String> = None;
    assert_eq!(
        blobs
            .prune_derived_older_than(DerivedKind::ImageThumb, cutoff_micros, 16, &mut cursor)
            .await
            .unwrap(),
        2
    );
    for name in ["old-md.thumb", "old-sm.thumb"] {
        assert!(
            !blobs
                .derived_exists(DerivedKind::ImageThumb, name)
                .await
                .unwrap()
        );
    }
    assert!(
        blobs
            .derived_exists(DerivedKind::ImageThumb, "fresh-md.thumb")
            .await
            .unwrap()
    );
    assert!(
        blobs
            .derived_exists(DerivedKind::Vision, "old.jpg")
            .await
            .unwrap()
    );
    assert!(cursor.is_none(), "a completed pass clears its cursor");
}

#[tokio::test]
async fn derived_names_reject_path_escape_and_out_of_shape_names() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    let mut bad = vec![
        String::new(),
        ".".to_owned(),
        "..".to_owned(),
        "a/b".to_owned(),
        "../x".to_owned(),
        "a..b".to_owned(),
        "a b".to_owned(),
        "a\\b".to_owned(),
        "a\nb".to_owned(),
        "café".to_owned(),
        "a".repeat(super::MAX_DERIVED_NAME_BYTES + 1),
    ];
    for name in bad.drain(..) {
        assert!(
            matches!(
                blobs
                    .put_derived(DerivedKind::Vision, &name, Bytes::new())
                    .await,
                Err(BlobsError::InvalidDerivedName)
            ),
            "put {name:?}"
        );
        assert!(
            matches!(
                blobs.get_derived(DerivedKind::Vision, &name).await,
                Err(BlobsError::InvalidDerivedName)
            ),
            "get {name:?}"
        );
        assert!(
            matches!(
                blobs.derived_exists(DerivedKind::Vision, &name).await,
                Err(BlobsError::InvalidDerivedName)
            ),
            "exists {name:?}"
        );
        assert!(matches!(
            blobs
                .put_derived_if_absent(DerivedKind::Vision, &name, Bytes::new())
                .await,
            Err(BlobsError::InvalidDerivedName)
        ));
    }

    let longest = "a".repeat(super::MAX_DERIVED_NAME_BYTES);
    blobs
        .put_derived(
            DerivedKind::PagePreview,
            &longest,
            Bytes::from_static(b"ok"),
        )
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, &longest)
            .await
            .unwrap(),
        Some(b"ok".to_vec())
    );
}

#[cfg(feature = "test-support")]
#[test]
fn s3_streamed_uploads_promote_through_staging_and_never_replace_content() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        let storage = s3.s3_storage("neha", "stream");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        let payload: Vec<u8> = (0..3000).map(|index| (index % 251) as u8).collect();

        let stored = blobs
            .put_stream(stream_of(ok_chunks(&payload, 128)), 64 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(stored.sha256, neha::blob::digest(&payload));
        assert_eq!(stored.size, payload.len() as u64);
        assert_eq!(blobs.get(&stored.sha256).await.unwrap(), payload);
        {
            let objects = store.objects.lock().unwrap();
            assert_eq!(
                objects.keys().cloned().collect::<Vec<_>>(),
                [format!("stream/{}/{}", &stored.sha256[..2], stored.sha256)],
                "only the content object remains after promotion"
            );
        }

        let duplicate = blobs
            .put_stream(stream_of(ok_chunks(&payload, 512)), 64 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(duplicate, stored);
        assert_eq!(
            store.objects.lock().unwrap().len(),
            1,
            "no staging object remains after a duplicate stream"
        );

        // Different bytes already sit under this digest; a streamed upload
        // reuses the existing object instead of replacing it.
        let seeded_key = format!("stream/{}/{}", &ABC[..2], ABC);
        store
            .objects
            .lock()
            .unwrap()
            .insert(seeded_key.clone(), b"seeded".to_vec());
        let saved = blobs
            .put_stream(stream_of(ok_chunks(b"abc", 2)), 1024)
            .await
            .unwrap();
        assert_eq!(saved.sha256, ABC);
        assert_eq!(
            store
                .objects
                .lock()
                .unwrap()
                .get(&seeded_key)
                .map(Vec::as_slice),
            Some(b"seeded".as_slice())
        );
        assert_eq!(store.objects.lock().unwrap().len(), 2);

        let error = blobs
            .put_stream(stream_of(ok_chunks(b"too many bytes", 4)), 8)
            .await
            .unwrap_err();
        assert!(matches!(error, BlobsError::FileTooLarge), "{error}");
        let objects = store.objects.lock().unwrap();
        assert_eq!(objects.len(), 2, "an oversized stream stores nothing");
        assert!(
            objects.keys().all(|key| !key.contains("staging/")),
            "an oversized stream removes its staging object"
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_streamed_upload_removes_staging_when_the_copy_fails() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        let storage = s3.s3_storage("neha", "copyfail");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        store.set_copy_failure(true);

        let error = blobs
            .put_stream(stream_of(ok_chunks(b"abc", 2)), 1024)
            .await
            .unwrap_err();

        assert!(matches!(error, BlobsError::Backend(_)), "{error}");
        let objects = store.objects.lock().unwrap();
        assert!(
            objects.is_empty(),
            "a failed promotion leaves neither content nor staging: {:?}",
            objects.keys().collect::<Vec<_>>()
        );
        store.set_copy_failure(false);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn cancelling_a_stalled_remote_stream_aborts_and_deletes_staging() {
    use std::sync::Arc;
    use std::time::Duration;

    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-stream").await;
        let blobs = Arc::new(blobs);
        store.set_part_stall(true);
        let payload = vec![7_u8; super::S3_WRITE_CHUNK + 1];
        let upload = {
            let blobs = Arc::clone(&blobs);
            tokio::spawn(async move {
                blobs
                    .put_stream(
                        stream_of(ok_chunks(&payload, super::S3_WRITE_CHUNK)),
                        64 * 1024 * 1024,
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.stall_hits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the remote part upload reached the stall");

        upload.abort();
        assert!(upload.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.pending_uploads() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the drop guard aborts the pending multipart upload");

        assert_eq!(store.aborted_uploads(), 1);
        assert_eq!(store.pending_uploads(), 0);
        assert!(store.objects.lock().unwrap().is_empty());
        store.set_part_stall(false);
        store.release_stalled();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn cancelling_a_stalled_copy_fallback_aborts_its_upload() {
    use std::sync::Arc;
    use std::time::Duration;

    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-copy-fallback").await;
        let blobs = Arc::new(blobs);
        let staging = "staging/stream-fallback";
        blobs
            .operator
            .write(staging, vec![9_u8; super::S3_WRITE_CHUNK + 1])
            .await
            .unwrap();
        store.set_unsupported_copy(true);
        store.set_part_stall(true);
        let promote = {
            let blobs = Arc::clone(&blobs);
            tokio::spawn(async move {
                super::s3::promote_staging(&blobs.operator, staging, "ab/target").await
            })
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.stall_hits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the copy fallback reached its stalled part upload");

        promote.abort();
        assert!(promote.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.pending_uploads() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the fallback aborts its incomplete multipart upload");

        assert_eq!(store.pending_uploads(), 0);
        assert_eq!(store.aborted_uploads(), 1);
        assert!(
            !store.objects.lock().unwrap().contains_key("ab/target"),
            "the aborted fallback never publishes its content key"
        );
        store.set_part_stall(false);
        store.set_unsupported_copy(false);
        store.release_stalled();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn cancelling_a_stalled_buffered_put_aborts_its_upload() {
    use std::sync::Arc;
    use std::time::Duration;

    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-buffered-put").await;
        let blobs = Arc::new(blobs);
        store.set_part_stall(true);
        let payload = bytes::Bytes::from(vec![5_u8; super::S3_WRITE_CHUNK + 1]);
        let put = {
            let blobs = Arc::clone(&blobs);
            tokio::spawn(async move { blobs.put(payload).await })
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.stall_hits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the buffered put reached its stalled part upload");

        put.abort();
        assert!(put.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(10), async {
            while store.pending_uploads() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the buffered put aborts its incomplete multipart upload");

        assert_eq!(store.pending_uploads(), 0);
        assert_eq!(store.aborted_uploads(), 1);
        assert!(store.objects.lock().unwrap().is_empty());
        store.set_part_stall(false);
        store.release_stalled();
    });
}

#[test]
fn cancelling_a_local_put_before_or_during_its_write_leaves_no_scratch() {
    test_s3::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        for _ in 0..16 {
            let payload = vec![3_u8; 256 * 1024];
            let put = blobs.put(bytes::Bytes::from(payload));
            drop(put);
            let scratch = root.join("tmp");
            let entries = std::fs::read_dir(&scratch)
                .map(|entries| entries.count())
                .unwrap_or(0);
            assert_eq!(entries, 0, "a dropped local put leaks no scratch file");
        }
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_ranges_and_derived_objects_round_trip() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        store.set_reject_if_none_match(true);
        s3.register_credentials("test", "test");
        let storage = s3.s3_storage("neha", "range");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        let payload: Vec<u8> = (0..4096).map(|index| (index % 251) as u8).collect();
        let digest = blobs
            .put_stream(stream_of(ok_chunks(&payload, 257)), 64 * 1024 * 1024)
            .await
            .unwrap()
            .sha256;

        let BlobRange {
            total,
            start,
            length,
            mut stream,
        } = blobs.get_range_stream(&digest, 100..250).await.unwrap();
        assert_eq!((total, start, length), (4096, 100, 150));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, payload[100..250]);
        let error = blobs
            .get_range_stream(&digest, 4096..4097)
            .await
            .err()
            .expect("a range past the end is refused");
        assert!(
            matches!(error, BlobsError::RangeNotSatisfiable { total: 4096 }),
            "{error}"
        );
        let missing = blobs
            .get_range_stream(&"00".repeat(32), 0..1)
            .await
            .err()
            .expect("a missing object is an error");
        assert!(missing.is_missing(), "{missing}");

        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "x.jpg")
                .await
                .unwrap(),
            None
        );
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, "x.jpg")
                .await
                .unwrap()
        );
        blobs
            .put_derived(DerivedKind::Vision, "x.jpg", Bytes::from_static(b"one"))
            .await
            .unwrap();
        blobs
            .put_derived(DerivedKind::Vision, "x.jpg", Bytes::from_static(b"two"))
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "x.jpg")
                .await
                .unwrap(),
            Some(b"two".to_vec())
        );
        assert!(
            blobs
                .derived_exists(DerivedKind::Vision, "x.jpg")
                .await
                .unwrap()
        );
        assert!(
            store
                .objects
                .lock()
                .unwrap()
                .contains_key("range/derived/vision/x.jpg")
        );
        blobs
            .put_derived_if_absent(
                DerivedKind::Vision,
                "first.jpg",
                Bytes::from_static(b"first"),
            )
            .await
            .unwrap();
        blobs
            .put_derived_if_absent(
                DerivedKind::Vision,
                "first.jpg",
                Bytes::from_static(b"second"),
            )
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "first.jpg")
                .await
                .unwrap(),
            Some(b"first".to_vec())
        );
        assert!(
            store
                .objects
                .lock()
                .unwrap()
                .contains_key("range/derived/vision/first.jpg")
        );
        assert!(matches!(
            blobs
                .put_derived(DerivedKind::Vision, "../escape.jpg", Bytes::new())
                .await,
            Err(BlobsError::InvalidDerivedName)
        ));
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_derived_thumbnail_pruning_resumes_across_bounded_pages() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("thumb-prune").await;
        let cutoff_micros = 1_700_000_000_000_000_i64;
        for name in ["a-md.thumb", "b-md.thumb", "c-md.thumb", "d-md.thumb"] {
            blobs
                .put_derived(DerivedKind::ImageThumb, name, Bytes::from_static(b"thumb"))
                .await
                .unwrap();
        }
        for name in ["a-md.thumb", "b-md.thumb"] {
            store.set_last_modified(
                &format!("thumb-prune/derived/thumbs/{name}"),
                Some("2030-01-01T00:00:00.000Z"),
            );
        }

        let mut cursor: Option<String> = None;
        // The first bounded page is fresh and deletes nothing, but its cursor
        // lets the next page reach the old thumbnails beyond it.
        let lists = store.list_requests();
        let listed = store.list_entries();
        assert_eq!(
            blobs
                .prune_derived_older_than(DerivedKind::ImageThumb, cutoff_micros, 2, &mut cursor)
                .await
                .unwrap(),
            0
        );
        assert_eq!(store.list_requests() - lists, 1);
        assert_eq!(store.list_entries() - listed, 2);
        assert_eq!(store.delete_attempts(), 0);
        assert!(cursor.is_some());

        let lists = store.list_requests();
        let listed = store.list_entries();
        assert_eq!(
            blobs
                .prune_derived_older_than(DerivedKind::ImageThumb, cutoff_micros, 2, &mut cursor)
                .await
                .unwrap(),
            2
        );
        assert_eq!(store.list_requests() - lists, 1);
        assert_eq!(store.list_entries() - listed, 2);
        assert_eq!(store.delete_attempts(), 2);
        let objects = store.objects.lock().unwrap();
        for name in ["a-md.thumb", "b-md.thumb"] {
            assert!(objects.contains_key(&format!("thumb-prune/derived/thumbs/{name}")));
        }
        for name in ["c-md.thumb", "d-md.thumb"] {
            assert!(!objects.contains_key(&format!("thumb-prune/derived/thumbs/{name}")));
        }
    });
}

/// Returns the entry names directly under one directory, sorted.
fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn public_page_snapshots_round_trip_replace_and_delete_under_their_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);

    blobs
        .put_public_page(ABC, Bytes::from_static(b"<p>one</p>"))
        .await
        .unwrap();
    assert_eq!(
        blobs.get_public_page(ABC).await.unwrap(),
        Some(b"<p>one</p>".to_vec())
    );
    let object = root.join("public-pages").join(format!("{ABC}.html"));
    assert_eq!(std::fs::read(&object).unwrap(), b"<p>one</p>");

    // A republish replaces the snapshot in place; no second object and no
    // scratch file remains.
    blobs
        .put_public_page(ABC, Bytes::from_static(b"<p>two</p>"))
        .await
        .unwrap();
    assert_eq!(
        blobs.get_public_page(ABC).await.unwrap(),
        Some(b"<p>two</p>".to_vec())
    );
    assert_eq!(std::fs::read(&object).unwrap(), b"<p>two</p>");
    assert_eq!(
        entries(&root.join("public-pages")),
        [std::ffi::OsStr::new(&format!("{ABC}.html"))]
    );
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
        "a stored snapshot leaves no scratch file"
    );

    blobs.delete_public_page(ABC).await.unwrap();
    assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
    blobs.delete_public_page(ABC).await.unwrap();
}

#[tokio::test]
async fn public_page_snapshots_refuse_other_hashes_and_oversized_bytes_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    for bad in [
        String::new(),
        "ab".to_owned(),
        "AB".repeat(32),
        "../x".to_owned(),
        format!("{ABC}/x"),
        format!("{ABC}.html"),
    ] {
        assert!(
            matches!(
                blobs
                    .put_public_page(&bad, Bytes::from_static(b"html"))
                    .await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "put {bad:?}"
        );
        assert!(
            matches!(
                blobs.get_public_page(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "get {bad:?}"
        );
        assert!(
            matches!(
                blobs.delete_public_page(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "delete {bad:?}"
        );
    }
    let error = blobs
        .put_public_page(
            ABC,
            Bytes::from(vec![b'<'; super::MAX_PUBLIC_PAGE_BYTES + 1]),
        )
        .await
        .expect_err("an oversized snapshot is refused");
    assert!(
        matches!(error, BlobsError::PublicPageTooLarge) && error.is_too_large(),
        "{error}"
    );
    assert!(!error.is_unavailable());
    assert!(
        !root.join("public-pages").exists(),
        "a refused snapshot writes nothing"
    );

    // Exactly the limit is accepted.
    blobs
        .put_public_page(ABC, Bytes::from(vec![b'<'; super::MAX_PUBLIC_PAGE_BYTES]))
        .await
        .unwrap();
    assert_eq!(
        blobs
            .get_public_page(ABC)
            .await
            .unwrap()
            .map(|bytes| bytes.len()),
        Some(super::MAX_PUBLIC_PAGE_BYTES)
    );
}

#[tokio::test]
async fn deleting_every_public_page_leaves_the_rest_of_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, blobs) = local_blobs(&dir);
    blobs.put_slice(b"abc").await.unwrap();
    blobs
        .put_derived(
            DerivedKind::PagePreview,
            "abc.png",
            Bytes::from_static(b"png"),
        )
        .await
        .unwrap();
    blobs
        .put_public_page(ABC, Bytes::from_static(b"one"))
        .await
        .unwrap();
    let other = "00".repeat(32);
    blobs
        .put_public_page(&other, Bytes::from_static(b"two"))
        .await
        .unwrap();

    blobs.delete_all_public_pages().await.unwrap();

    assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
    assert_eq!(blobs.get_public_page(&other).await.unwrap(), None);
    assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "abc.png")
            .await
            .unwrap(),
        Some(b"png".to_vec())
    );
    // An empty prefix is already the requested state.
    blobs.delete_all_public_pages().await.unwrap();
}

#[cfg(feature = "test-support")]
#[test]
fn s3_public_page_snapshots_round_trip_and_the_sweep_spares_other_objects() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("pages").await;
        blobs.put_slice(b"abc").await.unwrap();
        assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
        blobs
            .put_public_page(ABC, Bytes::from_static(b"one"))
            .await
            .unwrap();
        let other = "00".repeat(32);
        blobs
            .put_public_page(&other, Bytes::from_static(b"two"))
            .await
            .unwrap();
        // A republish replaces the one object instead of adding another.
        blobs
            .put_public_page(ABC, Bytes::from_static(b"three"))
            .await
            .unwrap();
        assert_eq!(
            blobs.get_public_page(ABC).await.unwrap(),
            Some(b"three".to_vec())
        );
        assert_eq!(
            store_keys(&store),
            [
                format!("pages/{}/{}", &ABC[..2], ABC),
                format!("pages/public-pages/{other}.html"),
                format!("pages/public-pages/{ABC}.html"),
            ]
        );

        blobs.delete_public_page(&other).await.unwrap();
        assert_eq!(blobs.get_public_page(&other).await.unwrap(), None);
        blobs.delete_all_public_pages().await.unwrap();
        assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
        assert_eq!(
            store_keys(&store),
            [format!("pages/{}/{}", &ABC[..2], ABC)],
            "the sweep removes only the public-pages prefix"
        );
        blobs.delete_all_public_pages().await.unwrap();
    });
}

#[tokio::test]
async fn public_template_snapshots_round_trip_replace_and_delete_under_their_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let payload = br#"{"format":"neha-bot-template","version":1,"name":"Public"}"#;
    assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);

    blobs.put_public_template(ABC, payload).await.unwrap();
    assert_eq!(
        blobs.get_public_template(ABC).await.unwrap(),
        Some(payload.to_vec())
    );
    let object = root.join("public-templates").join(format!("{ABC}.json"));
    assert_eq!(std::fs::read(&object).unwrap(), payload);

    // Publishing again replaces the snapshot in place; no second object
    // and no scratch file remain.
    blobs
        .put_public_template(ABC, b"updated snapshot")
        .await
        .unwrap();
    assert_eq!(
        blobs.get_public_template(ABC).await.unwrap(),
        Some(b"updated snapshot".to_vec())
    );
    assert_eq!(std::fs::read(&object).unwrap(), b"updated snapshot");
    assert_eq!(
        entries(&root.join("public-templates")),
        [std::ffi::OsStr::new(&format!("{ABC}.json"))]
    );
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
        "a stored template snapshot leaves no scratch file"
    );

    blobs.delete_public_template(ABC).await.unwrap();
    assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
    blobs.delete_public_template(ABC).await.unwrap();
}

#[tokio::test]
async fn public_template_snapshots_refuse_other_hashes_and_oversized_bytes_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    for bad in [
        String::new(),
        "ab".to_owned(),
        "AB".repeat(32),
        "../x".to_owned(),
        format!("{ABC}/x"),
        format!("{ABC}.json"),
    ] {
        assert!(
            matches!(
                blobs.put_public_template(&bad, b"template").await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "put {bad:?}"
        );
        assert!(
            matches!(
                blobs.get_public_template(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "get {bad:?}"
        );
        assert!(
            matches!(
                blobs.delete_public_template(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "delete {bad:?}"
        );
    }
    let error = blobs
        .put_public_template(ABC, &vec![b'<'; super::MAX_PUBLIC_TEMPLATE_BYTES + 1])
        .await
        .expect_err("an oversized snapshot is refused");
    assert!(
        matches!(error, BlobsError::PublicTemplateTooLarge) && error.is_too_large(),
        "{error}"
    );
    assert!(!error.is_unavailable());
    assert!(
        !root.join("public-templates").exists(),
        "a refused snapshot writes nothing"
    );

    // Exactly the limit is accepted.
    let largest = vec![b'y'; super::MAX_PUBLIC_TEMPLATE_BYTES];
    blobs.put_public_template(ABC, &largest).await.unwrap();
    assert_eq!(
        blobs
            .get_public_template(ABC)
            .await
            .unwrap()
            .map(|bytes| bytes.len()),
        Some(super::MAX_PUBLIC_TEMPLATE_BYTES)
    );
}

#[tokio::test]
async fn public_temp_chat_pointers_round_trip_refuse_oversize_and_sweep_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let payload = br#"{"bot":"01950000-0000-7000-8000-000000000001","created_at":"2026-12-28T00:00:00Z","expires_at":"2026-12-29T00:00:00Z"}"#;
    assert_eq!(blobs.get_public_temp_chat(ABC).await.unwrap(), None);

    blobs.put_public_temp_chat(ABC, payload).await.unwrap();
    assert_eq!(
        blobs.get_public_temp_chat(ABC).await.unwrap(),
        Some(payload.to_vec())
    );
    let error = blobs
        .put_public_temp_chat(ABC, &vec![b'x'; super::MAX_PUBLIC_TEMP_CHAT_BYTES + 1])
        .await
        .expect_err("oversized pointer must fail");
    assert!(error.is_too_large(), "{error}");

    // Sweep deletes temp chat pointers without touching public templates.
    blobs.put_public_template(ABC, b"template").await.unwrap();
    blobs.delete_all_public_temp_chats().await.unwrap();
    assert_eq!(blobs.get_public_temp_chat(ABC).await.unwrap(), None);
    assert_eq!(
        blobs.get_public_template(ABC).await.unwrap(),
        Some(b"template".to_vec())
    );
    assert!(
        std::fs::read_dir(root.join("public-temp-chats"))
            .map_or(true, |mut entries| entries.next().is_none())
    );
}

#[tokio::test]
async fn deleting_every_public_template_leaves_the_rest_of_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    blobs.put_slice(b"abc").await.unwrap();
    blobs
        .put_derived(
            DerivedKind::PagePreview,
            "abc.png",
            Bytes::from_static(b"png"),
        )
        .await
        .unwrap();
    blobs
        .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
        .await
        .unwrap();
    let digest = neha::blob::digest(b"bot template");
    blobs
        .put_bot_template(&digest, b"bot template")
        .await
        .unwrap();
    let other = "00".repeat(32);
    blobs.put_public_template(ABC, b"one").await.unwrap();
    blobs.put_public_template(&other, b"two").await.unwrap();

    blobs.delete_all_public_templates().await.unwrap();

    assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
    assert_eq!(blobs.get_public_template(&other).await.unwrap(), None);
    assert!(
        root.join("public-templates")
            .read_dir()
            .map_or(true, |mut entries| entries.next().is_none()),
        "the sweep removes every public template snapshot"
    );
    assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "abc.png")
            .await
            .unwrap(),
        Some(b"png".to_vec())
    );
    assert_eq!(
        blobs.get_public_page(ABC).await.unwrap(),
        Some(b"<p>page</p>".to_vec()),
        "the sweep leaves public Page snapshots alone"
    );
    assert_eq!(
        blobs.get_bot_template(&digest).await.unwrap(),
        Some(b"bot template".to_vec()),
        "the sweep leaves Bot template files alone"
    );
    // An empty prefix is already the requested state.
    blobs.delete_all_public_templates().await.unwrap();
}

#[cfg(feature = "test-support")]
#[test]
fn s3_public_template_snapshots_round_trip_and_the_sweep_spares_other_objects() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("public-templates").await;
        blobs.put_slice(b"abc").await.unwrap();
        assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
        blobs.put_public_template(ABC, b"one").await.unwrap();
        let other = "00".repeat(32);
        blobs.put_public_template(&other, b"two").await.unwrap();
        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
            .await
            .unwrap();
        // Republishing replaces the one object instead of adding another.
        blobs.put_public_template(ABC, b"three").await.unwrap();
        assert_eq!(
            blobs.get_public_template(ABC).await.unwrap(),
            Some(b"three".to_vec())
        );
        let mut expected = vec![
            format!("public-templates/{}/{}", &ABC[..2], ABC),
            format!("public-templates/public-pages/{ABC}.html"),
            format!("public-templates/public-templates/{other}.json"),
            format!("public-templates/public-templates/{ABC}.json"),
        ];
        expected.sort();
        assert_eq!(store_keys(&store), expected);

        blobs.delete_public_template(&other).await.unwrap();
        assert_eq!(blobs.get_public_template(&other).await.unwrap(), None);
        blobs.delete_all_public_templates().await.unwrap();
        assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
        let mut remaining = vec![
            format!("public-templates/{}/{}", &ABC[..2], ABC),
            format!("public-templates/public-pages/{ABC}.html"),
        ];
        remaining.sort();
        assert_eq!(
            store_keys(&store),
            remaining,
            "the sweep removes only the public-templates prefix"
        );
        blobs.delete_all_public_templates().await.unwrap();
    });
}

#[tokio::test]
async fn bot_template_files_round_trip_under_their_prefix_and_verify_their_digest() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    let payload = b"{\"format\":\"neha-bot-template\"}";
    let digest = neha::blob::digest(payload);
    assert_eq!(blobs.get_bot_template(&digest).await.unwrap(), None);

    blobs.put_bot_template(&digest, payload).await.unwrap();
    assert_eq!(
        blobs.get_bot_template(&digest).await.unwrap(),
        Some(payload.to_vec())
    );
    let object = root.join("bot-templates").join(format!("{digest}.json"));
    assert_eq!(std::fs::read(&object).unwrap(), payload);
    // Storing the same bytes under their digest is idempotent and leaves
    // no scratch file.
    blobs.put_bot_template(&digest, payload).await.unwrap();
    assert_eq!(
        entries(&root.join("bot-templates")),
        [std::ffi::OsStr::new(&format!("{digest}.json"))]
    );
    assert!(
        std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
        "a stored template leaves no scratch file"
    );

    // A valid digest with different bytes is refused before anything is
    // written: content addressing is what makes the object immutable.
    let other = neha::blob::digest(b"one template");
    let error = blobs
        .put_bot_template(&other, b"another template")
        .await
        .unwrap_err();
    assert!(
        matches!(error, BlobsError::BotTemplateDigestMismatch),
        "{error}"
    );
    assert!(!error.is_unavailable());
    assert!(!error.is_too_large());
    assert_eq!(blobs.get_bot_template(&other).await.unwrap(), None);

    blobs.delete_bot_template(&digest).await.unwrap();
    assert_eq!(blobs.get_bot_template(&digest).await.unwrap(), None);
    blobs.delete_bot_template(&digest).await.unwrap();
}

#[tokio::test]
async fn bot_template_files_refuse_malformed_digests_and_oversized_bytes_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    for bad in [
        String::new(),
        "ab".to_owned(),
        "AB".repeat(32),
        "../x".to_owned(),
        format!("{ABC}/x"),
        format!("{ABC}.json"),
    ] {
        assert!(
            matches!(
                blobs.put_bot_template(&bad, b"template").await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "put {bad:?}"
        );
        assert!(
            matches!(
                blobs.get_bot_template(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "get {bad:?}"
        );
        assert!(
            matches!(
                blobs.delete_bot_template(&bad).await,
                Err(BlobsError::MalformedDigest(_))
            ),
            "delete {bad:?}"
        );
    }

    let oversized = vec![b'x'; super::MAX_BOT_TEMPLATE_BYTES + 1];
    let digest = neha::blob::digest(&oversized);
    let error = blobs
        .put_bot_template(&digest, &oversized)
        .await
        .expect_err("an oversized template is refused");
    assert!(
        matches!(error, BlobsError::BotTemplateTooLarge) && error.is_too_large(),
        "{error}"
    );
    assert!(!error.is_unavailable());
    assert!(
        !root.join("bot-templates").exists(),
        "a refused template writes nothing"
    );

    // Exactly the limit is accepted.
    let largest = vec![b'y'; super::MAX_BOT_TEMPLATE_BYTES];
    let digest = neha::blob::digest(&largest);
    blobs.put_bot_template(&digest, &largest).await.unwrap();
    assert_eq!(
        blobs
            .get_bot_template(&digest)
            .await
            .unwrap()
            .map(|bytes| bytes.len()),
        Some(super::MAX_BOT_TEMPLATE_BYTES)
    );
}

#[tokio::test]
async fn deleting_every_bot_template_leaves_the_rest_of_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (root, blobs) = local_blobs(&dir);
    blobs.put_slice(b"abc").await.unwrap();
    blobs
        .put_derived(
            DerivedKind::PagePreview,
            "abc.png",
            Bytes::from_static(b"png"),
        )
        .await
        .unwrap();
    blobs
        .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
        .await
        .unwrap();
    let one = neha::blob::digest(b"one");
    let two = neha::blob::digest(b"two");
    blobs.put_bot_template(&one, b"one").await.unwrap();
    blobs.put_bot_template(&two, b"two").await.unwrap();

    blobs.delete_all_bot_templates().await.unwrap();

    assert_eq!(blobs.get_bot_template(&one).await.unwrap(), None);
    assert_eq!(blobs.get_bot_template(&two).await.unwrap(), None);
    assert!(
        root.join("bot-templates")
            .read_dir()
            .map_or(true, |mut entries| entries.next().is_none()),
        "the sweep removes every template object"
    );
    assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
    assert_eq!(
        blobs
            .get_derived(DerivedKind::PagePreview, "abc.png")
            .await
            .unwrap(),
        Some(b"png".to_vec())
    );
    assert_eq!(
        blobs.get_public_page(ABC).await.unwrap(),
        Some(b"<p>page</p>".to_vec()),
        "the sweep leaves public Page snapshots alone"
    );
    // An empty prefix is already the requested state.
    blobs.delete_all_bot_templates().await.unwrap();
}

#[cfg(feature = "test-support")]
#[test]
fn s3_bot_template_files_round_trip_and_the_sweep_spares_other_objects() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("templates").await;
        blobs.put_slice(b"abc").await.unwrap();
        assert_eq!(blobs.get_bot_template(ABC).await.unwrap(), None);
        assert!(matches!(
            blobs.put_bot_template(ABC, b"wrong bytes").await,
            Err(BlobsError::BotTemplateDigestMismatch)
        ));
        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
            .await
            .unwrap();
        blobs.put_bot_template(ABC, b"abc").await.unwrap();
        let other = neha::blob::digest(b"other template");
        blobs
            .put_bot_template(&other, b"other template")
            .await
            .unwrap();
        assert_eq!(
            blobs.get_bot_template(ABC).await.unwrap(),
            Some(b"abc".to_vec())
        );
        assert_eq!(
            blobs.get_bot_template(&other).await.unwrap(),
            Some(b"other template".to_vec())
        );
        let mut expected = vec![
            format!("templates/{}/{}", &ABC[..2], ABC),
            format!("templates/bot-templates/{other}.json"),
            format!("templates/bot-templates/{ABC}.json"),
            format!("templates/public-pages/{ABC}.html"),
        ];
        expected.sort();
        assert_eq!(store_keys(&store), expected);

        blobs.delete_bot_template(&other).await.unwrap();
        assert_eq!(blobs.get_bot_template(&other).await.unwrap(), None);
        blobs.delete_all_bot_templates().await.unwrap();
        assert_eq!(blobs.get_bot_template(ABC).await.unwrap(), None);
        let mut expected = vec![
            format!("templates/{}/{}", &ABC[..2], ABC),
            format!("templates/public-pages/{ABC}.html"),
        ];
        expected.sort();
        assert_eq!(
            store_keys(&store),
            expected,
            "the sweep removes only the bot-templates prefix"
        );
        blobs.delete_all_bot_templates().await.unwrap();
    });
}

#[cfg(feature = "test-support")]
#[test]
fn workspace_archive_operations_reject_non_canonical_keys() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("archive-guard").await;
        let file_sha = blobs.put_slice(b"keep me").await.unwrap();
        let file_key = format!("{}/{}", &file_sha[..2], file_sha);
        let foreign_archive = format!("workspaces/{}/notes.txt", Id::new());
        let traversal = format!("workspaces/{}/../{file_key}", Id::new());
        let bad_keys = [
            "",
            file_key.as_str(),
            foreign_archive.as_str(),
            traversal.as_str(),
            "workspaces/not-a-uuid/gen-1-000000000001.tar.gz",
            "workspaces/01900000-0000-7000-8000-000000000001/gen-1.tar.gz",
        ];

        for bad in bad_keys {
            assert!(
                matches!(
                    blobs
                        .presign_workspace_archive_write(bad, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                        .await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "presign write must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs
                        .presign_workspace_archive_read(bad, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                        .await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "presign read must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.workspace_archive_head(bad).await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "head must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.delete_workspace_archive(bad).await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "delete must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.create_multipart_upload(bad).await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "create multipart must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs
                        .presign_upload_part(
                            bad,
                            "upload",
                            1,
                            super::WORKSPACE_ARCHIVE_PRESIGN_TTL,
                        )
                        .await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "presign part must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.list_parts(bad, "upload").await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "list parts must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.complete_multipart_upload(bad, "upload", &[]).await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "complete multipart must reject {bad:?}"
            );
            assert!(
                matches!(
                    blobs.abort_multipart_upload(bad, "upload").await,
                    Err(BlobsError::InvalidArchiveKey)
                ),
                "abort multipart must reject {bad:?}"
            );
        }

        assert_eq!(store.delete_attempts(), 0);
        assert_eq!(blobs.get(&file_sha).await.unwrap(), b"keep me");
    });
}

#[cfg(feature = "test-support")]
#[test]
fn open_stream_with_size_and_range_avoid_extra_head_requests() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("single-head").await;
        let sha = blobs.put_slice(b"0123456789").await.unwrap();

        let heads_before = store.head_attempts();
        let total = blobs.size(&sha).await.unwrap();
        let BlobStream::Read { length, mut stream } =
            blobs.open_stream_with_size(&sha, total).await.unwrap()
        else {
            panic!("non-empty blob should open a read stream");
        };
        assert_eq!(length, 10);
        let mut full = Vec::new();
        while let Some(chunk) = stream.next().await {
            full.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(full, b"0123456789");
        assert_eq!(
            store.head_attempts() - heads_before,
            1,
            "full stream opened with known size issues only one HEAD"
        );

        let heads_before = store.head_attempts();
        let total = blobs.size(&sha).await.unwrap();
        let mut range = blobs.open_range_with_size(&sha, total, 2..6).await.unwrap();
        let mut part = Vec::new();
        while let Some(chunk) = range.stream.next().await {
            part.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(part, b"2345");
        assert_eq!(
            store.head_attempts() - heads_before,
            1,
            "ranged stream opened with known size issues only one HEAD"
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn bounded_named_reads_reject_oversized_stored_objects() {
    test_s3::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (root, local) = local_blobs(&dir);
        let oversized_page = vec![b'<'; super::MAX_PUBLIC_PAGE_BYTES + 1];
        let oversized_public_template = vec![b'{'; super::MAX_PUBLIC_TEMPLATE_BYTES + 1];
        let oversized_bot_template = vec![b'{'; super::MAX_BOT_TEMPLATE_BYTES + 1];

        for (rel, bytes) in [
            (format!("public-pages/{ABC}.html"), &oversized_page),
            (
                format!("public-templates/{ABC}.json"),
                &oversized_public_template,
            ),
            (format!("bot-templates/{ABC}.json"), &oversized_bot_template),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        assert!(matches!(
            local.get_public_page(ABC).await,
            Err(BlobsError::PublicPageTooLarge)
        ));
        assert!(matches!(
            local.get_public_template(ABC).await,
            Err(BlobsError::PublicTemplateTooLarge)
        ));
        assert!(matches!(
            local.get_bot_template(ABC).await,
            Err(BlobsError::BotTemplateTooLarge)
        ));

        let (_s3_dir, remote, _s3, store) = fake_s3_blobs("bounded-read").await;
        remote
            .put_public_page(ABC, Bytes::from_static(b"<p>ok</p>"))
            .await
            .unwrap();
        remote.put_public_template(ABC, b"{}").await.unwrap();
        let template_body = b"{\"name\":\"ok\"}";
        let template_digest = neha::blob::digest(template_body);
        remote
            .put_bot_template(&template_digest, template_body)
            .await
            .unwrap();
        let heads_before = store.head_attempts();
        assert_eq!(
            remote.get_public_page(ABC).await.unwrap(),
            Some(b"<p>ok</p>".to_vec())
        );
        assert_eq!(
            remote.get_public_template(ABC).await.unwrap(),
            Some(b"{}".to_vec())
        );
        assert_eq!(
            remote.get_bot_template(&template_digest).await.unwrap(),
            Some(template_body.to_vec())
        );
        assert_eq!(
            store.head_attempts(),
            heads_before,
            "named bounded remote reads use a single atomic GET without HEAD"
        );
        {
            let mut objects = store.objects.lock().unwrap();
            objects.insert(
                format!("bounded-read/public-pages/{ABC}.html"),
                oversized_page,
            );
            objects.insert(
                format!("bounded-read/public-templates/{ABC}.json"),
                oversized_public_template,
            );
            objects.insert(
                format!("bounded-read/bot-templates/{ABC}.json"),
                oversized_bot_template,
            );
        }
        assert!(matches!(
            remote.get_public_page(ABC).await,
            Err(BlobsError::PublicPageTooLarge)
        ));
        assert!(matches!(
            remote.get_public_template(ABC).await,
            Err(BlobsError::PublicTemplateTooLarge)
        ));
        assert!(matches!(
            remote.get_bot_template(ABC).await,
            Err(BlobsError::BotTemplateTooLarge)
        ));
        assert_eq!(
            store.head_attempts(),
            heads_before,
            "oversized named remote reads reject on GET without a prior HEAD"
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn bot_template_writes_never_replace_an_existing_object() {
    test_s3::block_on(async {
        let payload = b"{\"name\":\"immutable\"}";
        let digest = neha::blob::digest(payload);

        let dir = tempfile::tempdir().unwrap();
        let (root, local) = local_blobs(&dir);
        let local_path = root.join(format!("bot-templates/{digest}.json"));
        std::fs::create_dir_all(local_path.parent().unwrap()).unwrap();
        std::fs::write(&local_path, b"existing-local").unwrap();
        local.put_bot_template(&digest, payload).await.unwrap();
        assert_eq!(
            local.get_bot_template(&digest).await.unwrap(),
            Some(b"existing-local".to_vec())
        );

        let (_s3_dir, remote, _s3, store) = fake_s3_blobs("immutable-bot-template").await;
        store.objects.lock().unwrap().insert(
            format!("immutable-bot-template/bot-templates/{digest}.json"),
            b"existing-remote".to_vec(),
        );
        remote.put_bot_template(&digest, payload).await.unwrap();
        assert_eq!(
            remote.get_bot_template(&digest).await.unwrap(),
            Some(b"existing-remote".to_vec())
        );
    });
}

/// Opens a store on a fresh fake S3 with its own prefix.
#[cfg(feature = "test-support")]
async fn fake_s3_blobs(
    prefix: &str,
) -> (
    tempfile::TempDir,
    Blobs,
    crate::test_fake_s3::FakeS3,
    crate::test_fake_s3::FakeStore,
) {
    use crate::test_fake_s3::FakeS3;

    let s3 = FakeS3::start().await;
    s3.register_credentials("test", "test");
    let storage = s3.s3_storage("neha", prefix);
    let dir = tempfile::tempdir().unwrap();
    let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
    let store = s3.store().clone();

    (dir, blobs, s3, store)
}

/// Returns every object key of one fake store, sorted.
#[cfg(feature = "test-support")]
fn store_keys(store: &crate::test_fake_s3::FakeStore) -> Vec<String> {
    let mut keys: Vec<String> = store.objects.lock().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[test]
fn blobs_error_backend_kind_exposes_closed_opendal_kind() {
    use opendal::ErrorKind;

    let backend_err =
        BlobsError::Backend(opendal::Error::new(ErrorKind::PermissionDenied, "denied"));
    assert_eq!(backend_err.backend_kind(), Some("PermissionDenied"));
    let open_err = BlobsError::Open(opendal::Error::new(ErrorKind::ConfigInvalid, "bad"));
    assert_eq!(open_err.backend_kind(), Some("ConfigInvalid"));
    assert_eq!(BlobsError::ObjectConflict.backend_kind(), None);
}

#[cfg(feature = "test-support")]
#[test]
fn s3_immutable_writes_never_require_if_none_match() {
    test_s3::block_on(async {
        let prefix = "no-if-none-match";
        let (_dir, blobs, _s3, store) = fake_s3_blobs(prefix).await;
        store.set_reject_if_none_match(true);

        // Content-addressed put succeeds without sending If-None-Match, and
        // repeats skip re-uploading via stat.
        let first = blobs.put_slice(b"abc").await.unwrap();
        assert_eq!(first, ABC);
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        assert_eq!(store.put_attempts(), 1);

        let second = blobs.put_slice(b"abc").await.unwrap();
        assert_eq!(second, ABC);
        assert_eq!(store.put_attempts(), 1);

        // An existing object under a digest is preserved, not overwritten.
        let payload = b"different content";
        let digest = neha::blob::digest(payload);
        let existing_key = format!("{prefix}/{}/{digest}", &digest[..2]);
        store
            .objects
            .lock()
            .unwrap()
            .insert(existing_key, b"seeded".to_vec());
        let stored = blobs.put_slice(payload).await.unwrap();
        assert_eq!(stored, digest);
        assert_eq!(blobs.get(&digest).await.unwrap(), b"seeded");
        assert_eq!(store.put_attempts(), 1);

        // Plugin archive write succeeds without If-None-Match, reuses an
        // identical archive, and still rejects mismatched bytes with ObjectConflict.
        blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();
        assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
        assert_eq!(store.put_attempts(), 2);

        blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();
        assert_eq!(store.put_attempts(), 2);

        assert!(matches!(
            blobs.put_plugin_archive(ABC, b"archive two").await,
            Err(BlobsError::ObjectConflict)
        ));
        assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
        assert_eq!(store.put_attempts(), 2);

        // Streamed upload uses plain CopyObject without If-None-Match and
        // falls back to plain streaming when CopyObject is unsupported.
        let stream_payload: Vec<u8> = (0..3000).map(|index| (index % 251) as u8).collect();
        let puts_before = store.put_attempts();
        let streamed = blobs
            .put_stream(stream_of(ok_chunks(&stream_payload, 128)), 64 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(streamed.sha256, neha::blob::digest(&stream_payload));
        assert_eq!(blobs.get(&streamed.sha256).await.unwrap(), stream_payload);
        // Only the staging upload used PUT; promotion used server-side CopyObject.
        assert_eq!(store.put_attempts() - puts_before, 1);

        // Duplicate stream cleans up staging and skips CopyObject via stat.
        let puts_before = store.put_attempts();
        let again = blobs
            .put_stream(stream_of(ok_chunks(&stream_payload, 512)), 64 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(again, streamed);
        assert_eq!(store.put_attempts() - puts_before, 1);
        assert!(
            store_keys(&store)
                .iter()
                .all(|key| !key.contains("/staging/")),
            "staging objects must be cleaned up"
        );

        // Unsupported CopyObject falls back to plain streamed PUT without If-None-Match.
        store.set_unsupported_copy(true);
        let fallback_payload = b"streamed fallback when copy is unsupported";
        let puts_before = store.put_attempts();
        let fallback = blobs
            .put_stream(stream_of(ok_chunks(fallback_payload, 16)), 1024)
            .await
            .unwrap();
        assert_eq!(fallback.sha256, neha::blob::digest(fallback_payload));
        assert_eq!(blobs.get(&fallback.sha256).await.unwrap(), fallback_payload);
        assert_eq!(store.put_attempts() - puts_before, 2);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_stat_permission_denied_fails_without_writing_or_leaking_staging() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("deny-head").await;
        store.set_deny_head(true);

        let put_err = blobs.put_slice(b"abc").await.unwrap_err();
        assert_eq!(put_err.backend_kind(), Some("PermissionDenied"));
        assert!(!put_err.is_unavailable(), "{put_err}");
        assert_eq!(store.put_attempts(), 0);

        let plugin_err = blobs.put_plugin_archive(ABC, b"archive").await.unwrap_err();
        assert_eq!(plugin_err.backend_kind(), Some("PermissionDenied"));
        assert!(!plugin_err.is_unavailable(), "{plugin_err}");
        assert_eq!(store.put_attempts(), 0);

        let stream_err = blobs
            .put_stream(stream_of(ok_chunks(b"abc", 2)), 1024)
            .await
            .unwrap_err();
        assert_eq!(stream_err.backend_kind(), Some("PermissionDenied"));
        assert!(!stream_err.is_unavailable(), "{stream_err}");
        // Only the staging upload used PUT; promotion failed at HEAD without
        // issuing CopyObject or destination PUT, and cleaned up staging.
        assert_eq!(store.put_attempts(), 1);
        assert_eq!(store.copy_attempts(), 0);
        assert!(
            store_keys(&store).is_empty(),
            "failed stat must not leave staging or destination objects: {:?}",
            store_keys(&store)
        );
    });
}

#[test]
fn archive_keys_accept_gzip_and_zstd_while_writes_stay_gzip() {
    let computer = Id::new();
    let nonce = "0123456789ab";
    let gzip = super::workspace_archive_key(computer, 7, nonce);
    let zstd = format!("workspaces/{computer}/gen-7-{nonce}.tar.zst");

    assert_eq!(gzip, format!("workspaces/{computer}/gen-7-{nonce}.tar.gz"));
    assert_eq!(super::worker_archive_key_generation(&gzip), Some(7));
    assert_eq!(super::worker_archive_key_generation(&zstd), Some(7));
    for bad in [
        format!("workspaces/{computer}/gen-7-{nonce}.tgz"),
        format!("workspaces/{computer}/gen-7-{nonce}.tar.zstx"),
        format!("workspaces/{computer}/gen-7-{nonce}.tar.gz.bak"),
    ] {
        assert_eq!(super::worker_archive_key_generation(&bad), None, "{bad}");
    }
}

#[cfg(feature = "test-support")]
#[test]
fn zstd_archive_keys_are_stored_listed_and_presigned() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, _store) = fake_s3_blobs("zstd-archive").await;
        let key = format!("workspaces/{}/gen-2-0123456789ab.tar.zst", Id::new());
        blobs
            .operator
            .write(&key, b"zstd-bytes".to_vec())
            .await
            .unwrap();

        assert_eq!(blobs.workspace_archive_head(&key).await.unwrap(), 10);
        let listed = blobs.list_workspace_archive_objects().await.unwrap();
        assert!(
            listed.iter().any(|object| object.key == key),
            "the zstd archive is listed: {listed:?}"
        );
        let read = blobs
            .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        assert!(read.uri.contains(".tar.zst"), "{}", read.uri);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn multipart_support_requires_a_signing_s3_store() {
    let directory = tempfile::tempdir().unwrap();
    let (_root, local) = local_blobs(&directory);
    assert!(!local.supports_multipart());
    let key = super::workspace_archive_key(Id::new(), 1, "0123456789ab");
    let error = test_s3::block_on(local.create_multipart_upload(&key)).unwrap_err();
    assert!(matches!(error, BlobsError::MultipartUnsupported));

    test_s3::block_on(async {
        let s3 = crate::test_fake_s3::FakeS3::start().await;
        let storage = s3.s3_storage("neha", "without-credentials");
        let blobs = Blobs::open_without_credentials(&storage).unwrap();
        assert!(!blobs.supports_multipart());
        let error = blobs.create_multipart_upload(&key).await.unwrap_err();
        assert!(matches!(error, BlobsError::MultipartUnsupported));
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_multipart_upload_paginates_lists_completes_and_reads_an_open_range() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        s3.register_credentials("test", "test");
        let store = s3.store().clone();
        store.set_list_parts_page_size(2);
        let storage = s3.s3_storage("neha", "multipart-round-trip");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        assert!(blobs.supports_multipart());

        let key = format!("workspaces/{}/gen-5-0123456789ab.tar.zst", Id::new());
        let upload_id = blobs.create_multipart_upload(&key).await.unwrap();
        assert_eq!(store.pending_uploads(), 1);

        let chunks: [&[u8]; 5] = [b"first", b"second-part", b"third", b"fourth-part", b"fifth"];
        let client = http_client();
        for (index, chunk) in chunks.iter().enumerate() {
            let part = blobs
                .presign_upload_part(
                    &key,
                    &upload_id,
                    index as u32 + 1,
                    super::WORKSPACE_ARCHIVE_PRESIGN_TTL,
                )
                .await
                .unwrap();
            let mut request = client.put(&part.uri).body(chunk.to_vec());
            for (name, value) in &part.headers {
                request = request.header(name, value);
            }
            let response = request.send().await.unwrap();
            assert!(
                response.status().is_success(),
                "part {} upload failed: {}",
                index + 1,
                response.status()
            );
        }
        assert_eq!(store.part_uploads(), chunks.len());

        let parts = blobs.list_parts(&key, &upload_id).await.unwrap();
        assert_eq!(
            parts
                .iter()
                .map(|part| part.part_number)
                .collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );
        assert_eq!(
            parts.iter().map(|part| part.size).collect::<Vec<_>>(),
            chunks
                .iter()
                .map(|chunk| chunk.len() as u64)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            store.list_parts_requests(),
            3,
            "five parts with pages of two take three ListParts calls"
        );

        blobs
            .complete_multipart_upload(&key, &upload_id, &parts)
            .await
            .unwrap();
        assert_eq!(store.pending_uploads(), 0);
        let expected: Vec<u8> = chunks.concat();
        assert_eq!(
            blobs.workspace_archive_head(&key).await.unwrap(),
            expected.len() as u64
        );

        let read = blobs
            .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        let offset = 7;
        let response = client
            .get(&read.uri)
            .header("Range", format!("bytes={offset}-"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response
                .headers()
                .get("content-range")
                .unwrap()
                .to_str()
                .unwrap(),
            &format!("bytes {offset}-{}/{}", expected.len() - 1, expected.len())
        );
        assert_eq!(
            response.bytes().await.unwrap().to_vec(),
            expected[offset..],
            "the open-ended range resumes at the interrupted offset"
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_multipart_abort_is_idempotent_and_missing_uploads_are_not_errors() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("multipart-abort").await;
        let key = super::workspace_archive_key(Id::new(), 1, "0123456789ab");
        let upload_id = blobs.create_multipart_upload(&key).await.unwrap();
        assert_eq!(store.pending_uploads(), 1);

        blobs
            .abort_multipart_upload(&key, &upload_id)
            .await
            .unwrap();
        assert_eq!(store.pending_uploads(), 0);
        assert_eq!(store.aborted_uploads(), 1);

        blobs
            .abort_multipart_upload(&key, &upload_id)
            .await
            .expect("aborting an already absent upload is the requested state");
        assert_eq!(
            store.aborted_uploads(),
            1,
            "the repeated abort did not abort another upload"
        );
        blobs
            .abort_multipart_upload(&key, "never-created")
            .await
            .unwrap();

        assert!(
            blobs
                .list_parts(&key, "never-created")
                .await
                .unwrap_err()
                .is_missing()
        );
        assert!(
            blobs
                .complete_multipart_upload(&key, "never-created", &[])
                .await
                .unwrap_err()
                .is_missing()
        );
    });
}

#[cfg(feature = "test-support")]
#[test]
fn multipart_upload_ids_with_reserved_query_characters_round_trip() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("multipart-upload-id").await;
        let key = super::workspace_archive_key(Id::new(), 1, "0123456789ab");
        let upload_id = "u+1/2=";
        store.uploads.lock().unwrap().insert(
            upload_id.to_owned(),
            std::collections::BTreeMap::from([(1_usize, b"part".to_vec())]),
        );

        let parts = blobs.list_parts(&key, upload_id).await.unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].part_number, 1);
        blobs.abort_multipart_upload(&key, upload_id).await.unwrap();
        assert_eq!(store.pending_uploads(), 0);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn s3_complete_200_xml_error_is_not_success() {
    test_s3::block_on(async {
        let (_dir, blobs, _s3, store) = fake_s3_blobs("multipart-200-error").await;
        let key = super::workspace_archive_key(Id::new(), 2, "abcdef012345");
        let upload_id = blobs.create_multipart_upload(&key).await.unwrap();
        let part = blobs
            .presign_upload_part(&key, &upload_id, 1, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
            .await
            .unwrap();
        let client = http_client();
        let mut request = client.put(&part.uri).body(b"payload".to_vec());
        for (name, value) in &part.headers {
            request = request.header(name, value);
        }
        assert!(request.send().await.unwrap().status().is_success());
        let parts = blobs.list_parts(&key, &upload_id).await.unwrap();

        store.set_complete_200_error(true);
        let error = blobs
            .complete_multipart_upload(&key, &upload_id, &parts)
            .await
            .unwrap_err();
        assert!(!error.is_missing(), "{error}");
        assert_eq!(
            store.pending_uploads(),
            1,
            "a 200 XML Error leaves the upload active for a retry"
        );

        store.set_complete_200_error(false);
        blobs
            .complete_multipart_upload(&key, &upload_id, &parts)
            .await
            .unwrap();
        assert_eq!(store.pending_uploads(), 0);
    });
}

#[cfg(feature = "test-support")]
#[test]
fn a_suspended_multipart_control_request_times_out() {
    use crate::test_fake_s3::FakeS3;

    test_s3::block_on(async {
        let s3 = FakeS3::start().await;
        let store = s3.store().clone();
        s3.register_credentials("test", "test");
        super::set_test_s3_timeout_for_endpoint(
            s3.endpoint(),
            std::time::Duration::from_millis(300),
        );
        let storage = s3.s3_storage("neha", "multipart-timeout");
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        let key = super::workspace_archive_key(Id::new(), 1, "0123456789ab");

        store.set_stall(true);
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            blobs.create_multipart_upload(&key),
        )
        .await
        .expect("a hung multipart request must time out")
        .unwrap_err();
        assert!(error.is_unavailable(), "{error}");
        assert!(store.stall_hits() >= 1, "the request reached the stall");

        store.set_stall(false);
        store.release_stalled();
    });
}
