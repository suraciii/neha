//! On-demand, cached display thumbnails for uploaded raster images.
//!
//! The original File bytes stay authoritative under their SHA-256 digest. When
//! a browser asks for `?inline=1&thumb=sm|md`, the server serves a fixed-tier
//! thumbnail cached under `derived/thumbs/<sha256>-<tier>.thumb`.
//!
//! Opaque images (including RGBA PNGs whose alpha channel is fully opaque) are
//! encoded as JPEG quality 82; images with genuine transparency are encoded as
//! lossless WebP. Small images, animated GIF/WebP on `md`, oversized sources,
//! decode failures, and thumbnails that do not beat the original size fall back
//! cleanly to serving the original bytes so an image never breaks.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, ETAG};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use image::{AnimationDecoder as _, ImageDecoder as _};
use neha::computer::PictureFormat;
use neha_blob::blobs::{BlobStream, DerivedKind};

use super::files::{NON_PDF_INLINE_CSP, add_inline_headers, file_disposition, if_none_match};
use super::{ApiError, SpaceServer};

/// Cache policy for immutable, content-addressed thumbnails.
///
/// Unlike original downloads (which revalidate on every request), thumbnails
/// are display-only derivatives whose ETag binds `(sha256, tier)`, so a short
/// private freshness window eliminates redundant revalidation round-trips when
/// switching chats or reopening galleries while keeping access revocation
/// bounded to five minutes.
pub(super) const THUMB_CACHE_CONTROL: &str = "private, max-age=300, must-revalidate, no-transform";

/// Maximum concurrent thumbnail decode/encode tasks per Space.
pub(super) const THUMB_WORK_PERMITS: usize = 4;

/// Longest time a thumbnail request waits for a CPU encode permit before
/// falling back to serving the original bytes.
const THUMB_QUEUE_TIMEOUT: Duration = Duration::from_secs(10);

/// Largest original blob buffered in memory for thumbnail encoding.
///
/// Larger images bypass in-memory decoding and stream directly from the blob
/// store so one huge upload cannot spike Space memory.
const MAX_THUMB_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum source width or height accepted by the thumbnail decoder.
const MAX_SOURCE_EDGE: u32 = 16_384;

/// Maximum source pixel count accepted by the thumbnail decoder.
const MAX_SOURCE_PIXELS: u64 = 64_000_000;

/// Maximum pixel buffer allocation for one bounded thumbnail decode.
const MAX_DECODE_ALLOC: u64 = 128 * 1024 * 1024;

/// JPEG quality for opaque display thumbnails.
const JPEG_QUALITY: u8 = 82;

/// Fixed display thumbnail tiers accepted by `?inline=1&thumb=`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ThumbTier {
    /// Compact thumbnails for Library lists and compact rows (<= 256px).
    Sm,
    /// Display previews for chat timelines, cards, and Lightbox placeholders (<= 960px).
    Md,
}

impl ThumbTier {
    /// Parses a fixed tier name from the `thumb` query parameter.
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "sm" => Some(Self::Sm),
            "md" => Some(Self::Md),
            _ => None,
        }
    }

    /// Canonical wire and cache-key label for this tier.
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Sm => "sm",
            Self::Md => "md",
        }
    }

    /// Longest edge kept for this tier, in pixels.
    pub(super) const fn max_edge(self) -> u32 {
        match self {
            Self::Sm => 256,
            Self::Md => 960,
        }
    }

    /// Originals already within `max_edge()` and at most this many bytes are
    /// served as-is without spending CPU or recompressing them.
    const fn passthrough_max_bytes(self) -> usize {
        match self {
            Self::Sm => 24 * 1024,
            Self::Md => 80 * 1024,
        }
    }
}

/// Whether one canonical inline media type is a raster image eligible for
/// thumbnail generation.
pub(super) fn is_raster_inline_media_type(media_type: &'static str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

/// Serves one thumbnail tier for an already-authorized raster File.
pub(super) async fn serve_thumbnail(
    server: &SpaceServer,
    request_headers: &HeaderMap,
    sha256: &str,
    file_name: &str,
    file_size: u64,
    inline_media_type: &'static str,
    tier: ThumbTier,
) -> Result<Response, ApiError> {
    let etag = HeaderValue::from_str(&format!("\"{sha256}-{}\"", tier.as_str()))
        .map_err(|_| ApiError::internal("the File has no usable digest"))?;
    if if_none_match(request_headers, &etag) {
        return Ok(not_modified_thumbnail(etag));
    }

    let disposition = HeaderValue::from_str(&file_disposition(file_name, "inline"))
        .map_err(|_| ApiError::internal("the File has no usable name"))?;
    let cache_key = format!("{sha256}-{}.thumb", tier.as_str());

    // Fast path: cache hit avoids locks, semaphore permits, and original blob reads.
    let mut corrupt_cache = false;
    if let Ok(Some(cached)) = server
        .blobs
        .get_derived(DerivedKind::ImageThumb, &cache_key)
        .await
    {
        if let Some(media_type) = sniff_inline_media_type(&cached) {
            return Ok(bytes_response(
                Bytes::from(cached),
                media_type,
                disposition,
                etag,
            ));
        }
        corrupt_cache = true;
    }

    // Oversized sources bypass in-memory buffering and stream directly.
    if file_size > MAX_THUMB_SOURCE_BYTES {
        return stream_original_with_thumb_headers(
            server,
            sha256,
            inline_media_type,
            disposition,
            etag,
        )
        .await;
    }

    // Singleflight per `(sha256, tier)` so concurrent clients share one encode.
    let lock = server.thumb_lock(sha256, tier);
    let _singleflight = lock.lock().await;

    // Re-check cache in case a peer populated it while we waited.
    if let Ok(Some(cached)) = server
        .blobs
        .get_derived(DerivedKind::ImageThumb, &cache_key)
        .await
    {
        if let Some(media_type) = sniff_inline_media_type(&cached) {
            return Ok(bytes_response(
                Bytes::from(cached),
                media_type,
                disposition,
                etag,
            ));
        }
        corrupt_cache = true;
    }

    let original = server.blobs.get(sha256).await?;
    if !should_attempt_encode(&original, tier) {
        return Ok(bytes_response(
            Bytes::from(original),
            inline_media_type,
            disposition,
            etag,
        ));
    }

    let permit = match tokio::time::timeout(
        THUMB_QUEUE_TIMEOUT,
        Arc::clone(&server.thumb_work).acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) | Err(_) => {
            return Ok(bytes_response(
                Bytes::from(original),
                inline_media_type,
                disposition,
                etag,
            ));
        }
    };

    let outcome = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        encode_thumbnail(original, tier)
    })
    .await
    .map_err(|_| ApiError::internal("the thumbnail task did not finish"))?;

    match outcome {
        EncodeOutcome::Encoded { bytes, media_type } => {
            let body = Bytes::from(bytes);
            // Best-effort cache write: replace an unreadable cache entry so it
            // self-heals, otherwise keep first-writer-wins semantics.
            if corrupt_cache {
                let _ = server
                    .blobs
                    .put_derived(DerivedKind::ImageThumb, &cache_key, body.clone())
                    .await;
            } else {
                let _ = server
                    .blobs
                    .put_derived_if_absent(DerivedKind::ImageThumb, &cache_key, body.clone())
                    .await;
            }
            Ok(bytes_response(body, media_type, disposition, etag))
        }
        EncodeOutcome::PassThrough(original) => Ok(bytes_response(
            Bytes::from(original),
            inline_media_type,
            disposition,
            etag,
        )),
    }
}

/// Returns `304 Not Modified` for a validated thumbnail without touching the
/// cache or overwriting the browser's stored `Content-Type`.
fn not_modified_thumbnail(etag: HeaderValue) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    let headers = response.headers_mut();
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(THUMB_CACHE_CONTROL));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(NON_PDF_INLINE_CSP),
    );
    response
}

fn bytes_response(
    body: Bytes,
    media_type: &'static str,
    disposition: HeaderValue,
    etag: HeaderValue,
) -> Response {
    let length = body.len();
    let mut response = Response::new(Body::from(body));
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(CONTENT_DISPOSITION, disposition);
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(THUMB_CACHE_CONTROL));
    add_inline_headers(headers, media_type);
    response
}

async fn stream_original_with_thumb_headers(
    server: &SpaceServer,
    sha256: &str,
    media_type: &'static str,
    disposition: HeaderValue,
    etag: HeaderValue,
) -> Result<Response, ApiError> {
    let total = server.blobs.size(sha256).await?;
    let (length, body) = match server.blobs.open_stream_with_size(sha256, total).await? {
        BlobStream::Empty => (0, Body::empty()),
        BlobStream::Read { length, stream } => (length, Body::from_stream(stream)),
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(CONTENT_DISPOSITION, disposition);
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(THUMB_CACHE_CONTROL));
    add_inline_headers(headers, media_type);
    Ok(response)
}

/// Sniffs a cached thumbnail's canonical inline media type from its magic bytes.
fn sniff_inline_media_type(bytes: &[u8]) -> Option<&'static str> {
    match neha::computer::picture_format(bytes)? {
        PictureFormat::Jpeg => Some("image/jpeg"),
        PictureFormat::WebP => Some("image/webp"),
        PictureFormat::Png => Some("image/png"),
        PictureFormat::Gif => Some("image/gif"),
    }
}

/// Cheap header-only check run before waiting on the CPU semaphore.
fn should_attempt_encode(original: &[u8], tier: ThumbTier) -> bool {
    if original.is_empty() || original.len() as u64 > MAX_THUMB_SOURCE_BYTES {
        return false;
    }
    let Some(format) = neha::computer::picture_format(original) else {
        return false;
    };
    if let Some((width, height)) = neha_computer::picture::sniff_dimensions(original) {
        if !source_within_bounds(width, height) {
            return false;
        }
        if width.max(height) <= tier.max_edge() && original.len() <= tier.passthrough_max_bytes() {
            return false;
        }
    }
    // Preserve animated WebP on `md` without taking a decode permit (`WebPDecoder`
    // checks the RIFF/VP8X header in O(1)). Animated GIF detection inspects
    // frames and runs inside the bounded `spawn_blocking` task.
    !(tier == ThumbTier::Md && format == PictureFormat::WebP && is_animated_webp(original))
}

fn source_within_bounds(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_SOURCE_EDGE
        && height <= MAX_SOURCE_EDGE
        && u64::from(width) * u64::from(height) <= MAX_SOURCE_PIXELS
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits
}

fn image_format(format: PictureFormat) -> image::ImageFormat {
    match format {
        PictureFormat::Png => image::ImageFormat::Png,
        PictureFormat::Jpeg => image::ImageFormat::Jpeg,
        PictureFormat::WebP => image::ImageFormat::WebP,
        PictureFormat::Gif => image::ImageFormat::Gif,
    }
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map(|decoder| decoder.has_animation())
        .unwrap_or(false)
}

fn is_animated_gif(bytes: &[u8]) -> bool {
    let Ok(mut decoder) = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)) else {
        return false;
    };
    if decoder.set_limits(decode_limits()).is_err() {
        return false;
    }
    let mut frames = decoder.into_frames();
    matches!(frames.next(), Some(Ok(_))) && matches!(frames.next(), Some(Ok(_)))
}

fn fit_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_edge {
        return (width, height);
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

#[derive(Debug)]
enum EncodeOutcome {
    Encoded {
        bytes: Vec<u8>,
        media_type: &'static str,
    },
    PassThrough(Vec<u8>),
}

/// Decodes, orients, resizes, and encodes one display thumbnail.
///
/// Any unsupported, oversized, animated (`md`), corrupt, or non-shrinking input
/// returns [`EncodeOutcome::PassThrough`] with the original bytes untouched.
fn encode_thumbnail(original: Vec<u8>, tier: ThumbTier) -> EncodeOutcome {
    match try_encode_thumbnail(&original, tier) {
        Some((bytes, media_type)) if !bytes.is_empty() && bytes.len() < original.len() => {
            EncodeOutcome::Encoded { bytes, media_type }
        }
        _ => EncodeOutcome::PassThrough(original),
    }
}

fn try_encode_thumbnail(original: &[u8], tier: ThumbTier) -> Option<(Vec<u8>, &'static str)> {
    let format = neha::computer::picture_format(original)?;
    if tier == ThumbTier::Md
        && ((format == PictureFormat::WebP && is_animated_webp(original))
            || (format == PictureFormat::Gif && is_animated_gif(original)))
    {
        return None;
    }

    let mut reader = image::ImageReader::with_format(Cursor::new(original), image_format(format));
    reader.limits(decode_limits());
    let mut decoder = reader.into_decoder().ok()?;
    let (raw_w, raw_h) = decoder.dimensions();
    if !source_within_bounds(raw_w, raw_h) {
        return None;
    }
    if raw_w.max(raw_h) <= tier.max_edge() && original.len() <= tier.passthrough_max_bytes() {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);

    let (target_w, target_h) = fit_dimensions(img.width(), img.height(), tier.max_edge());
    if img.color().has_alpha() {
        let mut rgba = img.to_rgba8();
        if (target_w, target_h) != (rgba.width(), rgba.height()) {
            rgba = image::imageops::resize(
                &rgba,
                target_w,
                target_h,
                image::imageops::FilterType::Triangle,
            );
        }
        let has_transparency = rgba.pixels().any(|pixel| pixel[3] < 255);
        if has_transparency {
            encode_lossless_webp(&rgba).map(|bytes| (bytes, "image/webp"))
        } else {
            let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
            encode_jpeg(&rgb).map(|bytes| (bytes, "image/jpeg"))
        }
    } else {
        let mut rgb = img.to_rgb8();
        if (target_w, target_h) != (rgb.width(), rgb.height()) {
            rgb = image::imageops::resize(
                &rgb,
                target_w,
                target_h,
                image::imageops::FilterType::Triangle,
            );
        }
        encode_jpeg(&rgb).map(|bytes| (bytes, "image/jpeg"))
    }
}

fn encode_jpeg(rgb: &image::RgbImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode_image(rgb)
        .ok()?;
    Some(out)
}

fn encode_lossless_webp(rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .encode(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView as _;

    fn noisy_rgb_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let v = ((x.wrapping_mul(37) ^ y.wrapping_mul(73)) & 0xff) as u8;
            *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, v]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("png");
        out.into_inner()
    }

    fn opaque_rgba_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let v = ((x.wrapping_mul(29) ^ y.wrapping_mul(53)) & 0xff) as u8;
            *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, v, 255]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("rgba png");
        out.into_inner()
    }

    fn transparent_rgba_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let alpha = if x < width / 2 { 0 } else { 255 };
            let v = ((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 0xff) as u8;
            *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, v, alpha]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("transparent png");
        out.into_inner()
    }

    fn animated_gif(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            for shift in [0_u8, 120_u8] {
                let mut frame = image::RgbaImage::new(width, height);
                for (x, y, pixel) in frame.enumerate_pixels_mut() {
                    *pixel = image::Rgba([
                        ((x as u8).wrapping_add(shift)) % 255,
                        (y as u8) % 255,
                        80,
                        255,
                    ]);
                }
                encoder
                    .encode_frame(image::Frame::new(frame))
                    .expect("gif frame");
            }
        }
        out
    }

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

    #[test]
    fn opaque_large_png_encodes_as_smaller_jpeg_for_both_tiers() {
        let original = noisy_rgb_png(1600, 1200);
        for tier in [ThumbTier::Sm, ThumbTier::Md] {
            let EncodeOutcome::Encoded { bytes, media_type } =
                encode_thumbnail(original.clone(), tier)
            else {
                panic!("expected encoded thumbnail for {tier:?}");
            };
            assert_eq!(media_type, "image/jpeg");
            assert!(bytes.len() < original.len());
            let decoded = image::load_from_memory(&bytes).expect("valid jpeg");
            assert!(decoded.width().max(decoded.height()) <= tier.max_edge());
            assert_eq!(decoded.width() * 3, decoded.height() * 4);
        }
    }

    #[test]
    fn opaque_rgba_png_uses_jpeg_instead_of_lossless_webp() {
        let original = opaque_rgba_png(1200, 800);
        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(original.clone(), ThumbTier::Md)
        else {
            panic!("expected encoded thumbnail");
        };
        assert_eq!(media_type, "image/jpeg");
        assert!(bytes.len() < original.len());
    }

    #[test]
    fn transparent_png_preserves_alpha_as_lossless_webp() {
        let original = transparent_rgba_png(1400, 1000);
        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(original.clone(), ThumbTier::Md)
        else {
            panic!("expected encoded thumbnail");
        };
        assert_eq!(media_type, "image/webp");
        assert!(bytes.len() < original.len());
        let decoded = image::load_from_memory(&bytes)
            .expect("valid webp")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (960, 686));
        assert_eq!(
            decoded.get_pixel(10, 10)[3],
            0,
            "transparent side stays transparent"
        );
        assert_eq!(
            decoded.get_pixel(decoded.width() - 10, 10)[3],
            255,
            "opaque side stays opaque"
        );
    }

    #[test]
    fn exif_orientation_is_applied_before_resizing() {
        let mut img = image::RgbImage::new(1600, 800);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let v = ((x.wrapping_mul(13) ^ y.wrapping_mul(41)) & 0xff) as u8;
            *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, v]);
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 98)
            .encode_image(&img)
            .expect("jpeg");
        let oriented = with_exif_orientation(&jpeg, 6);

        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(oriented, ThumbTier::Md)
        else {
            panic!("expected rotated thumbnail");
        };
        assert_eq!(media_type, "image/jpeg");
        let decoded = image::load_from_memory(&bytes).expect("valid jpeg");
        // Orientation 6 rotates 1600x800 (landscape) into 480x960 (portrait).
        assert_eq!(decoded.dimensions(), (480, 960));
    }

    #[test]
    fn animated_gif_passes_through_on_md_and_renders_first_frame_on_sm() {
        let gif = animated_gif(400, 300);
        assert!(matches!(
            encode_thumbnail(gif.clone(), ThumbTier::Md),
            EncodeOutcome::PassThrough(_)
        ));
        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(gif.clone(), ThumbTier::Sm)
        else {
            panic!("sm tier should render a static first-frame thumbnail for a 400x300 gif");
        };
        assert_eq!(media_type, "image/jpeg");
        assert!(bytes.len() < gif.len());
        let decoded = image::load_from_memory(&bytes).expect("valid jpeg");
        assert_eq!(decoded.dimensions(), (256, 192));
    }

    #[test]
    fn small_and_corrupt_inputs_pass_through_cleanly() {
        let tiny_rgb = image::RgbImage::from_pixel(64, 64, image::Rgb([40, 80, 120]));
        let mut tiny_jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut tiny_jpeg, 80)
            .encode_image(&tiny_rgb)
            .expect("jpeg");
        assert!(!should_attempt_encode(&tiny_jpeg, ThumbTier::Sm));
        assert!(!should_attempt_encode(&tiny_jpeg, ThumbTier::Md));
        assert!(matches!(
            encode_thumbnail(tiny_jpeg, ThumbTier::Sm),
            EncodeOutcome::PassThrough(_)
        ));

        let corrupt = b"\x89PNG\r\n\x1a\nnot-a-valid-png".to_vec();
        assert!(matches!(
            encode_thumbnail(corrupt, ThumbTier::Md),
            EncodeOutcome::PassThrough(_)
        ));
    }
}
