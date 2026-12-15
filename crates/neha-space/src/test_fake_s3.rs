//! Compatibility shim for the fake S3 test server.
//!
//! The server lives in `neha-blob` behind its `test-support` feature, so the
//! blob store's own tests share it with the Space's tests.

pub(crate) use neha_blob::test_fake_s3::{FakeStore, fake_s3};
