//! On-demand, cached display thumbnails for uploaded raster images.
//!
//! The original File bytes stay authoritative under their SHA-256 digest. When
//! a browser asks for `?inline=1&thumb=sm|md`, the server serves a fixed-tier
//! thumbnail cached under `derived/thumbs/<sha256>-<tier>.thumb`. Thumbnails
//! are rebuildable caches keyed by content, not File id, so old entries are
//! evicted by the Space's maintenance and regenerated on a later view.
//!
//! Opaque images (including RGBA PNGs whose alpha channel is fully opaque) are
//! encoded as JPEG quality 82; images with genuine transparency are encoded as
//! lossless WebP. Small images, animated GIF/WebP on `md`, oversized sources,
//! decode failures, and thumbnails that do not beat the original size fall back
//! cleanly to serving the original bytes so an image never breaks.

use std::collections::{HashSet, VecDeque};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, ETAG};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use image::ImageDecoder as _;
use neha::computer::PictureFormat;
use neha_blob::blobs::{BlobStream, Blobs, DerivedKind};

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

/// Cache policy for transient permit-timeout fallbacks that stream the raw
/// original bytes instead of a generated thumbnail.
const THUMB_TIMEOUT_CACHE_CONTROL: &str = "private, no-store";

/// Maximum concurrent thumbnail decode/encode tasks per Space.
pub(super) const THUMB_WORK_PERMITS: usize = 4;

/// Longest time a thumbnail request waits for a CPU encode permit before
/// falling back to serving the original bytes.
const THUMB_QUEUE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum `(sha256, tier)` entries remembered in the in-memory passthrough
/// cache per Space.
const THUMB_PASSTHROUGH_CAP: usize = 512;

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

/// Bounded FIFO cache of `(sha256, tier)` pairs known to pass through as the
/// original bytes, avoiding repeated blob reads and decodes on hot passthroughs.
#[derive(Default)]
pub(super) struct ThumbPassthroughCache {
    entries: HashSet<(String, ThumbTier)>,
    order: VecDeque<(String, ThumbTier)>,
}

impl ThumbPassthroughCache {
    pub(super) fn contains(&self, sha256: &str, tier: ThumbTier) -> bool {
        self.entries.contains(&(sha256.to_owned(), tier))
    }

    pub(super) fn insert(&mut self, sha256: &str, tier: ThumbTier) {
        let key = (sha256.to_owned(), tier);
        if self.entries.contains(&key) {
            return;
        }
        if self.entries.len() >= THUMB_PASSTHROUGH_CAP
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key);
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

enum CachedThumb {
    Hit {
        bytes: Bytes,
        media_type: &'static str,
    },
    Miss,
    Corrupt,
}

async fn read_cached_thumbnail(blobs: &Blobs, cache_key: &str) -> Result<CachedThumb, ApiError> {
    match blobs.get_derived(DerivedKind::ImageThumb, cache_key).await {
        Ok(Some(cached)) => match sniff_inline_media_type(&cached) {
            Some(media_type) => Ok(CachedThumb::Hit {
                bytes: Bytes::from(cached),
                media_type,
            }),
            None => Ok(CachedThumb::Corrupt),
        },
        Ok(None) => Ok(CachedThumb::Miss),
        Err(error) if error.is_unavailable() => Err(error.into()),
        Err(_) => Ok(CachedThumb::Miss),
    }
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
    serve_thumbnail_with_timeout(
        server,
        request_headers,
        sha256,
        file_name,
        file_size,
        inline_media_type,
        tier,
        THUMB_QUEUE_TIMEOUT,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_thumbnail_with_timeout(
    server: &SpaceServer,
    request_headers: &HeaderMap,
    sha256: &str,
    file_name: &str,
    file_size: u64,
    inline_media_type: &'static str,
    tier: ThumbTier,
    queue_timeout: Duration,
) -> Result<Response, ApiError> {
    let etag = HeaderValue::from_str(&format!("\"{sha256}-{}\"", tier.as_str()))
        .map_err(|_| ApiError::internal("the File has no usable digest"))?;
    if if_none_match(request_headers, &etag) {
        return Ok(not_modified_thumbnail(etag));
    }

    let disposition = HeaderValue::from_str(&file_disposition(file_name, "inline"))
        .map_err(|_| ApiError::internal("the File has no usable name"))?;

    // Empty or oversized sources are never thumbnailed, so stream directly
    // without touching the passthrough cache or issuing a derived-store GET.
    if file_size == 0 || file_size > MAX_THUMB_SOURCE_BYTES {
        return stream_original_with_thumb_headers(
            server,
            sha256,
            inline_media_type,
            disposition,
            Some(etag),
            THUMB_CACHE_CONTROL,
        )
        .await;
    }

    let cache_key = format!("{sha256}-{}.thumb", tier.as_str());

    // Fast path: known passthroughs stream the original directly without
    // reading the derived store or taking a CPU permit.
    if server.is_thumb_passthrough(sha256, tier) {
        return stream_original_with_thumb_headers(
            server,
            sha256,
            inline_media_type,
            disposition,
            Some(etag),
            THUMB_CACHE_CONTROL,
        )
        .await;
    }

    // Fast path: cache hit avoids locks, semaphore permits, and original blob reads.
    let mut corrupt_cache = false;
    match read_cached_thumbnail(&server.blobs, &cache_key).await? {
        CachedThumb::Hit { bytes, media_type } => {
            return Ok(bytes_response(bytes, media_type, disposition, etag));
        }
        CachedThumb::Corrupt => corrupt_cache = true,
        CachedThumb::Miss => {}
    }

    // Singleflight per `(sha256, tier)` so concurrent clients share one encode.
    let lock = server.thumb_lock(sha256, tier);
    let _singleflight = lock.lock().await;

    if server.is_thumb_passthrough(sha256, tier) {
        drop(_singleflight);
        return stream_original_with_thumb_headers(
            server,
            sha256,
            inline_media_type,
            disposition,
            Some(etag),
            THUMB_CACHE_CONTROL,
        )
        .await;
    }

    // Re-check cache in case a peer populated it while we waited.
    match read_cached_thumbnail(&server.blobs, &cache_key).await? {
        CachedThumb::Hit { bytes, media_type } => {
            return Ok(bytes_response(bytes, media_type, disposition, etag));
        }
        CachedThumb::Corrupt => corrupt_cache = true,
        CachedThumb::Miss => {}
    }

    // Acquire the bounded CPU permit before buffering the original blob into
    // memory so queued requests never pin multiple 32 MiB buffers simultaneously.
    let permit = match tokio::time::timeout(
        queue_timeout,
        Arc::clone(&server.thumb_work).acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) | Err(_) => {
            drop(_singleflight);
            return stream_original_with_thumb_headers(
                server,
                sha256,
                inline_media_type,
                disposition,
                None,
                THUMB_TIMEOUT_CACHE_CONTROL,
            )
            .await;
        }
    };

    let original = server.blobs.get(sha256).await?;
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
        EncodeOutcome::PassThrough(original) => {
            server.remember_thumb_passthrough(sha256, tier);
            Ok(bytes_response(
                Bytes::from(original),
                inline_media_type,
                disposition,
                etag,
            ))
        }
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
    etag: Option<HeaderValue>,
    cache_control: &'static str,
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
    if let Some(etag) = etag {
        headers.insert(ETAG, etag);
    }
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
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

/// Zero-allocation GIF87a/89a block scanner that returns `true` as soon as a
/// second Image Descriptor (`0x2C`) is seen, failing safe (`false`) on any
/// truncated or corrupt stream.
fn is_animated_gif(bytes: &[u8]) -> bool {
    fn skip_sub_blocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
        loop {
            let len = usize::from(*bytes.get(pos)?);
            pos = pos.checked_add(1)?;
            if len == 0 {
                return Some(pos);
            }
            pos = pos.checked_add(len)?;
            if pos > bytes.len() {
                return None;
            }
        }
    }

    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return false;
    }
    let mut pos = 13usize;
    let lsd_packed = bytes[10];
    if lsd_packed & 0x80 != 0 {
        let gct_size = 3usize << ((lsd_packed & 0x07) + 1);
        pos = match pos.checked_add(gct_size) {
            Some(next) if next <= bytes.len() => next,
            _ => return false,
        };
    }

    let mut frames = 0u8;
    while let Some(&introducer) = bytes.get(pos) {
        pos += 1;
        match introducer {
            0x3B => return false,
            0x21 => {
                // Extension label followed by length-prefixed sub-blocks.
                if pos >= bytes.len() {
                    return false;
                }
                pos += 1;
                let Some(next) = skip_sub_blocks(bytes, pos) else {
                    return false;
                };
                pos = next;
            }
            0x2C => {
                // 9-byte Image Descriptor (bounds + packed flags).
                let Some(desc_end) = pos.checked_add(9).filter(|&end| end <= bytes.len()) else {
                    return false;
                };
                frames += 1;
                if frames >= 2 {
                    return true;
                }
                let packed = bytes[pos + 8];
                pos = desc_end;
                if packed & 0x80 != 0 {
                    let lct_size = 3usize << ((packed & 0x07) + 1);
                    pos = match pos.checked_add(lct_size) {
                        Some(next) if next <= bytes.len() => next,
                        _ => return false,
                    };
                }
                // 1-byte LZW minimum code size + image data sub-blocks.
                if pos >= bytes.len() {
                    return false;
                }
                pos += 1;
                let Some(next) = skip_sub_blocks(bytes, pos) else {
                    return false;
                };
                pos = next;
            }
            _ => return false,
        }
    }
    false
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

/// Decodes, resizes, orients, and encodes one display thumbnail.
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
    if original.is_empty() || original.len() as u64 > MAX_THUMB_SOURCE_BYTES {
        return None;
    }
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
    if !source_within_bounds(raw_w, raw_h) || decoder.total_bytes() > MAX_DECODE_ALLOC {
        return None;
    }
    if raw_w.max(raw_h) <= tier.max_edge() && original.len() <= tier.passthrough_max_bytes() {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;

    // Compute target dimensions on the raw decoded image (symmetric under
    // 90°/270° swaps) and resize natively in the decoded pixel format before
    // orienting or converting color spaces so full-res `Luma8`/`LumaA8` or
    // 16-bit buffers never expand to full-res RGB/RGBA and drop immediately.
    let (target_w, target_h) = fit_dimensions(img.width(), img.height(), tier.max_edge());
    if (target_w, target_h) != (img.width(), img.height()) {
        img = img.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle);
    }
    if orientation != image::metadata::Orientation::NoTransforms {
        img.apply_orientation(orientation);
    }
    if img.color().has_alpha() {
        let rgba = img.into_rgba8();
        let has_transparency = rgba.pixels().any(|pixel| pixel[3] < 255);
        if has_transparency {
            encode_lossless_webp(&rgba).map(|bytes| (bytes, "image/webp"))
        } else {
            let rgb = image::DynamicImage::ImageRgba8(rgba).into_rgb8();
            encode_jpeg(&rgb).map(|bytes| (bytes, "image/jpeg"))
        }
    } else {
        let rgb = img.into_rgb8();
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
    use axum::response::IntoResponse as _;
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

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        // IEEE 802.3 CRC-32 for PNG chunk integrity.
        let mut crc: u32 = 0xffff_ffff;
        for &byte in kind.iter().chain(data.iter()) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        let crc = !crc;
        let mut chunk = Vec::with_capacity(12 + data.len());
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&crc.to_be_bytes());
        chunk
    }

    fn crafted_png_header(width: u32, height: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(bit_depth);
        ihdr.push(color_type);
        ihdr.extend_from_slice(&[0, 0, 0]);
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        // Minimal zlib header inside IDAT so PngDecoder stops after IHDR and
        // reports dimensions/total_bytes without allocating the pixel buffer.
        png.extend_from_slice(&png_chunk(b"IDAT", &[0x78, 0x01]));
        png.extend_from_slice(&png_chunk(b"IEND", &[]));
        png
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
    fn grayscale_and_grayscale_alpha_images_resize_natively_and_encode_cleanly() {
        let mut luma = image::GrayImage::new(1400, 1000);
        for (x, y, pixel) in luma.enumerate_pixels_mut() {
            let v = ((x.wrapping_mul(31) ^ y.wrapping_mul(59)) & 0xff) as u8;
            *pixel = image::Luma([v]);
        }
        let mut luma_png = Cursor::new(Vec::new());
        image::DynamicImage::ImageLuma8(luma)
            .write_to(&mut luma_png, image::ImageFormat::Png)
            .expect("luma png");
        let luma_png = luma_png.into_inner();
        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(luma_png.clone(), ThumbTier::Md)
        else {
            panic!("expected encoded grayscale JPEG thumbnail");
        };
        assert_eq!(media_type, "image/jpeg");
        assert!(bytes.len() < luma_png.len());
        let decoded = image::load_from_memory(&bytes).expect("valid jpeg");
        assert_eq!(decoded.dimensions(), (960, 686));

        let mut luma_alpha = image::GrayAlphaImage::new(1400, 1000);
        for (x, y, pixel) in luma_alpha.enumerate_pixels_mut() {
            let alpha = if x < 700 { 0 } else { 255 };
            let v = ((x.wrapping_mul(19) ^ y.wrapping_mul(43)) & 0xff) as u8;
            *pixel = image::LumaA([v, alpha]);
        }
        let mut luma_alpha_png = Cursor::new(Vec::new());
        image::DynamicImage::ImageLumaA8(luma_alpha)
            .write_to(&mut luma_alpha_png, image::ImageFormat::Png)
            .expect("luma-alpha png");
        let luma_alpha_png = luma_alpha_png.into_inner();
        let EncodeOutcome::Encoded { bytes, media_type } =
            encode_thumbnail(luma_alpha_png.clone(), ThumbTier::Md)
        else {
            panic!("expected encoded transparent grayscale-alpha WebP thumbnail");
        };
        assert_eq!(media_type, "image/webp");
        assert!(bytes.len() < luma_alpha_png.len());
        let decoded = image::load_from_memory(&bytes)
            .expect("valid webp")
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (960, 686));
        assert_eq!(decoded.get_pixel(10, 10)[3], 0);
        assert_eq!(decoded.get_pixel(decoded.width() - 10, 10)[3], 255);
    }

    #[test]
    fn exif_orientation_is_applied_after_resizing() {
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
        // Resizing 1600x800 to 960x480 and then applying orientation 6 rotates
        // the small buffer into 480x960 without rotating the full-res image.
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
        assert!(matches!(
            encode_thumbnail(tiny_jpeg.clone(), ThumbTier::Sm),
            EncodeOutcome::PassThrough(_)
        ));
        assert!(matches!(
            encode_thumbnail(tiny_jpeg, ThumbTier::Md),
            EncodeOutcome::PassThrough(_)
        ));

        let corrupt = b"\x89PNG\r\n\x1a\nnot-a-valid-png".to_vec();
        assert!(matches!(
            encode_thumbnail(corrupt, ThumbTier::Md),
            EncodeOutcome::PassThrough(_)
        ));
    }

    #[test]
    fn decode_alloc_limit_rejects_high_bit_depth_header_within_pixel_bounds() {
        // 4200x4200 is well within MAX_SOURCE_EDGE (16384) and MAX_SOURCE_PIXELS
        // (64M), but 16-bit RGBA (8 bytes/pixel) requires ~141 MiB > 128 MiB.
        let png = crafted_png_header(4200, 4200, 16, 6);
        assert!(source_within_bounds(4200, 4200));
        let decoder =
            image::codecs::png::PngDecoder::new(Cursor::new(&png)).expect("valid png header");
        assert_eq!(decoder.dimensions(), (4200, 4200));
        assert!(decoder.total_bytes() > MAX_DECODE_ALLOC);

        assert!(try_encode_thumbnail(&png, ThumbTier::Md).is_none());
        assert!(matches!(
            encode_thumbnail(png, ThumbTier::Sm),
            EncodeOutcome::PassThrough(_)
        ));
    }

    #[test]
    fn zero_alloc_gif_scanner_handles_single_multi_extensions_and_truncation() {
        let single_frame = {
            let mut out = Vec::new();
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            let frame = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]));
            encoder
                .encode_frame(image::Frame::new(frame))
                .expect("single gif frame");
            drop(encoder);
            out
        };
        assert!(!is_animated_gif(&single_frame));

        let multi_frame = animated_gif(16, 16);
        assert!(is_animated_gif(&multi_frame));

        // Hand-crafted GIF89a with GCT (2 entries = 6 bytes), Graphic Control
        // Extension, Comment Extension, frame 1 with LCT (2 entries = 6 bytes),
        // and frame 2.
        let mut crafted = Vec::new();
        crafted.extend_from_slice(b"GIF89a");
        crafted.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]); // LSD with GCT size=0 (2 colors)
        crafted.extend_from_slice(&[0; 6]); // GCT
        crafted.extend_from_slice(&[0x21, 0xF9, 0x04, 0, 10, 0, 0, 0x00]); // GCE
        crafted.extend_from_slice(&[0x21, 0xFE, 0x02, b'h', b'i', 0x00]); // Comment
        crafted.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x80]); // Frame 1 + LCT
        crafted.extend_from_slice(&[0; 6]); // LCT
        crafted.extend_from_slice(&[2, 2, 0x44, 0x01, 0x00]); // LZW min + 2-byte sub-block + end
        let mut single_crafted = crafted.clone();
        single_crafted.push(0x3B);
        assert!(!is_animated_gif(&single_crafted));

        // Truncated second image descriptor must fail safe (`false`).
        let mut truncated_second = crafted.clone();
        truncated_second.extend_from_slice(&[0x2C, 0, 0]);
        assert!(!is_animated_gif(&truncated_second));

        // Complete second image descriptor is detected as animated.
        crafted.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x00]);
        assert!(is_animated_gif(&crafted));

        // Corrupt / truncated inputs fail safe.
        assert!(!is_animated_gif(b""));
        assert!(!is_animated_gif(b"GIF89a"));
        assert!(!is_animated_gif(b"PNG89a0123456789"));
        assert!(!is_animated_gif(&crafted[..14]));
    }

    #[test]
    fn passthrough_cache_evicts_fifo_at_capacity() {
        let mut cache = ThumbPassthroughCache::default();
        for idx in 0..THUMB_PASSTHROUGH_CAP {
            cache.insert(&format!("sha-{idx}"), ThumbTier::Md);
        }
        // Re-inserting an existing key neither duplicates nor evicts.
        cache.insert("sha-0", ThumbTier::Md);
        assert!(cache.contains("sha-0", ThumbTier::Md));

        // Inserting one beyond capacity evicts the oldest entry (`sha-0`).
        cache.insert("sha-overflow", ThumbTier::Md);
        assert!(!cache.contains("sha-0", ThumbTier::Md));
        assert!(cache.contains("sha-1", ThumbTier::Md));
        assert!(cache.contains("sha-overflow", ThumbTier::Md));
    }

    #[tokio::test]
    async fn read_cached_thumbnail_propagates_unavailable_store_as_503() {
        let storage = neha::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "thumb-unavailable-test/".to_owned(),
            endpoint: "http://127.0.0.1:1".to_owned(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs =
            Blobs::open_with_credentials(&storage, "neha-test", "neha-test").expect("s3 blobs");

        let error = match read_cached_thumbnail(&blobs, "deadbeef-md.thumb").await {
            Ok(_) => panic!("unreachable blob store must fail fast"),
            Err(error) => error,
        };
        assert_eq!(
            error.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn permit_timeout_omits_etag_uses_no_store_and_skips_passthrough_cache() {
        let home_dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(home_dir.path()).unwrap();
        let server = SpaceServer::open(home).await.unwrap();
        let original = noisy_rgb_png(1200, 900);
        let sha = server.blobs.put_slice(&original).await.unwrap();

        // Exhaust every thumbnail CPU permit so the request times out waiting.
        let held = Arc::clone(&server.thumb_work)
            .acquire_many_owned(THUMB_WORK_PERMITS as u32)
            .await
            .unwrap();
        let response = serve_thumbnail_with_timeout(
            &server,
            &HeaderMap::new(),
            &sha,
            "photo.png",
            original.len() as u64,
            "image/png",
            ThumbTier::Md,
            Duration::from_millis(5),
        )
        .await
        .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers().get(ETAG).is_none(),
            "timeout fallback must omit ETag so raw originals never poison the thumbnail cache"
        );
        assert_eq!(response.headers()[CACHE_CONTROL], "private, no-store");
        assert!(
            !server.is_thumb_passthrough(&sha, ThumbTier::Md),
            "timeout fallback must not enter the passthrough cache"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), original.as_slice());

        // Releasing the permits allows the next request to encode and cache normally.
        drop(held);
        let encoded = serve_thumbnail_with_timeout(
            &server,
            &HeaderMap::new(),
            &sha,
            "photo.png",
            original.len() as u64,
            "image/png",
            ThumbTier::Md,
            THUMB_QUEUE_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(encoded.status(), StatusCode::OK);
        assert_eq!(encoded.headers()[ETAG], format!("\"{sha}-md\"").as_str());
        assert_eq!(encoded.headers()[CACHE_CONTROL], THUMB_CACHE_CONTROL);
        let encoded_bytes = axum::body::to_bytes(encoded.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(encoded_bytes.len() < original.len());

        drop(server);
    }

    #[tokio::test]
    async fn passthrough_cache_streams_directly_without_reacquiring_work_permits() {
        let home_dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(home_dir.path()).unwrap();
        let server = SpaceServer::open(home).await.unwrap();
        let gif = animated_gif(64, 64);
        let sha = server.blobs.put_slice(&gif).await.unwrap();

        let first = serve_thumbnail(
            &server,
            &HeaderMap::new(),
            &sha,
            "loop.gif",
            gif.len() as u64,
            "image/gif",
            ThumbTier::Md,
        )
        .await
        .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()[ETAG], format!("\"{sha}-md\"").as_str());
        assert_eq!(first.headers()[CACHE_CONTROL], THUMB_CACHE_CONTROL);
        assert!(server.is_thumb_passthrough(&sha, ThumbTier::Md));

        // Exhaust every permit: a cached passthrough must still stream with
        // canonical ETag + Cache-Control without waiting on `thumb_work`.
        let _held = Arc::clone(&server.thumb_work)
            .acquire_many_owned(THUMB_WORK_PERMITS as u32)
            .await
            .unwrap();
        let second = serve_thumbnail_with_timeout(
            &server,
            &HeaderMap::new(),
            &sha,
            "loop.gif",
            gif.len() as u64,
            "image/gif",
            ThumbTier::Md,
            Duration::from_millis(5),
        )
        .await
        .unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(second.headers()[ETAG], format!("\"{sha}-md\"").as_str());
        assert_eq!(second.headers()[CACHE_CONTROL], THUMB_CACHE_CONTROL);
        let body = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), gif.as_slice());

        drop(server);
    }
}
