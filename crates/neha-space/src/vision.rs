//! The standard picture a vision Model reads for an uploaded image.
//!
//! The original bytes stay authoritative under their digest. The first read
//! that needs a vision picture normalizes them (EXIF orientation, at most
//! 1568px on the longest edge, JPEG at about 300 KiB) and caches the result
//! under `derived/vision/<sha256>.jpg`. A failed normalization falls back to
//! the original JPEG when it is small enough, and a failure of any kind is
//! `None`: a picture is optional Model input and never fails a Run.
//!
//! Both ends of that work are bounded. A source whose *header* declares more
//! than [`VISION_SOURCE_MAX_PIXELS`] or a longer edge than
//! [`VISION_SOURCE_MAX_EDGE`] is refused before a decoder touches it, because a
//! few compressed kilobytes can declare gigapixels. Decodes share a small CPU
//! budget, and one that cannot get a permit within five seconds yields no
//! picture rather than stalling the Run; a cache hit only reads a header, so it
//! never waits behind that queue.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bytes::Bytes;
use neha::computer::PictureFormat;
use neha_blob::blobs::{Blobs, DerivedKind};
use neha_computer::picture::{
    Picture, VISION_FALLBACK_MAX_BYTES, VISION_SOURCE_MAX_EDGE, VISION_SOURCE_MAX_PIXELS,
    encode_vision, sniff_dimensions, vision_from_jpeg, vision_from_jpeg_header,
};
use tokio::sync::Semaphore;

/// The suffix every standard vision picture carries.
const VISION_KEY_SUFFIX: &str = ".jpg";

/// The largest source raster read into memory for vision normalization.
///
/// Larger files are skipped before acquiring a decode permit or reading blob
/// bytes so a 100 MiB upload can never spike heap on the vision path.
const MAX_VISION_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

/// Image codecs are CPU-bound and may allocate large pixel buffers. Keep them
/// off Tokio's worker threads and bound how many run at once.
///
/// Two decodes at a time leaves the rest of the machine to the Run itself: a
/// picture is optional input, so a queue of them must never crowd out the Model
/// call it decorates.
static VISION_CPU: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::const_new(2)));

/// The longest a vision operation waits for a decode permit before giving up.
///
/// Past this wait the picture is worth less than the Run's latency: the Model
/// still answers, just without the image. Refusing is always safe because a
/// picture is optional input.
const VISION_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Returns the standard vision picture for the bytes stored under one digest.
///
/// A cached `derived/vision` picture is read from its JPEG header first; a miss
/// or an unusable cache entry then reads the original's declared size, refuses a
/// source this build will not decode, and otherwise normalizes the bytes and
/// rewrites the cache. Only a raster the file reader accepts (PNG, JPEG, WebP,
/// GIF) is encoded. When normalization fails, an original JPEG of at most two
/// MiB stands in for it without being cached; everything else yields `None`.
pub async fn vision_picture(blobs: &Blobs, sha256: &str) -> Option<Picture> {
    vision_picture_with(blobs, sha256, &VISION_CPU, VISION_QUEUE_TIMEOUT).await
}

/// Returns the standard vision picture, decoding against `cpu` and `wait`.
///
/// The budget and the wait are parameters so a test can saturate the queue or
/// shrink the wait and observe the refusal without depending on elapsed time.
async fn vision_picture_with(
    blobs: &Blobs,
    sha256: &str,
    cpu: &Arc<Semaphore>,
    wait: Duration,
) -> Option<Picture> {
    let name = format!("{sha256}{VISION_KEY_SUFFIX}");
    if let Ok(Some(bytes)) = blobs.get_derived(DerivedKind::Vision, &name).await
        && let Some(picture) = cached_picture(bytes).await
    {
        return Some(picture);
    }

    let size = blobs.size(sha256).await.ok()?;
    if size == 0 || size > MAX_VISION_SOURCE_BYTES {
        return None;
    }
    let permit = tokio::time::timeout(wait, cpu.clone().acquire_owned())
        .await
        .ok()?
        .ok()?;
    let original = blobs.get(sha256).await.ok()?;
    if original.len() as u64 > MAX_VISION_SOURCE_BYTES {
        return None;
    }
    // Non-raster bytes (PDF, SVG, text, unknown) never yield a vision picture:
    // reject them immediately before spawning a blocking decode task.
    neha::computer::picture_format(&original)?;
    // A bomb or a distorted canvas is refused from its header, before any
    // decoder allocates for it; the check and decode share one blocking task
    // under the held CPU permit. The refusal is deliberately one-sided:
    // `sniff_dimensions` answers only for a recognized raster whose header
    // parses, and `is_some_and` makes an unreadable header fall through to the
    // encode below. A sniff that cannot read a source must never refuse one
    // the decoder could still read.
    let (picture, cache) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if sniff_dimensions(&original).is_some_and(|size| !source_fits_vision(size)) {
            return (None, false);
        }
        match encode_vision(&original) {
            Ok(picture) => (Some(picture), true),
            Err(_) => (fallback_picture(original), false),
        }
    })
    .await
    .ok()?;
    let picture = picture?;
    if cache {
        // The cache is a convenience: a write failure still lets the Run
        // read the picture, and the next read tries to store it again.
        let _ = blobs
            .put_derived(
                DerivedKind::Vision,
                &name,
                Bytes::from_owner(picture.bytes.clone()),
            )
            .await;
    }
    Some(picture)
}

/// Reads a cached vision JPEG's header into a picture.
///
/// A hit decodes no pixels, so it neither takes a decode permit nor waits for
/// one: a Run that already has its picture must not queue behind other Runs'
/// decodes. A cancelled or panicked read is a missing picture, which sends the
/// caller to the original bytes.
async fn cached_picture(bytes: Vec<u8>) -> Option<Picture> {
    tokio::task::spawn_blocking(move || vision_from_jpeg_header(bytes))
        .await
        .ok()
        .flatten()
}

/// Whether a source header's declared size is one this build decodes for vision.
///
/// Both bounds matter: the edge stops a long thin distortion, and the pixel
/// count stops a square bomb whose edge alone stays plausible.
fn source_fits_vision((width, height): (u32, u32)) -> bool {
    width <= VISION_SOURCE_MAX_EDGE
        && height <= VISION_SOURCE_MAX_EDGE
        && u64::from(width) * u64::from(height) <= VISION_SOURCE_MAX_PIXELS
}

/// Returns a small JPEG stand-in for the standard picture, applying orientation
/// and re-encoding when needed; any other bytes yield `None`.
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
            .to_vec()
    }

    /// Prefixes a JPEG with one EXIF orientation entry.
    fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut app1 = vec![0xff, 0xe1, 0x00, 0x22];
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(&[b'I', b'I', 42, 0, 8, 0, 0, 0]);
        app1.extend_from_slice(&[1, 0]);
        app1.extend_from_slice(&[0x12, 0x01, 3, 0]);
        app1.extend_from_slice(&[1, 0, 0, 0]);
        app1.extend_from_slice(&[orientation as u8, 0, 0, 0]);
        app1.extend_from_slice(&[0, 0, 0, 0]);
        let mut bytes = Vec::with_capacity(jpeg.len() + app1.len());
        bytes.extend_from_slice(&jpeg[..2]);
        bytes.extend_from_slice(&app1);
        bytes.extend_from_slice(&jpeg[2..]);
        bytes
    }

    /// Keeps the JPEG header and start-of-scan segment, without pixel data.
    fn jpeg_header(jpeg: &[u8]) -> Vec<u8> {
        let mut at = 2;
        while at + 4 <= jpeg.len() {
            if jpeg[at] != 0xff {
                at += 1;
                continue;
            }
            let segment = u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
            if jpeg[at + 1] == 0xda {
                return jpeg[..at + 2 + segment].to_vec();
            }
            at += 2 + segment;
        }
        panic!("a JPEG start-of-scan header");
    }

    /// A twelve-megapixel PNG of one flat colour.
    ///
    /// The flat colour keeps the fixture cheap to compress; the size is what
    /// matters, because it sits just under the vision source bound.
    fn twelve_megapixel_png() -> Vec<u8> {
        let (width, height) = (4000, 3000);
        let frame = image::RgbImage::from_pixel(width, height, image::Rgb([40, 90, 160]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(frame)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("a PNG");
        bytes.into_inner()
    }

    /// A PNG whose IHDR declares `width` by `height`, with no pixel data.
    ///
    /// The vision path refuses a source from its header alone, so a bomb has to
    /// be describable in a few dozen bytes. Building the real 48-megapixel frame
    /// would spend exactly the allocation production refuses.
    fn png_header_declaring(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        // 8 bits per channel, RGB, deflate, filter 0, no interlace.
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&png_chunk_crc(b"IHDR", &ihdr).to_be_bytes());
        // The reader stops at the first IDAT, so one must be present even
        // though it declares no compressed rows.
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(b"IDAT");
        bytes.extend_from_slice(&png_chunk_crc(b"IDAT", &[]).to_be_bytes());
        bytes
    }

    /// The CRC-32 a PNG chunk carries over its kind and contents.
    fn png_chunk_crc(kind: &[u8], contents: &[u8]) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(contents);
        crc.sum()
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
        assert_eq!(cached.as_slice(), picture.bytes.as_ref());

        let again = vision_picture(&blobs, &sha)
            .await
            .expect("a cached picture");
        assert_eq!(
            again.bytes.as_ref(),
            cached.as_slice(),
            "the second read uses the cache"
        );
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
        assert_eq!(picture.bytes.as_ref(), jpeg.as_slice());
    }

    #[tokio::test]
    async fn a_cached_vision_picture_reads_only_its_header_and_orientation() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let missing = neha::blob::digest(b"header only");
        let mut rgb = vec![0u8; 64 * 32 * 3];
        for (index, byte) in rgb.iter_mut().enumerate() {
            *byte = (index * 37) as u8;
        }
        let jpeg = neha_computer::picture::encode_picture(&rgb, 64, 32)
            .expect("a JPEG")
            .bytes;
        let header = jpeg_header(&with_exif_orientation(&jpeg, 6));
        assert!(
            header.len() < jpeg.len(),
            "the fixture omits the pixel scan"
        );
        blobs
            .put_derived(
                DerivedKind::Vision,
                &format!("{missing}.jpg"),
                bytes::Bytes::from(header.clone()),
            )
            .await
            .expect("the cache is written");

        let picture = vision_picture(&blobs, &missing)
            .await
            .expect("the cache header answers without decoding pixels");
        assert_eq!((picture.width, picture.height), (32, 64));
        assert_eq!(picture.bytes.as_ref(), header.as_slice());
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
        assert_eq!(picture.bytes.as_ref(), jpeg.as_slice());

        assert!(fallback_picture(b"not an image".to_vec()).is_none());
        let mut oversized = jpeg;
        oversized.resize(VISION_FALLBACK_MAX_BYTES + 1, 0);
        assert!(
            fallback_picture(oversized).is_none(),
            "a fallback beyond two MiB is refused"
        );
    }

    #[tokio::test]
    async fn a_source_at_the_vision_bound_is_standardized() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from(twelve_megapixel_png()))
            .await
            .expect("the original is stored");

        let picture = vision_picture(&blobs, &sha)
            .await
            .expect("a twelve-megapixel source is decoded");
        assert_eq!(picture.media_type, "image/jpeg");
        assert!(
            picture.width.max(picture.height) <= neha_computer::picture::VISION_MAX_EDGE,
            "the picture is still capped: {}x{}",
            picture.width,
            picture.height
        );
        assert!(
            blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "a source inside the bound is cached"
        );
    }

    #[tokio::test]
    async fn a_source_beyond_the_pixel_bound_yields_nothing_and_writes_no_cache() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from(png_header_declaring(8000, 6000)))
            .await
            .expect("the original is stored");
        assert!(
            u64::from(8000_u32) * u64::from(6000_u32) > VISION_SOURCE_MAX_PIXELS,
            "the fixture declares more pixels than the bound"
        );

        assert!(
            vision_picture(&blobs, &sha).await.is_none(),
            "a header declaring 48 megapixels is refused before any decode"
        );
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "a refused source never reaches the encoder or the cache"
        );
    }

    #[tokio::test]
    async fn an_over_long_edge_yields_nothing() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let wide = VISION_SOURCE_MAX_EDGE + 1;
        let sha = blobs
            .put(bytes::Bytes::from(png_header_declaring(wide, 4)))
            .await
            .expect("the original is stored");

        assert!(
            vision_picture(&blobs, &sha).await.is_none(),
            "an edge over the source bound is refused even when the pixel count is small"
        );
    }

    #[tokio::test]
    async fn a_cached_picture_answers_while_every_decode_permit_is_taken() {
        // No permit is ever available, and the wait is zero, so a cache hit that
        // still took the decode path could not succeed. It succeeds because a hit
        // reads a header only, and a Run's own picture must not queue behind
        // other Runs' decodes.
        let cpu = Arc::new(Semaphore::const_new(0));
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = neha::blob::digest(b"a cached picture");
        let jpeg = small_jpeg();
        blobs
            .put_derived(
                DerivedKind::Vision,
                &format!("{sha}.jpg"),
                bytes::Bytes::from(jpeg.clone()),
            )
            .await
            .expect("the cache is written");

        let picture = vision_picture_with(&blobs, &sha, &cpu, Duration::ZERO)
            .await
            .expect("the cache answers without a decode permit");
        assert_eq!(picture.bytes.as_ref(), jpeg.as_slice());
    }

    #[tokio::test]
    async fn a_queued_decode_past_its_wait_yields_no_picture() {
        // `const_new(0)` never frees a permit, so the wait always expires and the
        // assertion does not depend on how long anything took: the same input
        // succeeds against the shared budget in the test above.
        let cpu = Arc::new(Semaphore::const_new(0));
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from(large_png()))
            .await
            .expect("the original is stored");

        assert!(
            vision_picture_with(&blobs, &sha, &cpu, Duration::ZERO)
                .await
                .is_none(),
            "a decode that cannot start in time is skipped, not queued forever"
        );
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "a skipped decode caches nothing"
        );
    }

    #[tokio::test]
    async fn a_non_raster_blob_yields_no_picture_and_writes_no_cache() {
        let cpu = Arc::new(Semaphore::const_new(1));
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from_static(b"%PDF-1.7 not a raster"))
            .await
            .expect("the original is stored");

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            vision_picture_with(&blobs, &sha, &cpu, Duration::from_secs(60)),
        )
        .await
        .expect("non-raster bytes must finish promptly");
        assert!(result.is_none());
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "non-raster bytes must cache nothing"
        );
    }

    #[tokio::test]
    async fn an_oversized_small_jpeg_is_refused_without_falling_back() {
        // A JPEG whose bytes are well under the 2 MiB fallback cap but whose
        // SOF0 header declares 8000x6000 (48 MP > VISION_SOURCE_MAX_PIXELS)
        // must be refused from its header before reaching `encode_vision` or
        // `fallback_picture`.
        let mut jpeg = small_jpeg();
        // Patch the real SOF0 segment's height and width bytes (big-endian u16)
        // so `sniff_dimensions` parses a genuine JPEG declaring 8000x6000.
        let mut at = 2;
        let mut patched = false;
        while at + 9 <= jpeg.len() {
            if jpeg[at] != 0xff {
                at += 1;
                continue;
            }
            let marker = jpeg[at + 1];
            if marker == 0xc0 || marker == 0xc2 {
                jpeg[at + 5..at + 7].copy_from_slice(&6000_u16.to_be_bytes());
                jpeg[at + 7..at + 9].copy_from_slice(&8000_u16.to_be_bytes());
                patched = true;
                break;
            }
            let len = u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
            at += 2 + len;
        }
        assert!(patched, "small_jpeg fixture must contain an SOF marker");
        assert!(jpeg.len() <= VISION_FALLBACK_MAX_BYTES);
        assert_eq!(sniff_dimensions(&jpeg), Some((8000, 6000)));

        let cpu = Arc::new(Semaphore::const_new(1));
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let sha = blobs
            .put(bytes::Bytes::from(jpeg))
            .await
            .expect("the original is stored");

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            vision_picture_with(&blobs, &sha, &cpu, Duration::from_secs(60)),
        )
        .await
        .expect("an oversized JPEG must be refused promptly");
        assert!(
            result.is_none(),
            "an oversized JPEG must be refused at the header bound, never passed to fallback"
        );
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "an oversized JPEG must cache nothing"
        );
    }

    #[tokio::test]
    async fn a_source_over_32_mib_fails_fast_without_taking_a_decode_permit() {
        // `const_new(0)` with a long wait would hang if an oversized blob
        // acquired the decode semaphore or read its bytes into memory.
        let cpu = Arc::new(Semaphore::const_new(0));
        let dir = tempfile::tempdir().expect("a temp dir");
        let blobs = blobs(&dir);
        let oversized = vec![0_u8; MAX_VISION_SOURCE_BYTES as usize + 1];
        let sha = blobs
            .put(bytes::Bytes::from(oversized))
            .await
            .expect("the oversized blob is stored");

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            vision_picture_with(&blobs, &sha, &cpu, Duration::from_secs(60)),
        )
        .await
        .expect("a blob over 32 MiB must return None before waiting on the decode semaphore");
        assert!(result.is_none());
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, &format!("{sha}.jpg"))
                .await
                .expect("the cache is readable"),
            "a refused oversized blob caches nothing"
        );
    }
}
