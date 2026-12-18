//! The standard picture a vision Model reads for an uploaded image.
//!
//! The original bytes stay authoritative under their digest. The first read
//! that needs a vision picture normalizes them (EXIF orientation, at most
//! 1568px on the longest edge, JPEG at about 300 KiB) and caches the result
//! under `derived/vision/<sha256>.jpg`. A failed normalization falls back to
//! the original JPEG when it is small enough, and a failure of any kind is
//! `None`: a picture is optional Model input and never fails a Run.

use bytes::Bytes;
use neha::computer::PictureFormat;
use neha_blob::blobs::{Blobs, DerivedKind};
use neha_computer::picture::{Picture, VISION_FALLBACK_MAX_BYTES, encode_vision, vision_from_jpeg};

/// The suffix every standard vision picture carries.
const VISION_KEY_SUFFIX: &str = ".jpg";

/// Returns the standard vision picture for the bytes stored under one digest.
///
/// A cached `derived/vision` picture is decoded first; a miss or an unusable
/// cache entry normalizes the original bytes and rewrites the cache. Only a
/// raster the file reader accepts (PNG, JPEG, WebP, GIF) is encoded. When
/// normalization fails, an original JPEG of at most two MiB stands in for it
/// without being cached; everything else yields `None`.
pub async fn vision_picture(blobs: &Blobs, sha256: &str) -> Option<Picture> {
    let name = format!("{sha256}{VISION_KEY_SUFFIX}");
    if let Ok(Some(bytes)) = blobs.get_derived(DerivedKind::Vision, &name).await
        && let Some(picture) = vision_from_jpeg(bytes)
    {
        return Some(picture);
    }

    let original = blobs.get(sha256).await.ok()?;
    match encode_vision(&original) {
        Ok(picture) => {
            // The cache is a convenience: a write failure still lets the Run
            // read the picture, and the next read tries to store it again.
            let _ = blobs
                .put_derived(
                    DerivedKind::Vision,
                    &name,
                    Bytes::from(picture.bytes.clone()),
                )
                .await;
            Some(picture)
        }
        Err(_) => fallback_picture(original),
    }
}

/// Returns the original JPEG when it is small enough to stand in for the
/// standard picture; any other bytes yield `None`.
fn fallback_picture(bytes: Vec<u8>) -> Option<Picture> {
    let is_small_jpeg = neha::computer::picture_format(&bytes) == Some(PictureFormat::Jpeg)
        && bytes.len() <= VISION_FALLBACK_MAX_BYTES;
    is_small_jpeg.then(|| vision_from_jpeg(bytes)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Storage;
    use neha_blob::blobs::Blobs;

    fn blobs(dir: &tempfile::TempDir) -> Blobs {
        Blobs::open(dir.path(), &Storage::Local).expect("a local Blob store")
    }

    /// A deterministic PNG larger than the vision edge cap.
    fn large_png() -> Vec<u8> {
        let (width, height) = (2000, 1000);
        let mut rgb = image::RgbImage::new(width, height);
        for (x, y, pixel) in rgb.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, 64]);
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("a PNG");
        bytes.into_inner()
    }

    /// A small JPEG that the fallback path accepts.
    fn small_jpeg() -> Vec<u8> {
        neha_computer::picture::encode_picture(&[200_u8; 4 * 4 * 3], 4, 4)
            .expect("a JPEG")
            .bytes
    }

    #[tokio::test]
    async fn a_vision_picture_is_standardized_and_cached() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from(large_png()))
            .await
            .expect("the original is stored");
        let name = format!("{sha}.jpg");

        let picture = vision_picture(&blobs, &sha)
            .await
            .expect("a vision picture");
        assert_eq!(picture.media_type, "image/jpeg");
        assert!(
            picture.width.max(picture.height) <= neha_computer::picture::VISION_MAX_EDGE,
            "the long edge is capped: {}x{}",
            picture.width,
            picture.height
        );
        assert!(
            blobs
                .derived_exists(DerivedKind::Vision, &name)
                .await
                .expect("the cache is readable"),
            "the standard picture is cached under derived/vision"
        );
        let cached = blobs
            .get_derived(DerivedKind::Vision, &name)
            .await
            .expect("the cache is readable")
            .expect("the cache is filled");
        assert_eq!(cached, picture.bytes);

        let again = vision_picture(&blobs, &sha)
            .await
            .expect("a cached picture");
        assert_eq!(again.bytes, cached, "the second read uses the cache");
    }

    #[tokio::test]
    async fn a_cached_vision_picture_is_read_without_the_original() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let missing = neha::blob::digest(b"no original");
        let jpeg = small_jpeg();
        blobs
            .put_derived(
                DerivedKind::Vision,
                &format!("{missing}.jpg"),
                bytes::Bytes::from(jpeg.clone()),
            )
            .await
            .expect("the cache is written");

        let picture = vision_picture(&blobs, &missing)
            .await
            .expect("the cache alone answers");
        assert_eq!(picture.bytes, jpeg);
    }

    #[tokio::test]
    async fn missing_or_non_image_bytes_yield_no_picture() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        assert!(
            vision_picture(&blobs, &neha::blob::digest(b"absent"))
                .await
                .is_none()
        );
        let sha = blobs
            .put(bytes::Bytes::from_static(b"not an image"))
            .await
            .expect("the bytes are stored");
        assert!(
            vision_picture(&blobs, &sha).await.is_none(),
            "a non-raster never yields a picture"
        );
    }

    #[test]
    fn the_fallback_accepts_only_a_small_jpeg() {
        let jpeg = small_jpeg();
        let picture = fallback_picture(jpeg.clone()).expect("a small JPEG stands in");
        assert_eq!(picture.media_type, "image/jpeg");
        assert_eq!(picture.bytes, jpeg);

        assert!(fallback_picture(b"not an image".to_vec()).is_none());
        let mut oversized = jpeg;
        oversized.resize(VISION_FALLBACK_MAX_BYTES + 1, 0);
        assert!(
            fallback_picture(oversized).is_none(),
            "a fallback beyond two MiB is refused"
        );
    }
}
