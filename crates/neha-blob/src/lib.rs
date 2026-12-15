//! Durable blob storage for Files, package archives, and Workspace archives.

pub mod blobs;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_fake_s3;
